use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::crud_util::{
    ListQuery, PageResult, dt_to_iso, ms_to_dt, parse_json_str, parse_uuid, sql_like_escape,
};
use crate::models::ShareRecord;
use crate::pool::{DbError, DbPools};

pub fn share_to_json(s: &ShareRecord) -> Value {
    json!({
        "id": s.id,
        "entityId": s.entity_id,
        "name": s.name,
        "shareType": s.share_type,
        "slug": s.slug,
        "parameters": s.parameters,
        "createdAt": dt_to_iso(s.created_at),
        "updatedAt": s.updated_at.map(dt_to_iso),
    })
}

impl DbPools {
    // ---- Shares ----

    pub async fn get_latest_share_slug(&self, entity_id: Uuid) -> Result<Option<String>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => Ok(sqlx::query_scalar(
                "SELECT slug FROM share WHERE entity_id = ? ORDER BY created_at DESC LIMIT 1",
            )
            .bind(entity_id.to_string())
            .fetch_optional(read_pool)
            .await?),
            Self::Postgres { pool } => Ok(sqlx::query_scalar(
                "SELECT slug FROM share WHERE entity_id = $1 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(entity_id)
            .fetch_optional(pool)
            .await?),
        }
    }

    pub async fn find_share_by_slug(&self, slug: &str) -> Result<Option<ShareRecord>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at \
                     FROM share WHERE slug = ?",
                )
                .bind(slug)
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    Ok(ShareRecord {
                        id: parse_uuid(r.get::<&str, _>("share_id"))?,
                        entity_id: parse_uuid(r.get::<&str, _>("entity_id"))?,
                        name: r.get("name"),
                        share_type: r.get("share_type"),
                        slug: r.get("slug"),
                        parameters: parse_json_str(r.get("parameters")),
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at \
                     FROM share WHERE slug = $1",
                )
                .bind(slug)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| ShareRecord {
                    id: r.get("share_id"),
                    entity_id: r.get("entity_id"),
                    name: r.get("name"),
                    share_type: r.get("share_type"),
                    slug: r.get("slug"),
                    parameters: r.get("parameters"),
                    created_at: r.get("created_at"),
                    updated_at: r.get("updated_at"),
                }))
            }
        }
    }

    pub async fn create_share(
        &self,
        id: Uuid,
        entity_id: Uuid,
        share_type: i32,
        name: &str,
        slug: &str,
        parameters: &Value,
    ) -> Result<ShareRecord, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO share (share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(entity_id.to_string())
                .bind(name)
                .bind(share_type)
                .bind(slug)
                .bind(parameters.to_string())
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO share (share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
                )
                .bind(id)
                .bind(entity_id)
                .bind(name)
                .bind(share_type)
                .bind(slug)
                .bind(parameters)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(ShareRecord {
            id,
            entity_id,
            name: name.to_string(),
            share_type,
            slug: slug.to_string(),
            parameters: parameters.clone(),
            created_at: now,
            updated_at: Some(now),
        })
    }

    pub async fn update_share(
        &self,
        share_id: Uuid,
        name: &str,
        slug: &str,
        parameters: &Value,
    ) -> Result<Option<ShareRecord>, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "UPDATE share SET name = ?, slug = ?, parameters = ?, updated_at = ? WHERE share_id = ?",
                )
                .bind(name)
                .bind(slug)
                .bind(parameters.to_string())
                .bind(now.timestamp_millis())
                .bind(share_id.to_string())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "UPDATE share SET name = $1, slug = $2, parameters = $3, updated_at = $4 WHERE share_id = $5",
                )
                .bind(name)
                .bind(slug)
                .bind(parameters)
                .bind(now)
                .bind(share_id)
                .execute(pool)
                .await?;
            }
        }
        self.find_share_by_id(share_id).await
    }

    pub async fn delete_share(&self, share_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("DELETE FROM share WHERE share_id = ?")
                    .bind(share_id.to_string())
                    .execute(write_pool)
                    .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query("DELETE FROM share WHERE share_id = $1")
                    .bind(share_id)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn delete_shares_by_entity(&self, entity_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("DELETE FROM share WHERE entity_id = ?")
                    .bind(entity_id.to_string())
                    .execute(write_pool)
                    .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query("DELETE FROM share WHERE entity_id = $1")
                    .bind(entity_id)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn list_shares_by_entity(
        &self,
        entity_id: Uuid,
        q: &ListQuery,
    ) -> Result<PageResult<Value>, DbError> {
        let search_like = q.search.as_deref().map(sql_like_escape);
        match self {
            Self::Sqlite { read_pool, .. } => {
                let sw = if search_like.is_some() {
                    "AND (LOWER(name) LIKE LOWER(?) OR LOWER(slug) LIKE LOWER(?))"
                } else {
                    ""
                };
                let csql = format!("SELECT COUNT(*) FROM share WHERE entity_id = ? {sw}");
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(entity_id.to_string());
                if let Some(ref like) = search_like {
                    cq = cq.bind(like).bind(like);
                }
                let count = cq.fetch_one(read_pool).await?;
                let sql = format!(
                    "SELECT share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at \
                     FROM share WHERE entity_id = ? {sw} ORDER BY created_at DESC LIMIT ? OFFSET ?"
                );
                let mut dq = sqlx::query(&sql).bind(entity_id.to_string());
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
                    data.push(share_to_json(&ShareRecord {
                        id: parse_uuid(r.get::<&str, _>("share_id"))?,
                        entity_id: parse_uuid(r.get::<&str, _>("entity_id"))?,
                        name: r.get("name"),
                        share_type: r.get("share_type"),
                        slug: r.get("slug"),
                        parameters: parse_json_str(r.get("parameters")),
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                    }));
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
                let sw = if search_like.is_some() {
                    "AND (name ILIKE $2 OR slug ILIKE $2)"
                } else {
                    ""
                };
                let csql = format!("SELECT COUNT(*) FROM share WHERE entity_id = $1 {sw}");
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(entity_id);
                if let Some(ref like) = search_like {
                    cq = cq.bind(like);
                }
                let count = cq.fetch_one(pool).await?;
                let lim_idx = if search_like.is_some() { 3 } else { 2 };
                let sql = format!(
                    "SELECT share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at \
                     FROM share WHERE entity_id = $1 {sw} ORDER BY created_at DESC LIMIT ${lim_idx} OFFSET ${}",
                    lim_idx + 1
                );
                let mut dq = sqlx::query(&sql).bind(entity_id);
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq.bind(q.limit()).bind(q.offset()).fetch_all(pool).await?;
                let data = rows
                    .into_iter()
                    .map(|r| {
                        share_to_json(&ShareRecord {
                            id: r.get("share_id"),
                            entity_id: r.get("entity_id"),
                            name: r.get("name"),
                            share_type: r.get("share_type"),
                            slug: r.get("slug"),
                            parameters: r.get("parameters"),
                            created_at: r.get("created_at"),
                            updated_at: r.get("updated_at"),
                        })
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

    // ---- Annotations ----

    pub async fn get_annotation(
        &self,
        website_id: Uuid,
        annotation_id: Uuid,
    ) -> Result<Option<Value>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at \
                     FROM annotation WHERE website_id = ? AND annotation_id = ?",
                )
                .bind(website_id.to_string())
                .bind(annotation_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    let uid = r.get::<Option<String>, _>("user_id").as_deref().map(parse_uuid).transpose()?;
                    Ok(json!({
                        "id": parse_uuid(r.get::<&str, _>("annotation_id"))?,
                        "websiteId": parse_uuid(r.get::<&str, _>("website_id"))?,
                        "userId": uid,
                        "date": dt_to_iso(ms_to_dt(r.get("date"))),
                        "allDay": r.get::<i64, _>("all_day") != 0,
                        "note": r.get::<String, _>("note"),
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                    }))
                }).transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at \
                     FROM annotation WHERE website_id = $1 AND annotation_id = $2",
                )
                .bind(website_id)
                .bind(annotation_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| {
                    let d: DateTime<Utc> = r.get("date");
                    let c: DateTime<Utc> = r.get("created_at");
                    let u: Option<DateTime<Utc>> = r.get("updated_at");
                    json!({
                        "id": r.get::<Uuid, _>("annotation_id"),
                        "websiteId": r.get::<Uuid, _>("website_id"),
                        "userId": r.get::<Option<Uuid>, _>("user_id"),
                        "date": dt_to_iso(d),
                        "allDay": r.get::<bool, _>("all_day"),
                        "note": r.get::<String, _>("note"),
                        "createdAt": dt_to_iso(c),
                        "updatedAt": u.map(dt_to_iso),
                    })
                }))
            }
        }
    }

    pub async fn create_annotation(
        &self,
        id: Uuid,
        website_id: Uuid,
        user_id: Uuid,
        date: DateTime<Utc>,
        all_day: bool,
        note: &str,
    ) -> Result<Value, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO annotation (annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(website_id.to_string())
                .bind(user_id.to_string())
                .bind(date.timestamp_millis())
                .bind(i64::from(all_day))
                .bind(note)
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO annotation (annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
                )
                .bind(id)
                .bind(website_id)
                .bind(user_id)
                .bind(date)
                .bind(all_day)
                .bind(note)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(json!({
            "id": id,
            "websiteId": website_id,
            "userId": user_id,
            "date": dt_to_iso(date),
            "allDay": all_day,
            "note": note,
            "createdAt": dt_to_iso(now),
            "updatedAt": dt_to_iso(now),
        }))
    }

    pub async fn update_annotation(
        &self,
        website_id: Uuid,
        annotation_id: Uuid,
        date: DateTime<Utc>,
        all_day: bool,
        note: &str,
    ) -> Result<Option<Value>, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "UPDATE annotation SET date = ?, all_day = ?, note = ?, updated_at = ? \
                     WHERE annotation_id = ? AND website_id = ?",
                )
                .bind(date.timestamp_millis())
                .bind(i64::from(all_day))
                .bind(note)
                .bind(now.timestamp_millis())
                .bind(annotation_id.to_string())
                .bind(website_id.to_string())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "UPDATE annotation SET date = $1, all_day = $2, note = $3, updated_at = $4 \
                     WHERE annotation_id = $5 AND website_id = $6",
                )
                .bind(date)
                .bind(all_day)
                .bind(note)
                .bind(now)
                .bind(annotation_id)
                .bind(website_id)
                .execute(pool)
                .await?;
            }
        }
        self.get_annotation(website_id, annotation_id).await
    }

    pub async fn delete_annotation(&self, annotation_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("DELETE FROM annotation WHERE annotation_id = ?")
                    .bind(annotation_id.to_string())
                    .execute(write_pool)
                    .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query("DELETE FROM annotation WHERE annotation_id = $1")
                    .bind(annotation_id)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn list_annotations(
        &self,
        website_id: Uuid,
        start_date: Option<DateTime<Utc>>,
        end_date: Option<DateTime<Utc>>,
        q: &ListQuery,
    ) -> Result<PageResult<Value>, DbError> {
        let search_like = q.search.as_deref().map(sql_like_escape);
        match self {
            Self::Sqlite { read_pool, .. } => {
                let mut conds = vec!["website_id = ?".to_string()];
                if start_date.is_some() && end_date.is_some() {
                    conds.push("date >= ? AND date <= ?".to_string());
                }
                if search_like.is_some() {
                    conds.push("LOWER(note) LIKE LOWER(?)".to_string());
                }
                let where_sql = conds.join(" AND ");
                let csql = format!("SELECT COUNT(*) FROM annotation WHERE {where_sql}");
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(website_id.to_string());
                if let (Some(s), Some(e)) = (start_date, end_date) {
                    cq = cq.bind(s.timestamp_millis()).bind(e.timestamp_millis());
                }
                if let Some(ref like) = search_like {
                    cq = cq.bind(like);
                }
                let count = cq.fetch_one(read_pool).await?;

                let sql = format!(
                    "SELECT annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at \
                     FROM annotation WHERE {where_sql} ORDER BY date DESC, created_at DESC LIMIT ? OFFSET ?"
                );
                let mut dq = sqlx::query(&sql).bind(website_id.to_string());
                if let (Some(s), Some(e)) = (start_date, end_date) {
                    dq = dq.bind(s.timestamp_millis()).bind(e.timestamp_millis());
                }
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(read_pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    let uid = r
                        .get::<Option<String>, _>("user_id")
                        .as_deref()
                        .map(parse_uuid)
                        .transpose()?;
                    data.push(json!({
                        "id": parse_uuid(r.get::<&str, _>("annotation_id"))?,
                        "websiteId": parse_uuid(r.get::<&str, _>("website_id"))?,
                        "userId": uid,
                        "date": dt_to_iso(ms_to_dt(r.get("date"))),
                        "allDay": r.get::<i64, _>("all_day") != 0,
                        "note": r.get::<String, _>("note"),
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                    }));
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
                let mut idx = 2usize;
                let mut conds = vec!["website_id = $1".to_string()];
                if start_date.is_some() && end_date.is_some() {
                    conds.push(format!("date >= ${idx} AND date <= ${}", idx + 1));
                    idx += 2;
                }
                if search_like.is_some() {
                    conds.push(format!("note ILIKE ${idx}"));
                    idx += 1;
                }
                let where_sql = conds.join(" AND ");
                let csql = format!("SELECT COUNT(*) FROM annotation WHERE {where_sql}");
                let mut cq = sqlx::query_scalar::<_, i64>(&csql).bind(website_id);
                if let (Some(s), Some(e)) = (start_date, end_date) {
                    cq = cq.bind(s).bind(e);
                }
                if let Some(ref like) = search_like {
                    cq = cq.bind(like);
                }
                let count = cq.fetch_one(pool).await?;

                let sql = format!(
                    "SELECT annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at \
                     FROM annotation WHERE {where_sql} ORDER BY date DESC, created_at DESC LIMIT ${idx} OFFSET ${}",
                    idx + 1
                );
                let mut dq = sqlx::query(&sql).bind(website_id);
                if let (Some(s), Some(e)) = (start_date, end_date) {
                    dq = dq.bind(s).bind(e);
                }
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq.bind(q.limit()).bind(q.offset()).fetch_all(pool).await?;
                let data = rows
                    .into_iter()
                    .map(|r| {
                        let d: DateTime<Utc> = r.get("date");
                        let c: DateTime<Utc> = r.get("created_at");
                        let u: Option<DateTime<Utc>> = r.get("updated_at");
                        json!({
                            "id": r.get::<Uuid, _>("annotation_id"),
                            "websiteId": r.get::<Uuid, _>("website_id"),
                            "userId": r.get::<Option<Uuid>, _>("user_id"),
                            "date": dt_to_iso(d),
                            "allDay": r.get::<bool, _>("all_day"),
                            "note": r.get::<String, _>("note"),
                            "createdAt": dt_to_iso(c),
                            "updatedAt": u.map(dt_to_iso),
                        })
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

    // ---- Segments (segment & cohort) ----

    pub async fn get_segment(
        &self,
        website_id: Uuid,
        segment_id: Uuid,
    ) -> Result<Option<Value>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT segment_id, website_id, type, name, parameters, created_at, updated_at \
                     FROM segment WHERE website_id = ? AND segment_id = ?",
                )
                .bind(website_id.to_string())
                .bind(segment_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    Ok(json!({
                        "id": parse_uuid(r.get::<&str, _>("segment_id"))?,
                        "websiteId": parse_uuid(r.get::<&str, _>("website_id"))?,
                        "type": r.get::<String, _>("type"),
                        "name": r.get::<String, _>("name"),
                        "parameters": parse_json_str(r.get("parameters")),
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                    }))
                }).transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT segment_id, website_id, type, name, parameters, created_at, updated_at \
                     FROM segment WHERE website_id = $1 AND segment_id = $2",
                )
                .bind(website_id)
                .bind(segment_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| {
                    let c: DateTime<Utc> = r.get("created_at");
                    let u: Option<DateTime<Utc>> = r.get("updated_at");
                    json!({
                        "id": r.get::<Uuid, _>("segment_id"),
                        "websiteId": r.get::<Uuid, _>("website_id"),
                        "type": r.get::<String, _>("type"),
                        "name": r.get::<String, _>("name"),
                        "parameters": r.get::<Value, _>("parameters"),
                        "createdAt": dt_to_iso(c),
                        "updatedAt": u.map(dt_to_iso),
                    })
                }))
            }
        }
    }

    pub async fn list_segments(
        &self,
        website_id: Uuid,
        seg_type: &str,
        search: Option<&str>,
    ) -> Result<PageResult<Value>, DbError> {
        let search_like = search.filter(|s| !s.is_empty()).map(sql_like_escape);
        match self {
            Self::Sqlite { read_pool, .. } => {
                let sw = if search_like.is_some() {
                    "AND LOWER(name) LIKE LOWER(?)"
                } else {
                    ""
                };
                let sql = format!(
                    "SELECT segment_id, website_id, type, name, parameters, created_at, updated_at \
                     FROM segment WHERE website_id = ? AND type = ? {sw} ORDER BY name ASC"
                );
                let mut dq = sqlx::query(&sql)
                    .bind(website_id.to_string())
                    .bind(seg_type);
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq.fetch_all(read_pool).await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    data.push(json!({
                        "id": parse_uuid(r.get::<&str, _>("segment_id"))?,
                        "websiteId": parse_uuid(r.get::<&str, _>("website_id"))?,
                        "type": r.get::<String, _>("type"),
                        "name": r.get::<String, _>("name"),
                        "parameters": parse_json_str(r.get("parameters")),
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                    }));
                }
                let count = data.len() as i64;
                Ok(PageResult {
                    data,
                    count,
                    page: 1,
                    page_size: 20,
                    order_by: None,
                    search: search.map(ToString::to_string),
                })
            }
            Self::Postgres { pool } => {
                let sw = if search_like.is_some() {
                    "AND name ILIKE $3"
                } else {
                    ""
                };
                let sql = format!(
                    "SELECT segment_id, website_id, type, name, parameters, created_at, updated_at \
                     FROM segment WHERE website_id = $1 AND type = $2 {sw} ORDER BY name ASC"
                );
                let mut dq = sqlx::query(&sql).bind(website_id).bind(seg_type);
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq.fetch_all(pool).await?;
                let data: Vec<Value> = rows
                    .into_iter()
                    .map(|r| {
                        let c: DateTime<Utc> = r.get("created_at");
                        let u: Option<DateTime<Utc>> = r.get("updated_at");
                        json!({
                            "id": r.get::<Uuid, _>("segment_id"),
                            "websiteId": r.get::<Uuid, _>("website_id"),
                            "type": r.get::<String, _>("type"),
                            "name": r.get::<String, _>("name"),
                            "parameters": r.get::<Value, _>("parameters"),
                            "createdAt": dt_to_iso(c),
                            "updatedAt": u.map(dt_to_iso),
                        })
                    })
                    .collect();
                let count = data.len() as i64;
                Ok(PageResult {
                    data,
                    count,
                    page: 1,
                    page_size: 20,
                    order_by: None,
                    search: search.map(ToString::to_string),
                })
            }
        }
    }

    pub async fn create_segment(
        &self,
        id: Uuid,
        website_id: Uuid,
        seg_type: &str,
        name: &str,
        parameters: &Value,
    ) -> Result<Value, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO segment (segment_id, website_id, type, name, parameters, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(website_id.to_string())
                .bind(seg_type)
                .bind(name)
                .bind(parameters.to_string())
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO segment (segment_id, website_id, type, name, parameters, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $6)",
                )
                .bind(id)
                .bind(website_id)
                .bind(seg_type)
                .bind(name)
                .bind(parameters)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(json!({
            "id": id,
            "websiteId": website_id,
            "type": seg_type,
            "name": name,
            "parameters": parameters,
            "createdAt": dt_to_iso(now),
            "updatedAt": dt_to_iso(now),
        }))
    }

    pub async fn update_segment(
        &self,
        website_id: Uuid,
        segment_id: Uuid,
        seg_type: &str,
        name: &str,
        parameters: &Value,
    ) -> Result<Option<Value>, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "UPDATE segment SET type = ?, name = ?, parameters = ?, updated_at = ? \
                     WHERE segment_id = ? AND website_id = ?",
                )
                .bind(seg_type)
                .bind(name)
                .bind(parameters.to_string())
                .bind(now.timestamp_millis())
                .bind(segment_id.to_string())
                .bind(website_id.to_string())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "UPDATE segment SET type = $1, name = $2, parameters = $3, updated_at = $4 \
                     WHERE segment_id = $5 AND website_id = $6",
                )
                .bind(seg_type)
                .bind(name)
                .bind(parameters)
                .bind(now)
                .bind(segment_id)
                .bind(website_id)
                .execute(pool)
                .await?;
            }
        }
        self.get_segment(website_id, segment_id).await
    }

    pub async fn delete_segment(&self, segment_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("DELETE FROM segment WHERE segment_id = ?")
                    .bind(segment_id.to_string())
                    .execute(write_pool)
                    .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query("DELETE FROM segment WHERE segment_id = $1")
                    .bind(segment_id)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }

    // ---- Reports (Funnels, Goals, Legacy Saved Reports) ----

    pub async fn get_report(&self, report_id: Uuid) -> Result<Option<Value>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at \
                     FROM report WHERE report_id = ?",
                )
                .bind(report_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    Ok(json!({
                        "id": parse_uuid(r.get::<&str, _>("report_id"))?,
                        "userId": parse_uuid(r.get::<&str, _>("user_id"))?,
                        "websiteId": parse_uuid(r.get::<&str, _>("website_id"))?,
                        "type": r.get::<String, _>("type"),
                        "name": r.get::<String, _>("name"),
                        "description": r.get::<String, _>("description"),
                        "parameters": parse_json_str(r.get("parameters")),
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                    }))
                }).transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at \
                     FROM report WHERE report_id = $1",
                )
                .bind(report_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| {
                    let c: DateTime<Utc> = r.get("created_at");
                    let u: Option<DateTime<Utc>> = r.get("updated_at");
                    json!({
                        "id": r.get::<Uuid, _>("report_id"),
                        "userId": r.get::<Uuid, _>("user_id"),
                        "websiteId": r.get::<Uuid, _>("website_id"),
                        "type": r.get::<String, _>("type"),
                        "name": r.get::<String, _>("name"),
                        "description": r.get::<String, _>("description"),
                        "parameters": r.get::<Value, _>("parameters"),
                        "createdAt": dt_to_iso(c),
                        "updatedAt": u.map(dt_to_iso),
                    })
                }))
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the existing typed call interface"
    )]
    pub async fn create_report(
        &self,
        id: Uuid,
        user_id: Uuid,
        website_id: Uuid,
        report_type: &str,
        name: &str,
        description: &str,
        parameters: &Value,
    ) -> Result<Value, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO report (report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(user_id.to_string())
                .bind(website_id.to_string())
                .bind(report_type)
                .bind(name)
                .bind(description)
                .bind(parameters.to_string())
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO report (report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)",
                )
                .bind(id)
                .bind(user_id)
                .bind(website_id)
                .bind(report_type)
                .bind(name)
                .bind(description)
                .bind(parameters)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(json!({
            "id": id,
            "userId": user_id,
            "websiteId": website_id,
            "type": report_type,
            "name": name,
            "description": description,
            "parameters": parameters,
            "createdAt": dt_to_iso(now),
            "updatedAt": dt_to_iso(now),
        }))
    }

    pub async fn update_report(
        &self,
        report_id: Uuid,
        name: Option<&str>,
        description: Option<&str>,
        parameters: Option<&Value>,
    ) -> Result<Option<Value>, DbError> {
        let Some(curr) = self.get_report(report_id).await? else {
            return Ok(None);
        };
        let next_name = name.unwrap_or_else(|| curr["name"].as_str().unwrap_or(""));
        let next_desc = description.unwrap_or_else(|| curr["description"].as_str().unwrap_or(""));
        let next_params = parameters.unwrap_or(&curr["parameters"]);
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "UPDATE report SET name = ?, description = ?, parameters = ?, updated_at = ? WHERE report_id = ?",
                )
                .bind(next_name)
                .bind(next_desc)
                .bind(next_params.to_string())
                .bind(now.timestamp_millis())
                .bind(report_id.to_string())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "UPDATE report SET name = $1, description = $2, parameters = $3, updated_at = $4 WHERE report_id = $5",
                )
                .bind(next_name)
                .bind(next_desc)
                .bind(next_params)
                .bind(now)
                .bind(report_id)
                .execute(pool)
                .await?;
            }
        }
        self.get_report(report_id).await
    }

    pub async fn delete_report(&self, report_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("DELETE FROM report WHERE report_id = ?")
                    .bind(report_id.to_string())
                    .execute(write_pool)
                    .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query("DELETE FROM report WHERE report_id = $1")
                    .bind(report_id)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn list_reports(
        &self,
        website_id: Option<Uuid>,
        report_type: Option<&str>,
        q: &ListQuery,
    ) -> Result<PageResult<Value>, DbError> {
        let search_like = q.search.as_deref().map(sql_like_escape);
        match self {
            Self::Sqlite { read_pool, .. } => {
                let mut conds = Vec::new();
                if website_id.is_some() {
                    conds.push("website_id = ?");
                }
                if report_type.is_some() {
                    conds.push("type = ?");
                }
                if search_like.is_some() {
                    conds.push("(LOWER(name) LIKE LOWER(?) OR LOWER(description) LIKE LOWER(?))");
                }
                let where_sql = if conds.is_empty() {
                    "1=1".to_string()
                } else {
                    conds.join(" AND ")
                };
                let csql = format!("SELECT COUNT(*) FROM report WHERE {where_sql}");
                let mut cq = sqlx::query_scalar::<_, i64>(&csql);
                if let Some(wid) = website_id {
                    cq = cq.bind(wid.to_string());
                }
                if let Some(rt) = report_type {
                    cq = cq.bind(rt);
                }
                if let Some(ref like) = search_like {
                    cq = cq.bind(like).bind(like);
                }
                let count = cq.fetch_one(read_pool).await?;

                let sql = format!(
                    "SELECT report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at \
                     FROM report WHERE {where_sql} ORDER BY created_at DESC LIMIT ? OFFSET ?"
                );
                let mut dq = sqlx::query(&sql);
                if let Some(wid) = website_id {
                    dq = dq.bind(wid.to_string());
                }
                if let Some(rt) = report_type {
                    dq = dq.bind(rt);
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
                    data.push(json!({
                        "id": parse_uuid(r.get::<&str, _>("report_id"))?,
                        "userId": parse_uuid(r.get::<&str, _>("user_id"))?,
                        "websiteId": parse_uuid(r.get::<&str, _>("website_id"))?,
                        "type": r.get::<String, _>("type"),
                        "name": r.get::<String, _>("name"),
                        "description": r.get::<String, _>("description"),
                        "parameters": parse_json_str(r.get("parameters")),
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                    }));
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
                let mut conds = Vec::new();
                if website_id.is_some() {
                    conds.push(format!("website_id = ${idx}"));
                    idx += 1;
                }
                if report_type.is_some() {
                    conds.push(format!("type = ${idx}"));
                    idx += 1;
                }
                if search_like.is_some() {
                    conds.push(format!("(name ILIKE ${idx} OR description ILIKE ${idx})"));
                    idx += 1;
                }
                let where_sql = if conds.is_empty() {
                    "TRUE".to_string()
                } else {
                    conds.join(" AND ")
                };
                let csql = format!("SELECT COUNT(*) FROM report WHERE {where_sql}");
                let mut cq = sqlx::query_scalar::<_, i64>(&csql);
                if let Some(wid) = website_id {
                    cq = cq.bind(wid);
                }
                if let Some(rt) = report_type {
                    cq = cq.bind(rt);
                }
                if let Some(ref like) = search_like {
                    cq = cq.bind(like);
                }
                let count = cq.fetch_one(pool).await?;

                let sql = format!(
                    "SELECT report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at \
                     FROM report WHERE {where_sql} ORDER BY created_at DESC LIMIT ${idx} OFFSET ${}",
                    idx + 1
                );
                let mut dq = sqlx::query(&sql);
                if let Some(wid) = website_id {
                    dq = dq.bind(wid);
                }
                if let Some(rt) = report_type {
                    dq = dq.bind(rt);
                }
                if let Some(ref like) = search_like {
                    dq = dq.bind(like);
                }
                let rows = dq.bind(q.limit()).bind(q.offset()).fetch_all(pool).await?;
                let data = rows
                    .into_iter()
                    .map(|r| {
                        let c: DateTime<Utc> = r.get("created_at");
                        let u: Option<DateTime<Utc>> = r.get("updated_at");
                        json!({
                            "id": r.get::<Uuid, _>("report_id"),
                            "userId": r.get::<Uuid, _>("user_id"),
                            "websiteId": r.get::<Uuid, _>("website_id"),
                            "type": r.get::<String, _>("type"),
                            "name": r.get::<String, _>("name"),
                            "description": r.get::<String, _>("description"),
                            "parameters": r.get::<Value, _>("parameters"),
                            "createdAt": dt_to_iso(c),
                            "updatedAt": u.map(dt_to_iso),
                        })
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
