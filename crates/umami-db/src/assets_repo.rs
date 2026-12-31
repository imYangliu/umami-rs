use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::crud_util::{
    EntityOwner, ListQuery, PageResult, dt_to_iso, ms_to_dt, opt_json_str, parse_json_str,
    parse_uuid, sql_like_escape,
};
use crate::pool::{DbError, DbPools};

#[derive(Debug, Clone)]
pub struct WebsiteRow {
    pub id: Uuid,
    pub name: String,
    pub domain: Option<String>,
    pub reset_at: Option<DateTime<Utc>>,
    pub user_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
    pub recorder_enabled: bool,
    pub replay_config: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct LinkRow {
    pub id: Uuid,
    pub name: String,
    pub url: String,
    pub slug: String,
    pub user_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct PixelRow {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub user_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct BoardRow {
    pub id: Uuid,
    pub board_type: String,
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub user_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl WebsiteRow {
    pub fn to_json(&self, share_id: Option<&str>) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "domain": self.domain,
            "resetAt": self.reset_at.map(dt_to_iso),
            "userId": self.user_id,
            "teamId": self.team_id,
            "createdBy": self.created_by,
            "recorderEnabled": self.recorder_enabled,
            "replayConfig": self.replay_config,
            "createdAt": dt_to_iso(self.created_at),
            "updatedAt": self.updated_at.map(dt_to_iso),
            "deletedAt": self.deleted_at.map(dt_to_iso),
            "shareId": share_id,
        })
    }
}

impl LinkRow {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "url": self.url,
            "slug": self.slug,
            "userId": self.user_id,
            "teamId": self.team_id,
            "createdAt": dt_to_iso(self.created_at),
            "updatedAt": self.updated_at.map(dt_to_iso),
            "deletedAt": null,
        })
    }
}

impl PixelRow {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "slug": self.slug,
            "userId": self.user_id,
            "teamId": self.team_id,
            "createdAt": dt_to_iso(self.created_at),
            "updatedAt": self.updated_at.map(dt_to_iso),
            "deletedAt": null,
        })
    }
}

impl BoardRow {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "type": self.board_type,
            "name": self.name,
            "description": self.description,
            "parameters": self.parameters,
            "userId": self.user_id,
            "teamId": self.team_id,
            "createdAt": dt_to_iso(self.created_at),
            "updatedAt": self.updated_at.map(dt_to_iso),
        })
    }
}

fn opt_uuid_sqlite(s: Option<String>) -> Result<Option<Uuid>, DbError> {
    s.as_deref().map(parse_uuid).transpose()
}

fn ws_from_sqlite(r: &sqlx::sqlite::SqliteRow) -> Result<WebsiteRow, DbError> {
    let rc_opt: Option<String> = r.get("replay_config");
    let rc = rc_opt
        .map(|s| opt_json_str(Some(s)))
        .filter(|v| !v.is_null());
    Ok(WebsiteRow {
        id: parse_uuid(r.get::<&str, _>("website_id"))?,
        name: r.get("name"),
        domain: r.get("domain"),
        reset_at: r.get::<Option<i64>, _>("reset_at").map(ms_to_dt),
        user_id: opt_uuid_sqlite(r.get("user_id"))?,
        team_id: opt_uuid_sqlite(r.get("team_id"))?,
        created_by: opt_uuid_sqlite(r.get("created_by"))?,
        recorder_enabled: r.get::<i64, _>("recorder_enabled") != 0,
        replay_config: rc,
        created_at: ms_to_dt(r.get("created_at")),
        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
        deleted_at: r.get::<Option<i64>, _>("deleted_at").map(ms_to_dt),
    })
}

fn ws_from_pg(r: &sqlx::postgres::PgRow) -> WebsiteRow {
    WebsiteRow {
        id: r.get("website_id"),
        name: r.get("name"),
        domain: r.get("domain"),
        reset_at: r.get("reset_at"),
        user_id: r.get("user_id"),
        team_id: r.get("team_id"),
        created_by: r.get("created_by"),
        recorder_enabled: r.get("recorder_enabled"),
        replay_config: r.get("replay_config"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
        deleted_at: r.get("deleted_at"),
    }
}

fn asset_order_col(order_by: Option<&str>, allow_domain: bool) -> &'static str {
    match order_by {
        Some("name") => "name",
        Some("domain") if allow_domain => "domain",
        Some("slug") if !allow_domain => "slug",
        Some("url") if !allow_domain => "url",
        Some("updatedAt") => "updated_at",
        _ => "created_at",
    }
}

impl DbPools {
    // ---- Entity Lookup (Cross-table Authorization & ID Uniqueness) ----

    pub async fn get_entity_owner(&self, entity_id: Uuid) -> Result<Option<EntityOwner>, DbError> {
        if let Some(w) = self.get_website(entity_id).await?
            && w.deleted_at.is_none()
        {
            return Ok(Some(EntityOwner {
                id: w.id,
                kind: "website",
                user_id: w.user_id,
                team_id: w.team_id,
            }));
        }
        if let Some(l) = self.get_link(entity_id).await? {
            return Ok(Some(EntityOwner {
                id: l.id,
                kind: "link",
                user_id: l.user_id,
                team_id: l.team_id,
            }));
        }
        if let Some(p) = self.get_pixel(entity_id).await? {
            return Ok(Some(EntityOwner {
                id: p.id,
                kind: "pixel",
                user_id: p.user_id,
                team_id: p.team_id,
            }));
        }
        if let Some(b) = self.get_board(entity_id).await? {
            return Ok(Some(EntityOwner {
                id: b.id,
                kind: "board",
                user_id: b.user_id,
                team_id: b.team_id,
            }));
        }
        Ok(None)
    }

    pub async fn is_entity_id_in_use(&self, id: Uuid) -> Result<bool, DbError> {
        if self.get_entity_owner(id).await?.is_some() {
            return Ok(true);
        }
        self.user_exists_any_by_id(id).await
    }

    // ---- Websites ----

    pub async fn get_website(&self, website_id: Uuid) -> Result<Option<WebsiteRow>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT website_id, name, domain, reset_at, user_id, team_id, created_by, \
                     recorder_enabled, replay_config, created_at, updated_at, deleted_at \
                     FROM website WHERE website_id = ?",
                )
                .bind(website_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                row.as_ref().map(ws_from_sqlite).transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT website_id, name, domain, reset_at, user_id, team_id, created_by, \
                     recorder_enabled, replay_config, created_at, updated_at, deleted_at \
                     FROM website WHERE website_id = $1",
                )
                .bind(website_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.as_ref().map(ws_from_pg))
            }
        }
    }

    pub async fn create_website(
        &self,
        id: Uuid,
        name: &str,
        domain: Option<&str>,
        user_id: Option<Uuid>,
        team_id: Option<Uuid>,
        created_by: Uuid,
    ) -> Result<WebsiteRow, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO website (website_id, name, domain, user_id, team_id, created_by, recorder_enabled, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, 0, ?, ?)",
                )
                .bind(id.to_string())
                .bind(name)
                .bind(domain)
                .bind(user_id.map(|u| u.to_string()))
                .bind(team_id.map(|u| u.to_string()))
                .bind(created_by.to_string())
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO website (website_id, name, domain, user_id, team_id, created_by, recorder_enabled, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, FALSE, $7, $7)",
                )
                .bind(id)
                .bind(name)
                .bind(domain)
                .bind(user_id)
                .bind(team_id)
                .bind(created_by)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(WebsiteRow {
            id,
            name: name.to_string(),
            domain: domain.map(ToString::to_string),
            reset_at: None,
            user_id,
            team_id,
            created_by: Some(created_by),
            recorder_enabled: false,
            replay_config: None,
            created_at: now,
            updated_at: Some(now),
            deleted_at: None,
        })
    }

    pub async fn update_website(
        &self,
        website_id: Uuid,
        name: Option<&str>,
        domain: Option<&str>,
        replay_config: Option<Option<Value>>,
        recorder_enabled: Option<bool>,
    ) -> Result<Option<WebsiteRow>, DbError> {
        let Some(curr) = self.get_website(website_id).await? else {
            return Ok(None);
        };
        let next_name = name.unwrap_or(&curr.name);
        let next_domain = domain.or(curr.domain.as_deref());
        let next_rc = match replay_config {
            Some(v) => v,
            None => curr.replay_config,
        };
        let next_enabled = recorder_enabled.unwrap_or(curr.recorder_enabled);
        let now = Utc::now();

        match self {
            Self::Sqlite { write_pool, .. } => {
                let rc_str = next_rc.as_ref().map(|v| v.to_string());
                sqlx::query(
                    "UPDATE website SET name = ?, domain = ?, replay_config = ?, recorder_enabled = ?, updated_at = ? \
                     WHERE website_id = ?",
                )
                .bind(next_name)
                .bind(next_domain)
                .bind(rc_str)
                .bind(i64::from(next_enabled))
                .bind(now.timestamp_millis())
                .bind(website_id.to_string())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "UPDATE website SET name = $1, domain = $2, replay_config = $3, recorder_enabled = $4, updated_at = $5 \
                     WHERE website_id = $6",
                )
                .bind(next_name)
                .bind(next_domain)
                .bind(&next_rc)
                .bind(next_enabled)
                .bind(now)
                .bind(website_id)
                .execute(pool)
                .await?;
            }
        }
        self.get_website(website_id).await
    }

    pub async fn reset_website(&self, website_id: Uuid) -> Result<Option<WebsiteRow>, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let wid = website_id.to_string();
                for tbl in [
                    "session_replay_saved",
                    "session_replay",
                    "heatmap_event",
                    "revenue",
                    "error_event",
                    "error_issue",
                    "error_rate_limit",
                    "event_data",
                    "session_data",
                    "session_link",
                    "website_event",
                    "session",
                ] {
                    let sql = format!("DELETE FROM {tbl} WHERE website_id = ?");
                    sqlx::query(&sql).bind(&wid).execute(&mut *tx).await?;
                }
                sqlx::query("UPDATE website SET reset_at = ?, updated_at = ? WHERE website_id = ?")
                    .bind(now.timestamp_millis())
                    .bind(now.timestamp_millis())
                    .bind(&wid)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query("SELECT website_id FROM website WHERE website_id=$1 FOR UPDATE")
                    .bind(website_id)
                    .execute(&mut *tx)
                    .await?;
                for tbl in [
                    "session_replay_saved",
                    "session_replay",
                    "heatmap_event",
                    "revenue",
                    "error_event",
                    "error_issue",
                    "error_rate_limit",
                    "event_data",
                    "session_data",
                    "session_link",
                    "website_event",
                    "session",
                ] {
                    let sql = format!("DELETE FROM {tbl} WHERE website_id = $1");
                    sqlx::query(&sql).bind(website_id).execute(&mut *tx).await?;
                }
                sqlx::query(
                    "UPDATE website SET reset_at = $1, updated_at = $1 WHERE website_id = $2",
                )
                .bind(now)
                .bind(website_id)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
        }
        self.get_website(website_id).await
    }

    pub async fn delete_website(&self, website_id: Uuid, cloud_mode: bool) -> Result<(), DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let wid = website_id.to_string();
                for tbl in [
                    "session_replay_saved",
                    "session_replay",
                    "heatmap_event",
                    "revenue",
                    "error_event",
                    "error_issue",
                    "error_rate_limit",
                    "event_data",
                    "session_data",
                    "session_link",
                    "website_event",
                    "session",
                    "report",
                    "segment",
                    "annotation",
                ] {
                    let sql = format!("DELETE FROM {tbl} WHERE website_id = ?");
                    sqlx::query(&sql).bind(&wid).execute(&mut *tx).await?;
                }
                sqlx::query("DELETE FROM share WHERE entity_id = ?")
                    .bind(&wid)
                    .execute(&mut *tx)
                    .await?;
                if cloud_mode {
                    sqlx::query("UPDATE website SET deleted_at = ? WHERE website_id = ?")
                        .bind(now.timestamp_millis())
                        .bind(&wid)
                        .execute(&mut *tx)
                        .await?;
                } else {
                    sqlx::query("DELETE FROM website WHERE website_id = ?")
                        .bind(&wid)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query("SELECT website_id FROM website WHERE website_id=$1 FOR UPDATE")
                    .bind(website_id)
                    .execute(&mut *tx)
                    .await?;
                for tbl in [
                    "session_replay_saved",
                    "session_replay",
                    "heatmap_event",
                    "revenue",
                    "error_event",
                    "error_issue",
                    "error_rate_limit",
                    "event_data",
                    "session_data",
                    "session_link",
                    "website_event",
                    "session",
                    "report",
                    "segment",
                    "annotation",
                ] {
                    let sql = format!("DELETE FROM {tbl} WHERE website_id = $1");
                    sqlx::query(&sql).bind(website_id).execute(&mut *tx).await?;
                }
                sqlx::query("DELETE FROM share WHERE entity_id = $1")
                    .bind(website_id)
                    .execute(&mut *tx)
                    .await?;
                if cloud_mode {
                    sqlx::query("UPDATE website SET deleted_at = $1 WHERE website_id = $2")
                        .bind(now)
                        .bind(website_id)
                        .execute(&mut *tx)
                        .await?;
                } else {
                    sqlx::query("DELETE FROM website WHERE website_id = $1")
                        .bind(website_id)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
            }
        }
        Ok(())
    }

    pub async fn transfer_website(
        &self,
        website_id: Uuid,
        new_user_id: Option<Uuid>,
        new_team_id: Option<Uuid>,
    ) -> Result<Option<WebsiteRow>, DbError> {
        let Some(curr) = self.get_website(website_id).await? else {
            return Ok(None);
        };
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                sqlx::query(
                    "UPDATE website SET user_id = ?, team_id = ?, updated_at = ? WHERE website_id = ?",
                )
                .bind(new_user_id.map(|u| u.to_string()))
                .bind(new_team_id.map(|u| u.to_string()))
                .bind(now.timestamp_millis())
                .bind(website_id.to_string())
                .execute(&mut *tx)
                .await?;

                // Move single-website boards belonging to the previous owner/team
                let wid_str = website_id.to_string();
                if let Some(tid) = curr.team_id {
                    sqlx::query(
                        "UPDATE board SET user_id = ?, team_id = ?, updated_at = ? \
                         WHERE type = 'website' AND team_id = ? AND json_extract(parameters, '$.websiteId') = ?",
                    )
                    .bind(new_user_id.map(|u| u.to_string()))
                    .bind(new_team_id.map(|u| u.to_string()))
                    .bind(now.timestamp_millis())
                    .bind(tid.to_string())
                    .bind(&wid_str)
                    .execute(&mut *tx)
                    .await?;
                } else if let Some(uid) = curr.user_id {
                    sqlx::query(
                        "UPDATE board SET user_id = ?, team_id = ?, updated_at = ? \
                         WHERE type = 'website' AND user_id = ? AND team_id IS NULL AND json_extract(parameters, '$.websiteId') = ?",
                    )
                    .bind(new_user_id.map(|u| u.to_string()))
                    .bind(new_team_id.map(|u| u.to_string()))
                    .bind(now.timestamp_millis())
                    .bind(uid.to_string())
                    .bind(&wid_str)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query(
                    "UPDATE website SET user_id = $1, team_id = $2, updated_at = $3 WHERE website_id = $4",
                )
                .bind(new_user_id)
                .bind(new_team_id)
                .bind(now)
                .bind(website_id)
                .execute(&mut *tx)
                .await?;

                let wid_str = website_id.to_string();
                if let Some(tid) = curr.team_id {
                    sqlx::query(
                        "UPDATE board SET user_id = $1, team_id = $2, updated_at = $3 \
                         WHERE type = 'website' AND team_id = $4 AND parameters->>'websiteId' = $5",
                    )
                    .bind(new_user_id)
                    .bind(new_team_id)
                    .bind(now)
                    .bind(tid)
                    .bind(&wid_str)
                    .execute(&mut *tx)
                    .await?;
                } else if let Some(uid) = curr.user_id {
                    sqlx::query(
                        "UPDATE board SET user_id = $1, team_id = $2, updated_at = $3 \
                         WHERE type = 'website' AND user_id = $4 AND team_id IS NULL AND parameters->>'websiteId' = $5",
                    )
                    .bind(new_user_id)
                    .bind(new_team_id)
                    .bind(now)
                    .bind(uid)
                    .bind(&wid_str)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
            }
        }
        self.get_website(website_id).await
    }

    pub async fn list_websites_scoped(
        &self,
        scope: WebsiteListScope,
        q: &ListQuery,
    ) -> Result<PageResult<Value>, DbError> {
        let dir = if q.sort_descending { "DESC" } else { "ASC" };
        let col = asset_order_col(q.order_by.as_deref(), true);
        let search_like = q.search.as_deref().map(sql_like_escape);

        match self {
            Self::Sqlite { read_pool, .. } => {
                let (scope_where, scope_bind) = match scope {
                    WebsiteListScope::User(uid) => ("w.user_id = ?", Some(uid.to_string())),
                    WebsiteListScope::UserInclTeams(uid) => (
                        "(w.user_id = ? OR EXISTS (SELECT 1 FROM team_user tu INNER JOIN team t ON t.team_id = tu.team_id WHERE tu.team_id = w.team_id AND tu.user_id = ? AND t.deleted_at IS NULL))",
                        Some(uid.to_string()),
                    ),
                    WebsiteListScope::Team(tid) => ("w.team_id = ?", Some(tid.to_string())),
                    WebsiteListScope::AllAdmin => ("1=1", None),
                };
                let search_where = if search_like.is_some() {
                    "AND (LOWER(w.name) LIKE LOWER(?) OR LOWER(COALESCE(w.domain, '')) LIKE LOWER(?))"
                } else {
                    ""
                };
                let count_sql = format!(
                    "SELECT COUNT(*) FROM website w WHERE w.deleted_at IS NULL AND {scope_where} {search_where}"
                );
                let mut cq = sqlx::query_scalar::<_, i64>(&count_sql);
                if let Some(ref b) = scope_bind {
                    cq = cq.bind(b);
                    if matches!(scope, WebsiteListScope::UserInclTeams(_)) {
                        cq = cq.bind(b);
                    }
                }
                if let Some(ref like) = search_like {
                    cq = cq.bind(like).bind(like);
                }
                let count = cq.fetch_one(read_pool).await?;

                let sql = format!(
                    "SELECT w.website_id, w.name, w.domain, w.reset_at, w.user_id, w.team_id, w.created_by, \
                     w.recorder_enabled, w.replay_config, w.created_at, w.updated_at, w.deleted_at, \
                     (SELECT s.slug FROM share s WHERE s.entity_id = w.website_id ORDER BY s.created_at DESC LIMIT 1) AS share_slug \
                     FROM website w WHERE w.deleted_at IS NULL AND {scope_where} {search_where} \
                     ORDER BY w.{col} {dir} LIMIT ? OFFSET ?"
                );
                let mut dq = sqlx::query(&sql);
                if let Some(ref b) = scope_bind {
                    dq = dq.bind(b);
                    if matches!(scope, WebsiteListScope::UserInclTeams(_)) {
                        dq = dq.bind(b);
                    }
                }
                if let Some(ref like) = search_like {
                    dq = dq.bind(like).bind(like);
                }
                let rows = dq
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(read_pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    let ws = ws_from_sqlite(&r)?;
                    let share_slug: Option<String> = r.get("share_slug");
                    data.push(ws.to_json(share_slug.as_deref()));
                }
                Ok(PageResult {
                    data,
                    count,
                    page: q.page,
                    page_size: q.page_size,
                    order_by: q.order_by.clone(),
                    search: q.search.clone(),
                })
            }
            Self::Postgres { pool } => {
                let mut idx = 1usize;
                let mut binds_uuid: Vec<Uuid> = Vec::new();
                let scope_where = match scope {
                    WebsiteListScope::User(uid) => {
                        binds_uuid.push(uid);
                        let s = format!("w.user_id = ${idx}");
                        idx += 1;
                        s
                    }
                    WebsiteListScope::UserInclTeams(uid) => {
                        binds_uuid.push(uid);
                        let s = format!(
                            "(w.user_id = ${idx} OR EXISTS (SELECT 1 FROM team_user tu INNER JOIN team t ON t.team_id = tu.team_id WHERE tu.team_id = w.team_id AND tu.user_id = ${idx} AND t.deleted_at IS NULL))"
                        );
                        idx += 1;
                        s
                    }
                    WebsiteListScope::Team(tid) => {
                        binds_uuid.push(tid);
                        let s = format!("w.team_id = ${idx}");
                        idx += 1;
                        s
                    }
                    WebsiteListScope::AllAdmin => "TRUE".to_string(),
                };
                let search_where = if search_like.is_some() {
                    let s =
                        format!("AND (w.name ILIKE ${idx} OR COALESCE(w.domain, '') ILIKE ${idx})");
                    idx += 1;
                    s
                } else {
                    String::new()
                };
                let count_sql = format!(
                    "SELECT COUNT(*) FROM website w WHERE w.deleted_at IS NULL AND {scope_where} {search_where}"
                );
                let mut cq = sqlx::query_scalar::<_, i64>(&count_sql);
                for u in &binds_uuid {
                    cq = cq.bind(u);
                }
                if let Some(ref like) = search_like {
                    cq = cq.bind(like);
                }
                let count = cq.fetch_one(pool).await?;

                let sql = format!(
                    "SELECT w.website_id, w.name, w.domain, w.reset_at, w.user_id, w.team_id, w.created_by, \
                     w.recorder_enabled, w.replay_config, w.created_at, w.updated_at, w.deleted_at, \
                     (SELECT s.slug FROM share s WHERE s.entity_id = w.website_id ORDER BY s.created_at DESC LIMIT 1) AS share_slug \
                     FROM website w WHERE w.deleted_at IS NULL AND {scope_where} {search_where} \
                     ORDER BY w.{col} {dir} LIMIT ${idx} OFFSET ${}",
                    idx + 1
                );
                let mut dq = sqlx::query(&sql);
                for u in &binds_uuid {
                    dq = dq.bind(u);
                }
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq.bind(q.limit()).bind(q.offset()).fetch_all(pool).await?;
                let data = rows
                    .into_iter()
                    .map(|r| {
                        let ws = ws_from_pg(&r);
                        let share_slug: Option<String> = r.get("share_slug");
                        ws.to_json(share_slug.as_deref())
                    })
                    .collect();
                Ok(PageResult {
                    data,
                    count,
                    page: q.page,
                    page_size: q.page_size,
                    order_by: q.order_by.clone(),
                    search: q.search.clone(),
                })
            }
        }
    }

    // ---- Links ----

    pub async fn get_link(&self, link_id: Uuid) -> Result<Option<LinkRow>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT link_id, name, url, slug, user_id, team_id, created_at, updated_at \
                     FROM link WHERE link_id = ? AND deleted_at IS NULL",
                )
                .bind(link_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    Ok(LinkRow {
                        id: parse_uuid(r.get::<&str, _>("link_id"))?,
                        name: r.get("name"),
                        url: r.get("url"),
                        slug: r.get("slug"),
                        user_id: opt_uuid_sqlite(r.get("user_id"))?,
                        team_id: opt_uuid_sqlite(r.get("team_id"))?,
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT link_id, name, url, slug, user_id, team_id, created_at, updated_at \
                     FROM link WHERE link_id = $1 AND deleted_at IS NULL",
                )
                .bind(link_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| LinkRow {
                    id: r.get("link_id"),
                    name: r.get("name"),
                    url: r.get("url"),
                    slug: r.get("slug"),
                    user_id: r.get("user_id"),
                    team_id: r.get("team_id"),
                    created_at: r.get("created_at"),
                    updated_at: r.get("updated_at"),
                }))
            }
        }
    }

    pub async fn get_link_by_slug(&self, slug: &str) -> Result<Option<LinkRow>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT link_id, name, url, slug, user_id, team_id, created_at, updated_at \
                     FROM link WHERE slug = ? AND deleted_at IS NULL",
                )
                .bind(slug)
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    Ok(LinkRow {
                        id: parse_uuid(r.get::<&str, _>("link_id"))?,
                        name: r.get("name"),
                        url: r.get("url"),
                        slug: r.get("slug"),
                        user_id: opt_uuid_sqlite(r.get("user_id"))?,
                        team_id: opt_uuid_sqlite(r.get("team_id"))?,
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT link_id, name, url, slug, user_id, team_id, created_at, updated_at \
                     FROM link WHERE slug = $1 AND deleted_at IS NULL",
                )
                .bind(slug)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| LinkRow {
                    id: r.get("link_id"),
                    name: r.get("name"),
                    url: r.get("url"),
                    slug: r.get("slug"),
                    user_id: r.get("user_id"),
                    team_id: r.get("team_id"),
                    created_at: r.get("created_at"),
                    updated_at: r.get("updated_at"),
                }))
            }
        }
    }

    pub async fn create_link(
        &self,
        id: Uuid,
        name: &str,
        url: &str,
        slug: &str,
        user_id: Option<Uuid>,
        team_id: Option<Uuid>,
    ) -> Result<LinkRow, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO link (link_id, name, url, slug, user_id, team_id, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(name)
                .bind(url)
                .bind(slug)
                .bind(user_id.map(|u| u.to_string()))
                .bind(team_id.map(|u| u.to_string()))
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO link (link_id, name, url, slug, user_id, team_id, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
                )
                .bind(id)
                .bind(name)
                .bind(url)
                .bind(slug)
                .bind(user_id)
                .bind(team_id)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(LinkRow {
            id,
            name: name.to_string(),
            url: url.to_string(),
            slug: slug.to_string(),
            user_id,
            team_id,
            created_at: now,
            updated_at: Some(now),
        })
    }

    pub async fn update_link(
        &self,
        link_id: Uuid,
        name: Option<&str>,
        url: Option<&str>,
        slug: Option<&str>,
    ) -> Result<Option<LinkRow>, DbError> {
        let Some(curr) = self.get_link(link_id).await? else {
            return Ok(None);
        };
        let next_name = name.unwrap_or(&curr.name);
        let next_url = url.unwrap_or(&curr.url);
        let next_slug = slug.unwrap_or(&curr.slug);
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "UPDATE link SET name = ?, url = ?, slug = ?, updated_at = ? WHERE link_id = ?",
                )
                .bind(next_name)
                .bind(next_url)
                .bind(next_slug)
                .bind(now.timestamp_millis())
                .bind(link_id.to_string())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "UPDATE link SET name = $1, url = $2, slug = $3, updated_at = $4 WHERE link_id = $5",
                )
                .bind(next_name)
                .bind(next_url)
                .bind(next_slug)
                .bind(now)
                .bind(link_id)
                .execute(pool)
                .await?;
            }
        }
        self.get_link(link_id).await
    }

    pub async fn delete_link(&self, link_id: Uuid, cloud_mode: bool) -> Result<(), DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let lid = link_id.to_string();
                sqlx::query("DELETE FROM website_event WHERE website_id = ?")
                    .bind(&lid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM session WHERE website_id = ?")
                    .bind(&lid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM share WHERE entity_id = ?")
                    .bind(&lid)
                    .execute(&mut *tx)
                    .await?;
                if cloud_mode {
                    sqlx::query("UPDATE link SET deleted_at = ? WHERE link_id = ?")
                        .bind(now.timestamp_millis())
                        .bind(&lid)
                        .execute(&mut *tx)
                        .await?;
                } else {
                    sqlx::query("DELETE FROM link WHERE link_id = ?")
                        .bind(&lid)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query("SELECT link_id FROM link WHERE link_id=$1 FOR UPDATE")
                    .bind(link_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM website_event WHERE website_id = $1")
                    .bind(link_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM session WHERE website_id = $1")
                    .bind(link_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM share WHERE entity_id = $1")
                    .bind(link_id)
                    .execute(&mut *tx)
                    .await?;
                if cloud_mode {
                    sqlx::query("UPDATE link SET deleted_at = $1 WHERE link_id = $2")
                        .bind(now)
                        .bind(link_id)
                        .execute(&mut *tx)
                        .await?;
                } else {
                    sqlx::query("DELETE FROM link WHERE link_id = $1")
                        .bind(link_id)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
            }
        }
        Ok(())
    }

    pub async fn list_links_scoped(
        &self,
        user_id: Option<Uuid>,
        team_id: Option<Uuid>,
        q: &ListQuery,
    ) -> Result<PageResult<Value>, DbError> {
        let dir = if q.sort_descending { "DESC" } else { "ASC" };
        let col = asset_order_col(q.order_by.as_deref(), false);
        let search_like = q.search.as_deref().map(sql_like_escape);

        match self {
            Self::Sqlite { read_pool, .. } => {
                let (scope_where, scope_val) = if let Some(tid) = team_id {
                    ("team_id = ?", tid.to_string())
                } else {
                    ("user_id = ?", user_id.unwrap_or_default().to_string())
                };
                let sw = if search_like.is_some() {
                    "AND (LOWER(name) LIKE LOWER(?) OR LOWER(url) LIKE LOWER(?) OR LOWER(slug) LIKE LOWER(?))"
                } else {
                    ""
                };
                let csql = format!(
                    "SELECT COUNT(*) FROM link WHERE deleted_at IS NULL AND {scope_where} {sw}"
                );
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(&scope_val);
                if let Some(ref like) = search_like {
                    cq = cq.bind(like).bind(like).bind(like);
                }
                let count = cq.fetch_one(read_pool).await?;

                let sql = format!(
                    "SELECT link_id, name, url, slug, user_id, team_id, created_at, updated_at \
                     FROM link WHERE deleted_at IS NULL AND {scope_where} {sw} ORDER BY {col} {dir} LIMIT ? OFFSET ?"
                );
                let mut dq = sqlx::query(&sql).bind(&scope_val);
                if let Some(ref like) = search_like {
                    dq = dq.bind(like).bind(like).bind(like);
                }
                let rows = dq
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(read_pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    data.push(
                        LinkRow {
                            id: parse_uuid(r.get::<&str, _>("link_id"))?,
                            name: r.get("name"),
                            url: r.get("url"),
                            slug: r.get("slug"),
                            user_id: opt_uuid_sqlite(r.get("user_id"))?,
                            team_id: opt_uuid_sqlite(r.get("team_id"))?,
                            created_at: ms_to_dt(r.get("created_at")),
                            updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                        }
                        .to_json(),
                    );
                }
                Ok(PageResult {
                    data,
                    count,
                    page: q.page,
                    page_size: q.page_size,
                    order_by: q.order_by.clone(),
                    search: q.search.clone(),
                })
            }
            Self::Postgres { pool } => {
                let (scope_where, scope_val) = if let Some(tid) = team_id {
                    ("team_id = $1", tid)
                } else {
                    ("user_id = $1", user_id.unwrap_or_default())
                };
                let sw = if search_like.is_some() {
                    "AND (name ILIKE $2 OR url ILIKE $2 OR slug ILIKE $2)"
                } else {
                    ""
                };
                let csql = format!(
                    "SELECT COUNT(*) FROM link WHERE deleted_at IS NULL AND {scope_where} {sw}"
                );
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(scope_val);
                if let Some(ref like) = search_like {
                    cq = cq.bind(like);
                }
                let count = cq.fetch_one(pool).await?;
                let lim_idx = if search_like.is_some() { 3 } else { 2 };
                let sql = format!(
                    "SELECT link_id, name, url, slug, user_id, team_id, created_at, updated_at \
                     FROM link WHERE deleted_at IS NULL AND {scope_where} {sw} ORDER BY {col} {dir} LIMIT ${lim_idx} OFFSET ${}",
                    lim_idx + 1
                );
                let mut dq = sqlx::query(&sql).bind(scope_val);
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq.bind(q.limit()).bind(q.offset()).fetch_all(pool).await?;
                let data = rows
                    .into_iter()
                    .map(|r| {
                        LinkRow {
                            id: r.get("link_id"),
                            name: r.get("name"),
                            url: r.get("url"),
                            slug: r.get("slug"),
                            user_id: r.get("user_id"),
                            team_id: r.get("team_id"),
                            created_at: r.get("created_at"),
                            updated_at: r.get("updated_at"),
                        }
                        .to_json()
                    })
                    .collect();
                Ok(PageResult {
                    data,
                    count,
                    page: q.page,
                    page_size: q.page_size,
                    order_by: q.order_by.clone(),
                    search: q.search.clone(),
                })
            }
        }
    }

    // ---- Pixels ----

    pub async fn get_pixel(&self, pixel_id: Uuid) -> Result<Option<PixelRow>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT pixel_id, name, slug, user_id, team_id, created_at, updated_at \
                     FROM pixel WHERE pixel_id = ? AND deleted_at IS NULL",
                )
                .bind(pixel_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    Ok(PixelRow {
                        id: parse_uuid(r.get::<&str, _>("pixel_id"))?,
                        name: r.get("name"),
                        slug: r.get("slug"),
                        user_id: opt_uuid_sqlite(r.get("user_id"))?,
                        team_id: opt_uuid_sqlite(r.get("team_id"))?,
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT pixel_id, name, slug, user_id, team_id, created_at, updated_at \
                     FROM pixel WHERE pixel_id = $1 AND deleted_at IS NULL",
                )
                .bind(pixel_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| PixelRow {
                    id: r.get("pixel_id"),
                    name: r.get("name"),
                    slug: r.get("slug"),
                    user_id: r.get("user_id"),
                    team_id: r.get("team_id"),
                    created_at: r.get("created_at"),
                    updated_at: r.get("updated_at"),
                }))
            }
        }
    }

    pub async fn get_pixel_by_slug(&self, slug: &str) -> Result<Option<PixelRow>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT pixel_id, name, slug, user_id, team_id, created_at, updated_at \
                     FROM pixel WHERE slug = ? AND deleted_at IS NULL",
                )
                .bind(slug)
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    Ok(PixelRow {
                        id: parse_uuid(r.get::<&str, _>("pixel_id"))?,
                        name: r.get("name"),
                        slug: r.get("slug"),
                        user_id: opt_uuid_sqlite(r.get("user_id"))?,
                        team_id: opt_uuid_sqlite(r.get("team_id"))?,
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT pixel_id, name, slug, user_id, team_id, created_at, updated_at \
                     FROM pixel WHERE slug = $1 AND deleted_at IS NULL",
                )
                .bind(slug)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| PixelRow {
                    id: r.get("pixel_id"),
                    name: r.get("name"),
                    slug: r.get("slug"),
                    user_id: r.get("user_id"),
                    team_id: r.get("team_id"),
                    created_at: r.get("created_at"),
                    updated_at: r.get("updated_at"),
                }))
            }
        }
    }

    pub async fn create_pixel(
        &self,
        id: Uuid,
        name: &str,
        slug: &str,
        user_id: Option<Uuid>,
        team_id: Option<Uuid>,
    ) -> Result<PixelRow, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO pixel (pixel_id, name, slug, user_id, team_id, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(name)
                .bind(slug)
                .bind(user_id.map(|u| u.to_string()))
                .bind(team_id.map(|u| u.to_string()))
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO pixel (pixel_id, name, slug, user_id, team_id, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $6)",
                )
                .bind(id)
                .bind(name)
                .bind(slug)
                .bind(user_id)
                .bind(team_id)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(PixelRow {
            id,
            name: name.to_string(),
            slug: slug.to_string(),
            user_id,
            team_id,
            created_at: now,
            updated_at: Some(now),
        })
    }

    pub async fn update_pixel(
        &self,
        pixel_id: Uuid,
        name: Option<&str>,
        slug: Option<&str>,
    ) -> Result<Option<PixelRow>, DbError> {
        let Some(curr) = self.get_pixel(pixel_id).await? else {
            return Ok(None);
        };
        let next_name = name.unwrap_or(&curr.name);
        let next_slug = slug.unwrap_or(&curr.slug);
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "UPDATE pixel SET name = ?, slug = ?, updated_at = ? WHERE pixel_id = ?",
                )
                .bind(next_name)
                .bind(next_slug)
                .bind(now.timestamp_millis())
                .bind(pixel_id.to_string())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "UPDATE pixel SET name = $1, slug = $2, updated_at = $3 WHERE pixel_id = $4",
                )
                .bind(next_name)
                .bind(next_slug)
                .bind(now)
                .bind(pixel_id)
                .execute(pool)
                .await?;
            }
        }
        self.get_pixel(pixel_id).await
    }

    pub async fn delete_pixel(&self, pixel_id: Uuid, cloud_mode: bool) -> Result<(), DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let pid = pixel_id.to_string();
                sqlx::query("DELETE FROM website_event WHERE website_id = ?")
                    .bind(&pid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM session WHERE website_id = ?")
                    .bind(&pid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM share WHERE entity_id = ?")
                    .bind(&pid)
                    .execute(&mut *tx)
                    .await?;
                if cloud_mode {
                    sqlx::query("UPDATE pixel SET deleted_at = ? WHERE pixel_id = ?")
                        .bind(now.timestamp_millis())
                        .bind(&pid)
                        .execute(&mut *tx)
                        .await?;
                } else {
                    sqlx::query("DELETE FROM pixel WHERE pixel_id = ?")
                        .bind(&pid)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query("SELECT pixel_id FROM pixel WHERE pixel_id=$1 FOR UPDATE")
                    .bind(pixel_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM website_event WHERE website_id = $1")
                    .bind(pixel_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM session WHERE website_id = $1")
                    .bind(pixel_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM share WHERE entity_id = $1")
                    .bind(pixel_id)
                    .execute(&mut *tx)
                    .await?;
                if cloud_mode {
                    sqlx::query("UPDATE pixel SET deleted_at = $1 WHERE pixel_id = $2")
                        .bind(now)
                        .bind(pixel_id)
                        .execute(&mut *tx)
                        .await?;
                } else {
                    sqlx::query("DELETE FROM pixel WHERE pixel_id = $1")
                        .bind(pixel_id)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
            }
        }
        Ok(())
    }

    pub async fn list_pixels_scoped(
        &self,
        user_id: Option<Uuid>,
        team_id: Option<Uuid>,
        q: &ListQuery,
    ) -> Result<PageResult<Value>, DbError> {
        let dir = if q.sort_descending { "DESC" } else { "ASC" };
        let col = asset_order_col(q.order_by.as_deref(), false);
        let search_like = q.search.as_deref().map(sql_like_escape);

        match self {
            Self::Sqlite { read_pool, .. } => {
                let (scope_where, scope_val) = if let Some(tid) = team_id {
                    ("team_id = ?", tid.to_string())
                } else {
                    ("user_id = ?", user_id.unwrap_or_default().to_string())
                };
                let sw = if search_like.is_some() {
                    "AND (LOWER(name) LIKE LOWER(?) OR LOWER(slug) LIKE LOWER(?))"
                } else {
                    ""
                };
                let csql = format!(
                    "SELECT COUNT(*) FROM pixel WHERE deleted_at IS NULL AND {scope_where} {sw}"
                );
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(&scope_val);
                if let Some(ref like) = search_like {
                    cq = cq.bind(like).bind(like);
                }
                let count = cq.fetch_one(read_pool).await?;

                let sql = format!(
                    "SELECT pixel_id, name, slug, user_id, team_id, created_at, updated_at \
                     FROM pixel WHERE deleted_at IS NULL AND {scope_where} {sw} ORDER BY {col} {dir} LIMIT ? OFFSET ?"
                );
                let mut dq = sqlx::query(&sql).bind(&scope_val);
                if let Some(ref like) = search_like {
                    dq = dq.bind(like).bind(like);
                }
                let rows = dq
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(read_pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    data.push(
                        PixelRow {
                            id: parse_uuid(r.get::<&str, _>("pixel_id"))?,
                            name: r.get("name"),
                            slug: r.get("slug"),
                            user_id: opt_uuid_sqlite(r.get("user_id"))?,
                            team_id: opt_uuid_sqlite(r.get("team_id"))?,
                            created_at: ms_to_dt(r.get("created_at")),
                            updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                        }
                        .to_json(),
                    );
                }
                Ok(PageResult {
                    data,
                    count,
                    page: q.page,
                    page_size: q.page_size,
                    order_by: q.order_by.clone(),
                    search: q.search.clone(),
                })
            }
            Self::Postgres { pool } => {
                let (scope_where, scope_val) = if let Some(tid) = team_id {
                    ("team_id = $1", tid)
                } else {
                    ("user_id = $1", user_id.unwrap_or_default())
                };
                let sw = if search_like.is_some() {
                    "AND (name ILIKE $2 OR slug ILIKE $2)"
                } else {
                    ""
                };
                let csql = format!(
                    "SELECT COUNT(*) FROM pixel WHERE deleted_at IS NULL AND {scope_where} {sw}"
                );
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(scope_val);
                if let Some(ref like) = search_like {
                    cq = cq.bind(like);
                }
                let count = cq.fetch_one(pool).await?;
                let lim_idx = if search_like.is_some() { 3 } else { 2 };
                let sql = format!(
                    "SELECT pixel_id, name, slug, user_id, team_id, created_at, updated_at \
                     FROM pixel WHERE deleted_at IS NULL AND {scope_where} {sw} ORDER BY {col} {dir} LIMIT ${lim_idx} OFFSET ${}",
                    lim_idx + 1
                );
                let mut dq = sqlx::query(&sql).bind(scope_val);
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq.bind(q.limit()).bind(q.offset()).fetch_all(pool).await?;
                let data = rows
                    .into_iter()
                    .map(|r| {
                        PixelRow {
                            id: r.get("pixel_id"),
                            name: r.get("name"),
                            slug: r.get("slug"),
                            user_id: r.get("user_id"),
                            team_id: r.get("team_id"),
                            created_at: r.get("created_at"),
                            updated_at: r.get("updated_at"),
                        }
                        .to_json()
                    })
                    .collect();
                Ok(PageResult {
                    data,
                    count,
                    page: q.page,
                    page_size: q.page_size,
                    order_by: q.order_by.clone(),
                    search: q.search.clone(),
                })
            }
        }
    }

    // ---- Boards ----

    pub async fn get_board(&self, board_id: Uuid) -> Result<Option<BoardRow>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at \
                     FROM board WHERE board_id = ?",
                )
                .bind(board_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    let p_str: &str = r.get("parameters");
                    Ok(BoardRow {
                        id: parse_uuid(r.get::<&str, _>("board_id"))?,
                        board_type: r.get("type"),
                        name: r.get("name"),
                        description: r.get("description"),
                        parameters: parse_json_str(p_str),
                        user_id: opt_uuid_sqlite(r.get("user_id"))?,
                        team_id: opt_uuid_sqlite(r.get("team_id"))?,
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at \
                     FROM board WHERE board_id = $1",
                )
                .bind(board_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| BoardRow {
                    id: r.get("board_id"),
                    board_type: r.get("type"),
                    name: r.get("name"),
                    description: r.get("description"),
                    parameters: r.get("parameters"),
                    user_id: r.get("user_id"),
                    team_id: r.get("team_id"),
                    created_at: r.get("created_at"),
                    updated_at: r.get("updated_at"),
                }))
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the existing typed call interface"
    )]
    pub async fn create_board(
        &self,
        id: Uuid,
        board_type: &str,
        name: &str,
        description: &str,
        parameters: &Value,
        user_id: Option<Uuid>,
        team_id: Option<Uuid>,
    ) -> Result<BoardRow, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO board (board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(board_type)
                .bind(name)
                .bind(description)
                .bind(parameters.to_string())
                .bind(user_id.map(|u| u.to_string()))
                .bind(team_id.map(|u| u.to_string()))
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO board (board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
                )
                .bind(id)
                .bind(board_type)
                .bind(name)
                .bind(description)
                .bind(parameters)
                .bind(user_id)
                .bind(team_id)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(BoardRow {
            id,
            board_type: board_type.to_string(),
            name: name.to_string(),
            description: description.to_string(),
            parameters: parameters.clone(),
            user_id,
            team_id,
            created_at: now,
            updated_at: Some(now),
        })
    }

    pub async fn update_board(
        &self,
        board_id: Uuid,
        board_type: Option<&str>,
        name: Option<&str>,
        description: Option<&str>,
        parameters: Option<&Value>,
    ) -> Result<Option<BoardRow>, DbError> {
        let Some(curr) = self.get_board(board_id).await? else {
            return Ok(None);
        };
        let next_type = board_type.unwrap_or(&curr.board_type);
        let next_name = name.unwrap_or(&curr.name);
        let next_desc = description.unwrap_or(&curr.description);
        let next_params = parameters.unwrap_or(&curr.parameters);
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "UPDATE board SET type = ?, name = ?, description = ?, parameters = ?, updated_at = ? \
                     WHERE board_id = ?",
                )
                .bind(next_type)
                .bind(next_name)
                .bind(next_desc)
                .bind(next_params.to_string())
                .bind(now.timestamp_millis())
                .bind(board_id.to_string())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "UPDATE board SET type = $1, name = $2, description = $3, parameters = $4, updated_at = $5 \
                     WHERE board_id = $6",
                )
                .bind(next_type)
                .bind(next_name)
                .bind(next_desc)
                .bind(next_params)
                .bind(now)
                .bind(board_id)
                .execute(pool)
                .await?;
            }
        }
        self.get_board(board_id).await
    }

    pub async fn delete_board(&self, board_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let bid = board_id.to_string();
                sqlx::query("DELETE FROM share WHERE entity_id = ?")
                    .bind(&bid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM board WHERE board_id = ?")
                    .bind(&bid)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query("DELETE FROM share WHERE entity_id = $1")
                    .bind(board_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM board WHERE board_id = $1")
                    .bind(board_id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
        }
        Ok(())
    }

    pub async fn list_boards_scoped(
        &self,
        user_id: Option<Uuid>,
        team_id: Option<Uuid>,
        q: &ListQuery,
    ) -> Result<PageResult<Value>, DbError> {
        let dir = if q.sort_descending { "DESC" } else { "ASC" };
        let col = match q.order_by.as_deref() {
            Some("name") => "name",
            Some("type") => "type",
            Some("updatedAt") => "updated_at",
            _ => "created_at",
        };
        let search_like = q.search.as_deref().map(sql_like_escape);
        match self {
            Self::Sqlite { read_pool, .. } => {
                let (scope_where, scope_val) = if let Some(tid) = team_id {
                    ("team_id = ? AND type != 'dashboard'", tid.to_string())
                } else {
                    (
                        "user_id = ? AND team_id IS NULL AND type != 'dashboard'",
                        user_id.unwrap_or_default().to_string(),
                    )
                };
                let sw = if search_like.is_some() {
                    "AND (LOWER(name) LIKE LOWER(?) OR LOWER(description) LIKE LOWER(?))"
                } else {
                    ""
                };
                let csql = format!("SELECT COUNT(*) FROM board WHERE {scope_where} {sw}");
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(&scope_val);
                if let Some(ref like) = search_like {
                    cq = cq.bind(like).bind(like);
                }
                let count = cq.fetch_one(read_pool).await?;

                let sql = format!(
                    "SELECT board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at \
                     FROM board WHERE {scope_where} {sw} ORDER BY {col} {dir} LIMIT ? OFFSET ?"
                );
                let mut dq = sqlx::query(&sql).bind(&scope_val);
                if let Some(ref like) = search_like {
                    dq = dq.bind(like).bind(like);
                }
                let rows = dq
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(read_pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    let p_str: &str = r.get("parameters");
                    data.push(
                        BoardRow {
                            id: parse_uuid(r.get::<&str, _>("board_id"))?,
                            board_type: r.get("type"),
                            name: r.get("name"),
                            description: r.get("description"),
                            parameters: parse_json_str(p_str),
                            user_id: opt_uuid_sqlite(r.get("user_id"))?,
                            team_id: opt_uuid_sqlite(r.get("team_id"))?,
                            created_at: ms_to_dt(r.get("created_at")),
                            updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                        }
                        .to_json(),
                    );
                }
                Ok(PageResult {
                    data,
                    count,
                    page: q.page,
                    page_size: q.page_size,
                    order_by: q.order_by.clone(),
                    search: q.search.clone(),
                })
            }
            Self::Postgres { pool } => {
                let (scope_where, scope_val) = if let Some(tid) = team_id {
                    ("team_id = $1 AND type != 'dashboard'", tid)
                } else {
                    (
                        "user_id = $1 AND team_id IS NULL AND type != 'dashboard'",
                        user_id.unwrap_or_default(),
                    )
                };
                let sw = if search_like.is_some() {
                    "AND (name ILIKE $2 OR description ILIKE $2)"
                } else {
                    ""
                };
                let csql = format!("SELECT COUNT(*) FROM board WHERE {scope_where} {sw}");
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(scope_val);
                if let Some(ref like) = search_like {
                    cq = cq.bind(like);
                }
                let count = cq.fetch_one(pool).await?;
                let lim_idx = if search_like.is_some() { 3 } else { 2 };
                let sql = format!(
                    "SELECT board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at \
                     FROM board WHERE {scope_where} {sw} ORDER BY {col} {dir} LIMIT ${lim_idx} OFFSET ${}",
                    lim_idx + 1
                );
                let mut dq = sqlx::query(&sql).bind(scope_val);
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq.bind(q.limit()).bind(q.offset()).fetch_all(pool).await?;
                let data = rows
                    .into_iter()
                    .map(|r| {
                        BoardRow {
                            id: r.get("board_id"),
                            board_type: r.get("type"),
                            name: r.get("name"),
                            description: r.get("description"),
                            parameters: r.get("parameters"),
                            user_id: r.get("user_id"),
                            team_id: r.get("team_id"),
                            created_at: r.get("created_at"),
                            updated_at: r.get("updated_at"),
                        }
                        .to_json()
                    })
                    .collect();
                Ok(PageResult {
                    data,
                    count,
                    page: q.page,
                    page_size: q.page_size,
                    order_by: q.order_by.clone(),
                    search: q.search.clone(),
                })
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum WebsiteListScope {
    User(Uuid),
    UserInclTeams(Uuid),
    Team(Uuid),
    AllAdmin,
}
