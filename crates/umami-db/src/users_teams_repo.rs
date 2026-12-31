use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use umami_core::constants::roles;
use uuid::Uuid;

use crate::crud_util::{ListQuery, PageResult, dt_to_iso, ms_to_dt, parse_uuid, sql_like_escape};
use crate::pool::{DbError, DbPools};

fn user_json_from_sqlite(
    r: &sqlx::sqlite::SqliteRow,
    count: Option<i64>,
) -> Result<Value, DbError> {
    let id = parse_uuid(r.get::<&str, _>("user_id"))?;
    let role: String = r.get("role");
    let created_at = ms_to_dt(r.get("created_at"));
    let updated_at = r.get::<Option<i64>, _>("updated_at").map(ms_to_dt);
    let deleted_at = r.get::<Option<i64>, _>("deleted_at").map(ms_to_dt);
    let mut obj = json!({
        "id": id,
        "username": r.get::<String, _>("username"),
        "role": role,
        "logoUrl": r.get::<Option<String>, _>("logo_url"),
        "displayName": r.get::<Option<String>, _>("display_name"),
        "twoFactorRequired": r.get::<i64, _>("two_factor_required") != 0,
        "createdAt": dt_to_iso(created_at),
        "updatedAt": updated_at.map(dt_to_iso),
        "deletedAt": deleted_at.map(dt_to_iso),
    });
    if let Some(c) = count {
        obj["_count"] = json!({ "websites": c });
    }
    Ok(obj)
}

fn user_json_from_pg(r: &sqlx::postgres::PgRow, count: Option<i64>) -> Value {
    let created_at: DateTime<Utc> = r.get("created_at");
    let updated_at: Option<DateTime<Utc>> = r.get("updated_at");
    let deleted_at: Option<DateTime<Utc>> = r.get("deleted_at");
    let mut obj = json!({
        "id": r.get::<Uuid, _>("user_id"),
        "username": r.get::<String, _>("username"),
        "role": r.get::<String, _>("role"),
        "logoUrl": r.get::<Option<String>, _>("logo_url"),
        "displayName": r.get::<Option<String>, _>("display_name"),
        "twoFactorRequired": r.get::<bool, _>("two_factor_required"),
        "createdAt": dt_to_iso(created_at),
        "updatedAt": updated_at.map(dt_to_iso),
        "deletedAt": deleted_at.map(dt_to_iso),
    });
    if let Some(c) = count {
        obj["_count"] = json!({ "websites": c });
    }
    obj
}

fn user_order_col(order_by: Option<&str>) -> &'static str {
    match order_by {
        Some("username") => "username",
        Some("role") => "role",
        Some("updatedAt") => "updated_at",
        _ => "created_at",
    }
}

fn team_order_col(order_by: Option<&str>) -> &'static str {
    match order_by {
        Some("name") => "name",
        Some("updatedAt") => "updated_at",
        _ => "created_at",
    }
}

impl DbPools {
    pub async fn user_exists_any_by_username_ci(&self, username: &str) -> Result<bool, DbError> {
        let count: i64 = match self {
            Self::Sqlite { read_pool, .. } => {
                sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE LOWER(username) = LOWER(?)")
                    .bind(username)
                    .fetch_one(read_pool)
                    .await?
            }
            Self::Postgres { pool } => {
                sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE LOWER(username) = LOWER($1)")
                    .bind(username)
                    .fetch_one(pool)
                    .await?
            }
        };
        Ok(count > 0)
    }

    pub async fn user_exists_any_by_id(&self, user_id: Uuid) -> Result<bool, DbError> {
        let count: i64 = match self {
            Self::Sqlite { read_pool, .. } => {
                sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE user_id = ?")
                    .bind(user_id.to_string())
                    .fetch_one(read_pool)
                    .await?
            }
            Self::Postgres { pool } => {
                sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE user_id = $1")
                    .bind(user_id)
                    .fetch_one(pool)
                    .await?
            }
        };
        Ok(count > 0)
    }

    pub async fn create_user(
        &self,
        id: Uuid,
        username: &str,
        password_hash: &str,
        role: &str,
    ) -> Result<Value, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO users (user_id, username, password, role, two_factor_required, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, 0, ?, ?)",
                )
                .bind(id.to_string())
                .bind(username)
                .bind(password_hash)
                .bind(role)
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO users (user_id, username, password, role, two_factor_required, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, FALSE, $5, $5)",
                )
                .bind(id)
                .bind(username)
                .bind(password_hash)
                .bind(role)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(json!({
            "id": id,
            "username": username,
            "role": role,
            "createdAt": dt_to_iso(now),
        }))
    }

    pub async fn get_user_public_json(&self, user_id: Uuid) -> Result<Value, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT user_id, username, role, logo_url, display_name, two_factor_required, created_at, updated_at, deleted_at \
                     FROM users WHERE user_id = ? AND deleted_at IS NULL",
                )
                .bind(user_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                match row {
                    Some(r) => user_json_from_sqlite(&r, None),
                    None => Ok(Value::Null),
                }
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT user_id, username, role, logo_url, display_name, two_factor_required, created_at, updated_at, deleted_at \
                     FROM users WHERE user_id = $1 AND deleted_at IS NULL",
                )
                .bind(user_id)
                .fetch_optional(pool)
                .await?;
                Ok(row
                    .map(|r| user_json_from_pg(&r, None))
                    .unwrap_or(Value::Null))
            }
        }
    }

    pub async fn update_user(
        &self,
        user_id: Uuid,
        username: Option<&str>,
        password_hash: Option<&str>,
        role: Option<&str>,
        expected_password: Option<&str>,
    ) -> Result<Option<Value>, DbError> {
        let now = Utc::now();
        // Emit only supplied columns, including for databases with UPDATE OF triggers.
        // QueryBuilder chooses placeholders for the pool and binds all request values.
        macro_rules! apply_patch {
            ($pool:expr, $id:expr, $time:expr) => {{
                let mut query = sqlx::QueryBuilder::new("UPDATE users SET updated_at=");
                query.push_bind($time);
                for (column, value) in [
                    ("username", username),
                    ("password", password_hash),
                    ("role", role),
                ] {
                    if let Some(value) = value {
                        query.push(", ").push(column).push("=").push_bind(value);
                    }
                }
                query
                    .push(" WHERE deleted_at IS NULL AND user_id=")
                    .push_bind($id);
                if let Some(hash) = expected_password {
                    query.push(" AND password=").push_bind(hash);
                }
                query.build().execute($pool).await?.rows_affected()
            }};
        }
        let changed = match self {
            Self::Sqlite { write_pool, .. } => {
                apply_patch!(write_pool, user_id.to_string(), now.timestamp_millis())
            }
            Self::Postgres { pool } => apply_patch!(pool, user_id, now),
        };
        if changed == 0 {
            return Ok(None);
        }
        Ok(Some(self.get_user_public_json(user_id).await?))
    }

    pub async fn delete_user(&self, user_id: Uuid, cloud_mode: bool) -> Result<(), DbError> {
        // Keep team memberships until every ownership subquery has run.
        let statements = account_cleanup_sql(cloud_mode);
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin_with("BEGIN IMMEDIATE").await?;
                let uid = user_id.to_string();
                for sql in statements {
                    sqlx::query(&sql).bind(&uid).execute(&mut *tx).await?;
                }
                if cloud_mode {
                    for table in ["website", "link", "pixel"] {
                        sqlx::query(&format!(
                            "UPDATE {table} SET deleted_at=? WHERE user_id=? AND deleted_at IS NULL"
                        ))
                        .bind(now.timestamp_millis())
                        .bind(&uid)
                        .execute(&mut *tx)
                        .await?;
                    }
                    sqlx::query("UPDATE users SET username=?, deleted_at=? WHERE user_id=? AND deleted_at IS NULL")
                        .bind(Uuid::new_v4().simple().to_string()).bind(now.timestamp_millis()).bind(&uid)
                        .execute(&mut *tx).await?;
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query("SELECT user_id FROM users WHERE user_id=$1 FOR UPDATE")
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?;
                // Serialize cleanup against FOR SHARE checks in the ingestion writer.
                for entity in ["website", "link", "pixel"] {
                    let scope = account_scope(cloud_mode).replace("?1", "$1");
                    sqlx::query(&format!(
                        "SELECT {entity}_id FROM {entity} WHERE {scope} FOR UPDATE"
                    ))
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?;
                }
                for sql in statements {
                    sqlx::query(&sql.replace("?1", "$1"))
                        .bind(user_id)
                        .execute(&mut *tx)
                        .await?;
                }
                if cloud_mode {
                    for table in ["website", "link", "pixel"] {
                        sqlx::query(&format!("UPDATE {table} SET deleted_at=$1 WHERE user_id=$2 AND deleted_at IS NULL"))
                            .bind(now).bind(user_id).execute(&mut *tx).await?;
                    }
                    sqlx::query("UPDATE users SET username=$1, deleted_at=$2 WHERE user_id=$3 AND deleted_at IS NULL")
                        .bind(Uuid::new_v4().simple().to_string()).bind(now).bind(user_id)
                        .execute(&mut *tx).await?;
                }
                tx.commit().await?;
            }
        }
        Ok(())
    }

    pub async fn list_admin_users(&self, q: &ListQuery) -> Result<PageResult<Value>, DbError> {
        let dir = if q.sort_descending { "DESC" } else { "ASC" };
        let col = user_order_col(q.order_by.as_deref());
        let search_like = q.search.as_deref().map(sql_like_escape);

        match self {
            Self::Sqlite { read_pool, .. } => {
                let count: i64 = if let Some(like) = &search_like {
                    sqlx::query_scalar(
                        "SELECT COUNT(*) FROM users WHERE deleted_at IS NULL AND LOWER(username) LIKE LOWER(?)",
                    )
                    .bind(like)
                    .fetch_one(read_pool)
                    .await?
                } else {
                    sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE deleted_at IS NULL")
                        .fetch_one(read_pool)
                        .await?
                };

                let sql = format!(
                    "SELECT u.user_id, u.username, u.role, u.logo_url, u.display_name, u.two_factor_required, \
                     u.created_at, u.updated_at, u.deleted_at, \
                     (SELECT COUNT(*) FROM website w WHERE w.user_id = u.user_id AND w.deleted_at IS NULL) AS ws_count \
                     FROM users u \
                     WHERE u.deleted_at IS NULL {} \
                     ORDER BY u.{col} {dir} LIMIT ? OFFSET ?",
                    if search_like.is_some() {
                        "AND LOWER(u.username) LIKE LOWER(?)"
                    } else {
                        ""
                    }
                );
                let mut query = sqlx::query(&sql);
                if let Some(like) = &search_like {
                    query = query.bind(like);
                }
                let rows = query
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(read_pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    let c: i64 = r.get("ws_count");
                    data.push(user_json_from_sqlite(&r, Some(c))?);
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
                let count: i64 = if let Some(like) = &search_like {
                    sqlx::query_scalar(
                        "SELECT COUNT(*) FROM users WHERE deleted_at IS NULL AND username ILIKE $1",
                    )
                    .bind(like)
                    .fetch_one(pool)
                    .await?
                } else {
                    sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE deleted_at IS NULL")
                        .fetch_one(pool)
                        .await?
                };

                let sql = if search_like.is_some() {
                    format!(
                        "SELECT u.user_id, u.username, u.role, u.logo_url, u.display_name, u.two_factor_required, \
                         u.created_at, u.updated_at, u.deleted_at, \
                         (SELECT COUNT(*) FROM website w WHERE w.user_id = u.user_id AND w.deleted_at IS NULL) AS ws_count \
                         FROM users u \
                         WHERE u.deleted_at IS NULL AND u.username ILIKE $1 \
                         ORDER BY u.{col} {dir} LIMIT $2 OFFSET $3"
                    )
                } else {
                    format!(
                        "SELECT u.user_id, u.username, u.role, u.logo_url, u.display_name, u.two_factor_required, \
                         u.created_at, u.updated_at, u.deleted_at, \
                         (SELECT COUNT(*) FROM website w WHERE w.user_id = u.user_id AND w.deleted_at IS NULL) AS ws_count \
                         FROM users u \
                         WHERE u.deleted_at IS NULL \
                         ORDER BY u.{col} {dir} LIMIT $1 OFFSET $2"
                    )
                };
                let mut query = sqlx::query(&sql);
                if let Some(like) = &search_like {
                    query = query.bind(like);
                }
                let rows = query
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(pool)
                    .await?;
                let data = rows
                    .into_iter()
                    .map(|r| {
                        let c: i64 = r.get("ws_count");
                        user_json_from_pg(&r, Some(c))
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

    // ---- API Keys ----

    pub async fn list_user_api_keys(&self, user_id: Uuid) -> Result<Vec<Value>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let rows = sqlx::query(
                    "SELECT api_key_id, user_id, name, key_prefix, last_used_at, created_at \
                     FROM api_key WHERE user_id = ? ORDER BY created_at DESC",
                )
                .bind(user_id.to_string())
                .fetch_all(read_pool)
                .await?;
                rows.into_iter()
                    .map(|r| {
                        Ok(json!({
                            "id": parse_uuid(r.get::<&str, _>("api_key_id"))?,
                            "userId": parse_uuid(r.get::<&str, _>("user_id"))?,
                            "name": r.get::<String, _>("name"),
                            "keyPrefix": r.get::<String, _>("key_prefix"),
                            "lastUsedAt": r.get::<Option<i64>, _>("last_used_at").map(ms_to_dt).map(dt_to_iso),
                            "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        }))
                    })
                    .collect()
            }
            Self::Postgres { pool } => {
                let rows = sqlx::query(
                    "SELECT api_key_id, user_id, name, key_prefix, last_used_at, created_at \
                     FROM api_key WHERE user_id = $1 ORDER BY created_at DESC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await?;
                Ok(rows
                    .into_iter()
                    .map(|r| {
                        let last_used: Option<DateTime<Utc>> = r.get("last_used_at");
                        let created: DateTime<Utc> = r.get("created_at");
                        json!({
                            "id": r.get::<Uuid, _>("api_key_id"),
                            "userId": r.get::<Uuid, _>("user_id"),
                            "name": r.get::<String, _>("name"),
                            "keyPrefix": r.get::<String, _>("key_prefix"),
                            "lastUsedAt": last_used.map(dt_to_iso),
                            "createdAt": dt_to_iso(created),
                        })
                    })
                    .collect())
            }
        }
    }

    pub async fn create_api_key(
        &self,
        id: Uuid,
        user_id: Uuid,
        name: &str,
        key_hash: &str,
        key_prefix: &str,
    ) -> Result<Value, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "INSERT INTO api_key (api_key_id, user_id, name, key_hash, key_prefix, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(user_id.to_string())
                .bind(name)
                .bind(key_hash)
                .bind(key_prefix)
                .bind(now.timestamp_millis())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO api_key (api_key_id, user_id, name, key_hash, key_prefix, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6)",
                )
                .bind(id)
                .bind(user_id)
                .bind(name)
                .bind(key_hash)
                .bind(key_prefix)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        Ok(json!({
            "id": id,
            "userId": user_id,
            "name": name,
            "keyPrefix": key_prefix,
            "lastUsedAt": null,
            "createdAt": dt_to_iso(now),
        }))
    }

    pub async fn delete_api_key(&self, key_id: Uuid, user_id: Uuid) -> Result<u64, DbError> {
        let affected = match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("DELETE FROM api_key WHERE api_key_id = ? AND user_id = ?")
                    .bind(key_id.to_string())
                    .bind(user_id.to_string())
                    .execute(write_pool)
                    .await?
                    .rows_affected()
            }
            Self::Postgres { pool } => {
                sqlx::query("DELETE FROM api_key WHERE api_key_id = $1 AND user_id = $2")
                    .bind(key_id)
                    .bind(user_id)
                    .execute(pool)
                    .await?
                    .rows_affected()
            }
        };
        Ok(affected)
    }

    // ---- Teams & TeamUser ----

    /// Returns `[team, teamUser]` array matching `createTeam` in `src/queries/prisma/team.ts`!
    pub async fn create_team(
        &self,
        team_id: Uuid,
        name: &str,
        access_code: &str,
        owner_id: Uuid,
    ) -> Result<Value, DbError> {
        let now = Utc::now();
        let tu_id = Uuid::new_v4();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO team (team_id, name, access_code, two_factor_required, created_at, updated_at) \
                     VALUES (?, ?, ?, 0, ?, ?)",
                )
                .bind(team_id.to_string())
                .bind(name)
                .bind(access_code)
                .bind(ms)
                .bind(ms)
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "INSERT INTO team_user (team_user_id, team_id, user_id, role, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?)",
                )
                .bind(tu_id.to_string())
                .bind(team_id.to_string())
                .bind(owner_id.to_string())
                .bind(roles::TEAM_OWNER)
                .bind(ms)
                .bind(ms)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query(
                    "INSERT INTO team (team_id, name, access_code, two_factor_required, created_at, updated_at) \
                     VALUES ($1, $2, $3, FALSE, $4, $4)",
                )
                .bind(team_id)
                .bind(name)
                .bind(access_code)
                .bind(now)
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "INSERT INTO team_user (team_user_id, team_id, user_id, role, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $5)",
                )
                .bind(tu_id)
                .bind(team_id)
                .bind(owner_id)
                .bind(roles::TEAM_OWNER)
                .bind(now)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
        }
        let iso = dt_to_iso(now);
        Ok(json!([
            {
                "id": team_id,
                "name": name,
                "accessCode": access_code,
                "logoUrl": null,
                "twoFactorRequired": false,
                "createdAt": iso,
                "updatedAt": iso,
                "deletedAt": null,
            },
            {
                "id": tu_id,
                "teamId": team_id,
                "userId": owner_id,
                "role": roles::TEAM_OWNER,
                "createdAt": iso,
                "updatedAt": iso,
            }
        ]))
    }

    pub async fn get_team_json(&self, team_id: Uuid) -> Result<Option<Value>, DbError> {
        let (mut team_val, members) = match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT team_id, name, access_code, logo_url, two_factor_required, created_at, updated_at, deleted_at \
                     FROM team WHERE team_id = ? AND deleted_at IS NULL",
                )
                .bind(team_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                let Some(r) = row else { return Ok(None) };
                let val = json!({
                    "id": parse_uuid(r.get::<&str, _>("team_id"))?,
                    "name": r.get::<String, _>("name"),
                    "accessCode": r.get::<Option<String>, _>("access_code"),
                    "logoUrl": r.get::<Option<String>, _>("logo_url"),
                    "twoFactorRequired": r.get::<i64, _>("two_factor_required") != 0,
                    "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                    "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                    "deletedAt": null,
                });
                let mrows = sqlx::query(
                    "SELECT tu.team_user_id, tu.team_id, tu.user_id, tu.role, tu.created_at, tu.updated_at, u.username \
                     FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                     WHERE tu.team_id = ? AND u.deleted_at IS NULL ORDER BY tu.created_at ASC",
                )
                .bind(team_id.to_string())
                .fetch_all(read_pool)
                .await?;
                let mut ms = Vec::with_capacity(mrows.len());
                for mr in mrows {
                    ms.push(json!({
                        "id": parse_uuid(mr.get::<&str, _>("team_user_id"))?,
                        "teamId": parse_uuid(mr.get::<&str, _>("team_id"))?,
                        "userId": parse_uuid(mr.get::<&str, _>("user_id"))?,
                        "role": mr.get::<String, _>("role"),
                        "createdAt": dt_to_iso(ms_to_dt(mr.get("created_at"))),
                        "updatedAt": mr.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                        "user": {
                            "id": parse_uuid(mr.get::<&str, _>("user_id"))?,
                            "username": mr.get::<String, _>("username"),
                        }
                    }));
                }
                (val, ms)
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT team_id, name, access_code, logo_url, two_factor_required, created_at, updated_at, deleted_at \
                     FROM team WHERE team_id = $1 AND deleted_at IS NULL",
                )
                .bind(team_id)
                .fetch_optional(pool)
                .await?;
                let Some(r) = row else { return Ok(None) };
                let created: DateTime<Utc> = r.get("created_at");
                let updated: Option<DateTime<Utc>> = r.get("updated_at");
                let val = json!({
                    "id": r.get::<Uuid, _>("team_id"),
                    "name": r.get::<String, _>("name"),
                    "accessCode": r.get::<Option<String>, _>("access_code"),
                    "logoUrl": r.get::<Option<String>, _>("logo_url"),
                    "twoFactorRequired": r.get::<bool, _>("two_factor_required"),
                    "createdAt": dt_to_iso(created),
                    "updatedAt": updated.map(dt_to_iso),
                    "deletedAt": null,
                });
                let mrows = sqlx::query(
                    "SELECT tu.team_user_id, tu.team_id, tu.user_id, tu.role, tu.created_at, tu.updated_at, u.username \
                     FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                     WHERE tu.team_id = $1 AND u.deleted_at IS NULL ORDER BY tu.created_at ASC",
                )
                .bind(team_id)
                .fetch_all(pool)
                .await?;
                let ms = mrows
                    .into_iter()
                    .map(|mr| {
                        let c: DateTime<Utc> = mr.get("created_at");
                        let u: Option<DateTime<Utc>> = mr.get("updated_at");
                        let uid: Uuid = mr.get("user_id");
                        json!({
                            "id": mr.get::<Uuid, _>("team_user_id"),
                            "teamId": mr.get::<Uuid, _>("team_id"),
                            "userId": uid,
                            "role": mr.get::<String, _>("role"),
                            "createdAt": dt_to_iso(c),
                            "updatedAt": u.map(dt_to_iso),
                            "user": {
                                "id": uid,
                                "username": mr.get::<String, _>("username"),
                            }
                        })
                    })
                    .collect();
                (val, ms)
            }
        };
        team_val["members"] = Value::Array(members);
        Ok(Some(team_val))
    }

    pub async fn find_team_id_by_access_code(&self, code: &str) -> Result<Option<Uuid>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let id: Option<String> = sqlx::query_scalar(
                    "SELECT team_id FROM team WHERE access_code = ? AND deleted_at IS NULL",
                )
                .bind(code)
                .fetch_optional(read_pool)
                .await?;
                id.as_deref().map(parse_uuid).transpose()
            }
            Self::Postgres { pool } => Ok(sqlx::query_scalar(
                "SELECT team_id FROM team WHERE access_code = $1 AND deleted_at IS NULL",
            )
            .bind(code)
            .fetch_optional(pool)
            .await?),
        }
    }

    pub async fn update_team(
        &self,
        team_id: Uuid,
        name: Option<&str>,
        access_code: Option<&str>,
    ) -> Result<Option<Value>, DbError> {
        let Some(existing) = self.get_team_json(team_id).await? else {
            return Ok(None);
        };
        let next_name = name.unwrap_or_else(|| existing["name"].as_str().unwrap_or(""));
        let next_code = access_code.or_else(|| existing["accessCode"].as_str());
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "UPDATE team SET name = ?, access_code = ?, updated_at = ? WHERE team_id = ?",
                )
                .bind(next_name)
                .bind(next_code)
                .bind(now.timestamp_millis())
                .bind(team_id.to_string())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query("UPDATE team SET name = $1, access_code = $2, updated_at = $3 WHERE team_id = $4")
                    .bind(next_name)
                    .bind(next_code)
                    .bind(now)
                    .bind(team_id)
                    .execute(pool)
                    .await?;
            }
        }
        self.get_team_json(team_id).await
    }

    pub async fn delete_team(&self, team_id: Uuid, cloud_mode: bool) -> Result<(), DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let tid = team_id.to_string();
                let owned_ws: Vec<String> =
                    sqlx::query_scalar("SELECT website_id FROM website WHERE team_id = ?")
                        .bind(&tid)
                        .fetch_all(write_pool)
                        .await?;
                for wid in owned_ws {
                    if let Ok(wu) = Uuid::parse_str(&wid) {
                        self.delete_website(wu, cloud_mode).await?;
                    }
                }
                let mut tx = write_pool.begin().await?;
                sqlx::query("DELETE FROM team_user WHERE team_id = ?")
                    .bind(&tid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM board WHERE team_id = ?")
                    .bind(&tid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM link WHERE team_id = ?")
                    .bind(&tid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM pixel WHERE team_id = ?")
                    .bind(&tid)
                    .execute(&mut *tx)
                    .await?;
                if cloud_mode {
                    sqlx::query("UPDATE team SET deleted_at = ? WHERE team_id = ?")
                        .bind(now.timestamp_millis())
                        .bind(&tid)
                        .execute(&mut *tx)
                        .await?;
                } else {
                    sqlx::query("DELETE FROM team WHERE team_id = ?")
                        .bind(&tid)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let owned_ws: Vec<Uuid> =
                    sqlx::query_scalar("SELECT website_id FROM website WHERE team_id = $1")
                        .bind(team_id)
                        .fetch_all(pool)
                        .await?;
                for wid in owned_ws {
                    self.delete_website(wid, cloud_mode).await?;
                }
                let mut tx = pool.begin().await?;
                sqlx::query("DELETE FROM team_user WHERE team_id = $1")
                    .bind(team_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM board WHERE team_id = $1")
                    .bind(team_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM link WHERE team_id = $1")
                    .bind(team_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM pixel WHERE team_id = $1")
                    .bind(team_id)
                    .execute(&mut *tx)
                    .await?;
                if cloud_mode {
                    sqlx::query("UPDATE team SET deleted_at = $1 WHERE team_id = $2")
                        .bind(now)
                        .bind(team_id)
                        .execute(&mut *tx)
                        .await?;
                } else {
                    sqlx::query("DELETE FROM team WHERE team_id = $1")
                        .bind(team_id)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
            }
        }
        Ok(())
    }

    pub async fn get_team_user(
        &self,
        team_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<Value>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT tu.team_user_id, tu.team_id, tu.user_id, tu.role, tu.created_at, tu.updated_at \
                     FROM team_user tu INNER JOIN team t ON t.team_id = tu.team_id \
                     WHERE tu.team_id = ? AND tu.user_id = ? AND t.deleted_at IS NULL",
                )
                .bind(team_id.to_string())
                .bind(user_id.to_string())
                .fetch_optional(read_pool)
                .await?;
                row.map(|r| {
                    Ok(json!({
                        "id": parse_uuid(r.get::<&str, _>("team_user_id"))?,
                        "teamId": parse_uuid(r.get::<&str, _>("team_id"))?,
                        "userId": parse_uuid(r.get::<&str, _>("user_id"))?,
                        "role": r.get::<String, _>("role"),
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                    }))
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT tu.team_user_id, tu.team_id, tu.user_id, tu.role, tu.created_at, tu.updated_at \
                     FROM team_user tu INNER JOIN team t ON t.team_id = tu.team_id \
                     WHERE tu.team_id = $1 AND tu.user_id = $2 AND t.deleted_at IS NULL",
                )
                .bind(team_id)
                .bind(user_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| {
                    let c: DateTime<Utc> = r.get("created_at");
                    let u: Option<DateTime<Utc>> = r.get("updated_at");
                    json!({
                        "id": r.get::<Uuid, _>("team_user_id"),
                        "teamId": r.get::<Uuid, _>("team_id"),
                        "userId": r.get::<Uuid, _>("user_id"),
                        "role": r.get::<String, _>("role"),
                        "createdAt": dt_to_iso(c),
                        "updatedAt": u.map(dt_to_iso),
                    })
                }))
            }
        }
    }

    pub async fn get_team_user_role(
        &self,
        team_id: Uuid,
        user_id: Uuid,
    ) -> Result<Option<String>, DbError> {
        let tu = self.get_team_user(team_id, user_id).await?;
        Ok(tu.and_then(|v| v["role"].as_str().map(ToString::to_string)))
    }

    pub async fn create_team_user(
        &self,
        team_id: Uuid,
        user_id: Uuid,
        role: &str,
    ) -> Result<Value, DbError> {
        let id = Uuid::new_v4();
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                sqlx::query(
                    "INSERT INTO team_user (team_user_id, team_id, user_id, role, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(team_id.to_string())
                .bind(user_id.to_string())
                .bind(role)
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO team_user (team_user_id, team_id, user_id, role, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $5)",
                )
                .bind(id)
                .bind(team_id)
                .bind(user_id)
                .bind(role)
                .bind(now)
                .execute(pool)
                .await?;
            }
        }
        let iso = dt_to_iso(now);
        Ok(json!({
            "id": id,
            "teamId": team_id,
            "userId": user_id,
            "role": role,
            "createdAt": iso,
            "updatedAt": iso,
        }))
    }

    pub async fn update_team_user_role(
        &self,
        team_user_id: Uuid,
        role: &str,
    ) -> Result<Option<Value>, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let row = sqlx::query(
                    "UPDATE team_user SET role = ?, updated_at = ? WHERE team_user_id = ? \
                     RETURNING team_user_id, team_id, user_id, role, created_at, updated_at",
                )
                .bind(role)
                .bind(now.timestamp_millis())
                .bind(team_user_id.to_string())
                .fetch_optional(write_pool)
                .await?;
                row.map(|r| {
                    Ok(json!({
                        "id": parse_uuid(r.get::<&str, _>("team_user_id"))?,
                        "teamId": parse_uuid(r.get::<&str, _>("team_id"))?,
                        "userId": parse_uuid(r.get::<&str, _>("user_id"))?,
                        "role": r.get::<String, _>("role"),
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                    }))
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "UPDATE team_user SET role = $1, updated_at = $2 WHERE team_user_id = $3 \
                     RETURNING team_user_id, team_id, user_id, role, created_at, updated_at",
                )
                .bind(role)
                .bind(now)
                .bind(team_user_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| {
                    let c: DateTime<Utc> = r.get("created_at");
                    let u: Option<DateTime<Utc>> = r.get("updated_at");
                    json!({
                        "id": r.get::<Uuid, _>("team_user_id"),
                        "teamId": r.get::<Uuid, _>("team_id"),
                        "userId": r.get::<Uuid, _>("user_id"),
                        "role": r.get::<String, _>("role"),
                        "createdAt": dt_to_iso(c),
                        "updatedAt": u.map(dt_to_iso),
                    })
                }))
            }
        }
    }

    pub async fn delete_team_user(&self, team_id: Uuid, user_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("DELETE FROM team_user WHERE team_id = ? AND user_id = ?")
                    .bind(team_id.to_string())
                    .bind(user_id.to_string())
                    .execute(write_pool)
                    .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query("DELETE FROM team_user WHERE team_id = $1 AND user_id = $2")
                    .bind(team_id)
                    .bind(user_id)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn list_team_users(
        &self,
        team_id: Uuid,
        q: &ListQuery,
    ) -> Result<PageResult<Value>, DbError> {
        let search_like = q.search.as_deref().map(sql_like_escape);
        match self {
            Self::Sqlite { read_pool, .. } => {
                let count: i64 = if let Some(like) = &search_like {
                    sqlx::query_scalar(
                        "SELECT COUNT(*) FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                         WHERE tu.team_id = ? AND u.deleted_at IS NULL AND LOWER(u.username) LIKE LOWER(?)",
                    )
                    .bind(team_id.to_string())
                    .bind(like)
                    .fetch_one(read_pool)
                    .await?
                } else {
                    sqlx::query_scalar(
                        "SELECT COUNT(*) FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                         WHERE tu.team_id = ? AND u.deleted_at IS NULL",
                    )
                    .bind(team_id.to_string())
                    .fetch_one(read_pool)
                    .await?
                };
                let sql = format!(
                    "SELECT tu.team_user_id, tu.team_id, tu.user_id, tu.role, tu.created_at, tu.updated_at, u.username \
                     FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                     WHERE tu.team_id = ? AND u.deleted_at IS NULL {} \
                     ORDER BY tu.created_at ASC LIMIT ? OFFSET ?",
                    if search_like.is_some() {
                        "AND LOWER(u.username) LIKE LOWER(?)"
                    } else {
                        ""
                    }
                );
                let mut query = sqlx::query(&sql).bind(team_id.to_string());
                if let Some(like) = &search_like {
                    query = query.bind(like);
                }
                let rows = query
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(read_pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    let uid = parse_uuid(r.get::<&str, _>("user_id"))?;
                    data.push(json!({
                        "id": parse_uuid(r.get::<&str, _>("team_user_id"))?,
                        "teamId": parse_uuid(r.get::<&str, _>("team_id"))?,
                        "userId": uid,
                        "role": r.get::<String, _>("role"),
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                        "user": { "id": uid, "username": r.get::<String, _>("username") }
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
                let count: i64 = if let Some(like) = &search_like {
                    sqlx::query_scalar(
                        "SELECT COUNT(*) FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                         WHERE tu.team_id = $1 AND u.deleted_at IS NULL AND u.username ILIKE $2",
                    )
                    .bind(team_id)
                    .bind(like)
                    .fetch_one(pool)
                    .await?
                } else {
                    sqlx::query_scalar(
                        "SELECT COUNT(*) FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                         WHERE tu.team_id = $1 AND u.deleted_at IS NULL",
                    )
                    .bind(team_id)
                    .fetch_one(pool)
                    .await?
                };
                let sql = if search_like.is_some() {
                    "SELECT tu.team_user_id, tu.team_id, tu.user_id, tu.role, tu.created_at, tu.updated_at, u.username \
                     FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                     WHERE tu.team_id = $1 AND u.deleted_at IS NULL AND u.username ILIKE $2 \
                     ORDER BY tu.created_at ASC LIMIT $3 OFFSET $4"
                } else {
                    "SELECT tu.team_user_id, tu.team_id, tu.user_id, tu.role, tu.created_at, tu.updated_at, u.username \
                     FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                     WHERE tu.team_id = $1 AND u.deleted_at IS NULL \
                     ORDER BY tu.created_at ASC LIMIT $2 OFFSET $3"
                };
                let mut query = sqlx::query(sql).bind(team_id);
                if let Some(like) = &search_like {
                    query = query.bind(like);
                }
                let rows = query
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(pool)
                    .await?;
                let data = rows
                    .into_iter()
                    .map(|r| {
                        let uid: Uuid = r.get("user_id");
                        let c: DateTime<Utc> = r.get("created_at");
                        let u: Option<DateTime<Utc>> = r.get("updated_at");
                        json!({
                            "id": r.get::<Uuid, _>("team_user_id"),
                            "teamId": r.get::<Uuid, _>("team_id"),
                            "userId": uid,
                            "role": r.get::<String, _>("role"),
                            "createdAt": dt_to_iso(c),
                            "updatedAt": u.map(dt_to_iso),
                            "user": { "id": uid, "username": r.get::<String, _>("username") }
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

    pub async fn list_user_teams_paged(
        &self,
        user_id: Uuid,
        q: &ListQuery,
    ) -> Result<PageResult<Value>, DbError> {
        let dir = if q.sort_descending { "DESC" } else { "ASC" };
        let col = team_order_col(q.order_by.as_deref());
        match self {
            Self::Sqlite { read_pool, .. } => {
                let uid = user_id.to_string();
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM team_user tu INNER JOIN team t ON t.team_id = tu.team_id \
                     WHERE tu.user_id = ? AND t.deleted_at IS NULL",
                )
                .bind(&uid)
                .fetch_one(read_pool)
                .await?;
                let sql = format!(
                    "SELECT t.team_id, t.name, t.access_code, t.logo_url, t.two_factor_required, t.created_at, t.updated_at, \
                     (SELECT COUNT(*) FROM website w WHERE w.team_id = t.team_id AND w.deleted_at IS NULL) AS ws_count, \
                     (SELECT COUNT(*) FROM team_user tu2 INNER JOIN users u ON u.user_id = tu2.user_id WHERE tu2.team_id = t.team_id AND u.deleted_at IS NULL) AS member_count \
                     FROM team t INNER JOIN team_user tu ON tu.team_id = t.team_id \
                     WHERE tu.user_id = ? AND t.deleted_at IS NULL \
                     ORDER BY t.{col} {dir} LIMIT ? OFFSET ?"
                );
                let rows = sqlx::query(&sql)
                    .bind(&uid)
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(read_pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    let tid = parse_uuid(r.get::<&str, _>("team_id"))?;
                    let members = self.load_team_members_lite(tid).await?;
                    data.push(json!({
                        "id": tid,
                        "name": r.get::<String, _>("name"),
                        "accessCode": r.get::<Option<String>, _>("access_code"),
                        "logoUrl": r.get::<Option<String>, _>("logo_url"),
                        "twoFactorRequired": r.get::<i64, _>("two_factor_required") != 0,
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                        "members": members,
                        "_count": {
                            "websites": r.get::<i64, _>("ws_count"),
                            "members": r.get::<i64, _>("member_count"),
                        }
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
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM team_user tu INNER JOIN team t ON t.team_id = tu.team_id \
                     WHERE tu.user_id = $1 AND t.deleted_at IS NULL",
                )
                .bind(user_id)
                .fetch_one(pool)
                .await?;
                let sql = format!(
                    "SELECT t.team_id, t.name, t.access_code, t.logo_url, t.two_factor_required, t.created_at, t.updated_at, \
                     (SELECT COUNT(*) FROM website w WHERE w.team_id = t.team_id AND w.deleted_at IS NULL) AS ws_count, \
                     (SELECT COUNT(*) FROM team_user tu2 INNER JOIN users u ON u.user_id = tu2.user_id WHERE tu2.team_id = t.team_id AND u.deleted_at IS NULL) AS member_count \
                     FROM team t INNER JOIN team_user tu ON tu.team_id = t.team_id \
                     WHERE tu.user_id = $1 AND t.deleted_at IS NULL \
                     ORDER BY t.{col} {dir} LIMIT $2 OFFSET $3"
                );
                let rows = sqlx::query(&sql)
                    .bind(user_id)
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    let tid: Uuid = r.get("team_id");
                    let c: DateTime<Utc> = r.get("created_at");
                    let u: Option<DateTime<Utc>> = r.get("updated_at");
                    let members = self.load_team_members_lite(tid).await?;
                    data.push(json!({
                        "id": tid,
                        "name": r.get::<String, _>("name"),
                        "accessCode": r.get::<Option<String>, _>("access_code"),
                        "logoUrl": r.get::<Option<String>, _>("logo_url"),
                        "twoFactorRequired": r.get::<bool, _>("two_factor_required"),
                        "createdAt": dt_to_iso(c),
                        "updatedAt": u.map(dt_to_iso),
                        "members": members,
                        "_count": {
                            "websites": r.get::<i64, _>("ws_count"),
                            "members": r.get::<i64, _>("member_count"),
                        }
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
        }
    }

    pub async fn list_admin_teams(&self, q: &ListQuery) -> Result<PageResult<Value>, DbError> {
        let dir = if q.sort_descending { "DESC" } else { "ASC" };
        let col = team_order_col(q.order_by.as_deref());
        let search_like = q.search.as_deref().map(sql_like_escape);

        match self {
            Self::Sqlite { read_pool, .. } => {
                let count: i64 = if let Some(like) = &search_like {
                    sqlx::query_scalar(
                        "SELECT COUNT(*) FROM team WHERE deleted_at IS NULL AND LOWER(name) LIKE LOWER(?)",
                    )
                    .bind(like)
                    .fetch_one(read_pool)
                    .await?
                } else {
                    sqlx::query_scalar("SELECT COUNT(*) FROM team WHERE deleted_at IS NULL")
                        .fetch_one(read_pool)
                        .await?
                };
                let sql = format!(
                    "SELECT t.team_id, t.name, t.access_code, t.logo_url, t.two_factor_required, t.created_at, t.updated_at, \
                     (SELECT COUNT(*) FROM website w WHERE w.team_id = t.team_id AND w.deleted_at IS NULL) AS ws_count, \
                     (SELECT COUNT(*) FROM team_user tu2 INNER JOIN users u ON u.user_id = tu2.user_id WHERE tu2.team_id = t.team_id AND u.deleted_at IS NULL) AS member_count \
                     FROM team t WHERE t.deleted_at IS NULL {} ORDER BY t.{col} {dir} LIMIT ? OFFSET ?",
                    if search_like.is_some() {
                        "AND LOWER(t.name) LIKE LOWER(?)"
                    } else {
                        ""
                    }
                );
                let mut query = sqlx::query(&sql);
                if let Some(like) = &search_like {
                    query = query.bind(like);
                }
                let rows = query
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(read_pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    let tid = parse_uuid(r.get::<&str, _>("team_id"))?;
                    let members = self.load_team_members_lite(tid).await?;
                    data.push(json!({
                        "id": tid,
                        "name": r.get::<String, _>("name"),
                        "accessCode": r.get::<Option<String>, _>("access_code"),
                        "logoUrl": r.get::<Option<String>, _>("logo_url"),
                        "twoFactorRequired": r.get::<i64, _>("two_factor_required") != 0,
                        "createdAt": dt_to_iso(ms_to_dt(r.get("created_at"))),
                        "updatedAt": r.get::<Option<i64>, _>("updated_at").map(ms_to_dt).map(dt_to_iso),
                        "members": members,
                        "_count": {
                            "websites": r.get::<i64, _>("ws_count"),
                            "members": r.get::<i64, _>("member_count"),
                        }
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
                let count: i64 = if let Some(like) = &search_like {
                    sqlx::query_scalar(
                        "SELECT COUNT(*) FROM team WHERE deleted_at IS NULL AND name ILIKE $1",
                    )
                    .bind(like)
                    .fetch_one(pool)
                    .await?
                } else {
                    sqlx::query_scalar("SELECT COUNT(*) FROM team WHERE deleted_at IS NULL")
                        .fetch_one(pool)
                        .await?
                };
                let sql = if search_like.is_some() {
                    format!(
                        "SELECT t.team_id, t.name, t.access_code, t.logo_url, t.two_factor_required, t.created_at, t.updated_at, \
                         (SELECT COUNT(*) FROM website w WHERE w.team_id = t.team_id AND w.deleted_at IS NULL) AS ws_count, \
                         (SELECT COUNT(*) FROM team_user tu2 INNER JOIN users u ON u.user_id = tu2.user_id WHERE tu2.team_id = t.team_id AND u.deleted_at IS NULL) AS member_count \
                         FROM team t WHERE t.deleted_at IS NULL AND t.name ILIKE $1 ORDER BY t.{col} {dir} LIMIT $2 OFFSET $3"
                    )
                } else {
                    format!(
                        "SELECT t.team_id, t.name, t.access_code, t.logo_url, t.two_factor_required, t.created_at, t.updated_at, \
                         (SELECT COUNT(*) FROM website w WHERE w.team_id = t.team_id AND w.deleted_at IS NULL) AS ws_count, \
                         (SELECT COUNT(*) FROM team_user tu2 INNER JOIN users u ON u.user_id = tu2.user_id WHERE tu2.team_id = t.team_id AND u.deleted_at IS NULL) AS member_count \
                         FROM team t WHERE t.deleted_at IS NULL ORDER BY t.{col} {dir} LIMIT $1 OFFSET $2"
                    )
                };
                let mut query = sqlx::query(&sql);
                if let Some(like) = &search_like {
                    query = query.bind(like);
                }
                let rows = query
                    .bind(q.limit())
                    .bind(q.offset())
                    .fetch_all(pool)
                    .await?;
                let mut data = Vec::with_capacity(rows.len());
                for r in rows {
                    let tid: Uuid = r.get("team_id");
                    let c: DateTime<Utc> = r.get("created_at");
                    let u: Option<DateTime<Utc>> = r.get("updated_at");
                    let members = self.load_team_members_lite(tid).await?;
                    data.push(json!({
                        "id": tid,
                        "name": r.get::<String, _>("name"),
                        "accessCode": r.get::<Option<String>, _>("access_code"),
                        "logoUrl": r.get::<Option<String>, _>("logo_url"),
                        "twoFactorRequired": r.get::<bool, _>("two_factor_required"),
                        "createdAt": dt_to_iso(c),
                        "updatedAt": u.map(dt_to_iso),
                        "members": members,
                        "_count": {
                            "websites": r.get::<i64, _>("ws_count"),
                            "members": r.get::<i64, _>("member_count"),
                        }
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
        }
    }

    async fn load_team_members_lite(&self, team_id: Uuid) -> Result<Vec<Value>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let rows = sqlx::query(
                    "SELECT tu.team_user_id, tu.user_id, tu.role, u.username \
                     FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                     WHERE tu.team_id = ? AND u.deleted_at IS NULL",
                )
                .bind(team_id.to_string())
                .fetch_all(read_pool)
                .await?;
                rows.into_iter()
                    .map(|r| {
                        let uid = parse_uuid(r.get::<&str, _>("user_id"))?;
                        Ok(json!({
                            "id": parse_uuid(r.get::<&str, _>("team_user_id"))?,
                            "userId": uid,
                            "role": r.get::<String, _>("role"),
                            "user": { "id": uid, "username": r.get::<String, _>("username") }
                        }))
                    })
                    .collect()
            }
            Self::Postgres { pool } => {
                let rows = sqlx::query(
                    "SELECT tu.team_user_id, tu.user_id, tu.role, u.username \
                     FROM team_user tu INNER JOIN users u ON u.user_id = tu.user_id \
                     WHERE tu.team_id = $1 AND u.deleted_at IS NULL",
                )
                .bind(team_id)
                .fetch_all(pool)
                .await?;
                Ok(rows
                    .into_iter()
                    .map(|r| {
                        let uid: Uuid = r.get("user_id");
                        json!({
                            "id": r.get::<Uuid, _>("team_user_id"),
                            "userId": uid,
                            "role": r.get::<String, _>("role"),
                            "user": { "id": uid, "username": r.get::<String, _>("username") }
                        })
                    })
                    .collect())
            }
        }
    }
}

const OWNED_TEAMS: &str = "SELECT team_id FROM team_user WHERE user_id=?1 AND role='team-owner'";

fn account_scope(cloud: bool) -> String {
    if cloud {
        "user_id=?1".to_owned()
    } else {
        format!("user_id=?1 OR team_id IN ({OWNED_TEAMS})")
    }
}

fn account_cleanup_sql(cloud: bool) -> Vec<String> {
    let owned = account_scope(cloud);
    let mut sql = Vec::new();
    for table in ["website", "link", "pixel", "board"] {
        let ids = format!("SELECT {table}_id FROM {table} WHERE {owned}");
        sql.push(format!("DELETE FROM share WHERE entity_id IN ({ids})"));
        if !cloud && table != "board" {
            for child in [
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
                sql.push(format!("DELETE FROM {child} WHERE website_id IN ({ids})"));
            }
        }
        if !cloud || table == "board" {
            sql.push(format!("DELETE FROM {table} WHERE {owned}"));
        }
    }
    if !cloud {
        sql.push(format!("DELETE FROM team WHERE team_id IN ({OWNED_TEAMS})"));
        sql.push("DELETE FROM report WHERE user_id=?1".into());
        sql.push("DELETE FROM users WHERE user_id=?1".into());
    }
    sql
}
