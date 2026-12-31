use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

use crate::models::{ApiKeyRecord, ShareRecord, UserRecord, UserTeamMembership};
use crate::pool::{DbError, DbPools};

fn parse_uuid(s: &str) -> Result<Uuid, DbError> {
    Uuid::parse_str(s).map_err(|e| DbError::Data(format!("invalid uuid '{s}': {e}")))
}

fn ms_to_dt(ms: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

impl DbPools {
    pub async fn find_user_by_id(&self, user_id: Uuid) -> Result<Option<UserRecord>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT user_id, username, password, role, logo_url, display_name, \
                     two_factor_required, created_at, updated_at, deleted_at \
                     FROM users WHERE user_id = ? AND deleted_at IS NULL",
                )
                .bind(user_id.to_string())
                .fetch_optional(read_pool)
                .await?;

                row.map(|r| {
                    Ok(UserRecord {
                        id: parse_uuid(r.get::<&str, _>("user_id"))?,
                        username: r.get("username"),
                        password_hash: r.get("password"),
                        role: r.get("role"),
                        logo_url: r.get("logo_url"),
                        display_name: r.get("display_name"),
                        two_factor_required: r.get::<i64, _>("two_factor_required") != 0,
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                        deleted_at: r.get::<Option<i64>, _>("deleted_at").map(ms_to_dt),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT user_id, username, password, role, logo_url, display_name, \
                     two_factor_required, created_at, updated_at, deleted_at \
                     FROM users WHERE user_id = $1 AND deleted_at IS NULL",
                )
                .bind(user_id)
                .fetch_optional(pool)
                .await?;

                Ok(row.map(|r| UserRecord {
                    id: r.get("user_id"),
                    username: r.get("username"),
                    password_hash: r.get("password"),
                    role: r.get("role"),
                    logo_url: r.get("logo_url"),
                    display_name: r.get("display_name"),
                    two_factor_required: r.get("two_factor_required"),
                    created_at: r.get("created_at"),
                    updated_at: r.get("updated_at"),
                    deleted_at: r.get("deleted_at"),
                }))
            }
        }
    }

    pub async fn find_user_by_username_ci(
        &self,
        username: &str,
    ) -> Result<Option<UserRecord>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT user_id, username, password, role, logo_url, display_name, \
                     two_factor_required, created_at, updated_at, deleted_at \
                     FROM users WHERE LOWER(username) = LOWER(?) AND deleted_at IS NULL",
                )
                .bind(username)
                .fetch_optional(read_pool)
                .await?;

                row.map(|r| {
                    Ok(UserRecord {
                        id: parse_uuid(r.get::<&str, _>("user_id"))?,
                        username: r.get("username"),
                        password_hash: r.get("password"),
                        role: r.get("role"),
                        logo_url: r.get("logo_url"),
                        display_name: r.get("display_name"),
                        two_factor_required: r.get::<i64, _>("two_factor_required") != 0,
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                        deleted_at: r.get::<Option<i64>, _>("deleted_at").map(ms_to_dt),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT user_id, username, password, role, logo_url, display_name, \
                     two_factor_required, created_at, updated_at, deleted_at \
                     FROM users WHERE LOWER(username) = LOWER($1) AND deleted_at IS NULL",
                )
                .bind(username)
                .fetch_optional(pool)
                .await?;

                Ok(row.map(|r| UserRecord {
                    id: r.get("user_id"),
                    username: r.get("username"),
                    password_hash: r.get("password"),
                    role: r.get("role"),
                    logo_url: r.get("logo_url"),
                    display_name: r.get("display_name"),
                    two_factor_required: r.get("two_factor_required"),
                    created_at: r.get("created_at"),
                    updated_at: r.get("updated_at"),
                    deleted_at: r.get("deleted_at"),
                }))
            }
        }
    }

    pub async fn find_user_teams(&self, user_id: Uuid) -> Result<Vec<UserTeamMembership>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let rows = sqlx::query(
                    "SELECT t.team_id, t.name, t.logo_url \
                     FROM team_user tu \
                     INNER JOIN team t ON t.team_id = tu.team_id \
                     WHERE tu.user_id = ? AND t.deleted_at IS NULL \
                     ORDER BY t.name ASC",
                )
                .bind(user_id.to_string())
                .fetch_all(read_pool)
                .await?;

                rows.into_iter()
                    .map(|r| {
                        Ok(UserTeamMembership {
                            id: parse_uuid(r.get::<&str, _>("team_id"))?,
                            name: r.get("name"),

                            logo_url: r.get("logo_url"),
                        })
                    })
                    .collect()
            }
            Self::Postgres { pool } => {
                let rows = sqlx::query(
                    "SELECT t.team_id, t.name, t.logo_url \
                     FROM team_user tu \
                     INNER JOIN team t ON t.team_id = tu.team_id \
                     WHERE tu.user_id = $1 AND t.deleted_at IS NULL \
                     ORDER BY t.name ASC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await?;

                Ok(rows
                    .into_iter()
                    .map(|r| UserTeamMembership {
                        id: r.get("team_id"),
                        name: r.get("name"),

                        logo_url: r.get("logo_url"),
                    })
                    .collect())
            }
        }
    }

    pub async fn find_api_key_by_hash(
        &self,
        key_hash: &str,
    ) -> Result<Option<ApiKeyRecord>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT api_key_id, user_id, name, key_hash, key_prefix, last_used_at, created_at \
                     FROM api_key WHERE key_hash = ?",
                )
                .bind(key_hash)
                .fetch_optional(read_pool)
                .await?;

                row.map(|r| {
                    Ok(ApiKeyRecord {
                        id: parse_uuid(r.get::<&str, _>("api_key_id"))?,
                        user_id: parse_uuid(r.get::<&str, _>("user_id"))?,
                        name: r.get("name"),
                        key_hash: r.get("key_hash"),
                        key_prefix: r.get("key_prefix"),
                        last_used_at: r.get::<Option<i64>, _>("last_used_at").map(ms_to_dt),
                        created_at: ms_to_dt(r.get("created_at")),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT api_key_id, user_id, name, key_hash, key_prefix, last_used_at, created_at \
                     FROM api_key WHERE key_hash = $1",
                )
                .bind(key_hash)
                .fetch_optional(pool)
                .await?;

                Ok(row.map(|r| ApiKeyRecord {
                    id: r.get("api_key_id"),
                    user_id: r.get("user_id"),
                    name: r.get("name"),
                    key_hash: r.get("key_hash"),
                    key_prefix: r.get("key_prefix"),
                    last_used_at: r.get("last_used_at"),
                    created_at: r.get("created_at"),
                }))
            }
        }
    }

    pub async fn touch_api_key_last_used(
        &self,
        api_key_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("UPDATE api_key SET last_used_at = ? WHERE api_key_id = ?")
                    .bind(now.timestamp_millis())
                    .bind(api_key_id.to_string())
                    .execute(write_pool)
                    .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query("UPDATE api_key SET last_used_at = $1 WHERE api_key_id = $2")
                    .bind(now)
                    .bind(api_key_id)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn is_two_factor_enabled(&self, user_id: Uuid) -> Result<bool, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let enabled: Option<i64> =
                    sqlx::query_scalar("SELECT is_enabled FROM two_factor_auth WHERE user_id = ?")
                        .bind(user_id.to_string())
                        .fetch_optional(read_pool)
                        .await?;
                Ok(enabled.unwrap_or(0) != 0)
            }
            Self::Postgres { pool } => {
                let enabled: Option<bool> =
                    sqlx::query_scalar("SELECT is_enabled FROM two_factor_auth WHERE user_id = $1")
                        .bind(user_id)
                        .fetch_optional(pool)
                        .await?;
                Ok(enabled.unwrap_or(false))
            }
        }
    }

    pub async fn is_two_factor_required_for_user(
        &self,
        user: &UserRecord,
    ) -> Result<bool, DbError> {
        if user.two_factor_required {
            return Ok(true);
        }
        match self {
            Self::Sqlite { read_pool, .. } => {
                let global_val: Option<String> = sqlx::query_scalar(
                    "SELECT value FROM app_setting WHERE key = 'twoFactorRequiredGlobal'",
                )
                .fetch_optional(read_pool)
                .await?;
                if global_val.as_deref() == Some("true") {
                    return Ok(true);
                }
                let team_req: Option<i64> = sqlx::query_scalar(
                    "SELECT 1 FROM team_user tu \
                     INNER JOIN team t ON t.team_id = tu.team_id \
                     WHERE tu.user_id = ? AND t.deleted_at IS NULL AND t.two_factor_required = 1 \
                     LIMIT 1",
                )
                .bind(user.id.to_string())
                .fetch_optional(read_pool)
                .await?;
                Ok(team_req.is_some())
            }
            Self::Postgres { pool } => {
                let global_val: Option<String> = sqlx::query_scalar(
                    "SELECT value FROM app_setting WHERE key = 'twoFactorRequiredGlobal'",
                )
                .fetch_optional(pool)
                .await?;
                if global_val.as_deref() == Some("true") {
                    return Ok(true);
                }
                let team_req: Option<i32> = sqlx::query_scalar(
                    "SELECT 1 FROM team_user tu \
                     INNER JOIN team t ON t.team_id = tu.team_id \
                     WHERE tu.user_id = $1 AND t.deleted_at IS NULL AND t.two_factor_required = TRUE \
                     LIMIT 1",
                )
                .bind(user.id)
                .fetch_optional(pool)
                .await?;
                Ok(team_req.is_some())
            }
        }
    }

    pub async fn find_share_by_id(&self, share_id: Uuid) -> Result<Option<ShareRecord>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row = sqlx::query(
                    "SELECT share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at \
                     FROM share WHERE share_id = ?",
                )
                .bind(share_id.to_string())
                .fetch_optional(read_pool)
                .await?;

                row.map(|r| {
                    let params_str: &str = r.get("parameters");
                    let parameters: Value = serde_json::from_str(params_str)
                        .unwrap_or_else(|_| Value::Object(Default::default()));
                    Ok(ShareRecord {
                        id: parse_uuid(r.get::<&str, _>("share_id"))?,
                        entity_id: parse_uuid(r.get::<&str, _>("entity_id"))?,
                        name: r.get("name"),
                        share_type: r.get("share_type"),
                        slug: r.get("slug"),
                        parameters,
                        created_at: ms_to_dt(r.get("created_at")),
                        updated_at: r.get::<Option<i64>, _>("updated_at").map(ms_to_dt),
                    })
                })
                .transpose()
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at \
                     FROM share WHERE share_id = $1",
                )
                .bind(share_id)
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use umami_core::constants::{SYSTEM_USER_ID, SYSTEM_USER_USERNAME};

    #[tokio::test]
    async fn sqlite_migration_seeds_admin_and_registers_udfs() {
        let db = DbPools::connect_and_migrate("sqlite::memory:")
            .await
            .unwrap();

        // 1. Default admin user exists & case-insensitive lookup works
        let admin = db
            .find_user_by_username_ci("ADMIN")
            .await
            .unwrap()
            .expect("seeded admin user");
        assert_eq!(admin.id, SYSTEM_USER_ID);
        assert_eq!(admin.username, SYSTEM_USER_USERNAME);
        assert_eq!(admin.role, "admin");

        // 2. Native Rust timezone & regex UDFs work inside SQLite SQL queries
        let DbPools::Sqlite { read_pool, .. } = &db else {
            panic!("expected sqlite");
        };
        // 2026-01-01 18:30:00 UTC -> 2026-01-02 02:30:00 Asia/Shanghai
        let ts_ms: i64 = 1_767_292_200_000;
        let bucket: String =
            sqlx::query_scalar("SELECT umami_tz_bucket(?, 'day', 'Asia/Shanghai')")
                .bind(ts_ms)
                .fetch_one(read_pool)
                .await
                .unwrap();
        assert_eq!(bucket, "2026-01-02T00:00:00Z");

        let re_match: i64 =
            sqlx::query_scalar("SELECT '/blog/rust-101' REGEXP '^/BLOG/rust-[0-9]+$'")
                .fetch_one(read_pool)
                .await
                .unwrap();
        assert_eq!(re_match, 1);

        let re_miss: i64 = sqlx::query_scalar("SELECT '/about' REGEXP '^/blog/'")
            .fetch_one(read_pool)
            .await
            .unwrap();
        assert_eq!(re_miss, 0);
    }
}
