use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::crud_util::ms_to_dt;
use crate::pool::{DbError, DbPools};

const MAX_ATTEMPTS: i64 = 5;
const LOCKOUT_MINUTES: i64 = 15;

#[derive(Debug, Clone)]
pub struct TwoFactorAuthRow {
    pub user_id: Uuid,
    pub secret: String,
    pub is_enabled: bool,
}

#[derive(Debug, Clone)]
pub struct BackupCodeRow {
    pub id: String,
    pub code_hash: String,
}

#[derive(Debug, Clone)]
pub struct RateLimitResult {
    pub allowed: bool,
    pub locked_until: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct TwoFactorResetCounts {
    pub two_factor_auth: i64,
    pub backup_codes: i64,
    pub otp_used: i64,
    pub rate_limit: i64,
}

impl DbPools {
    pub async fn get_app_setting(&self, key: &str) -> Result<Option<String>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => Ok(sqlx::query_scalar(
                "SELECT value FROM app_setting WHERE key = ?",
            )
            .bind(key)
            .fetch_optional(read_pool)
            .await?),
            Self::Postgres { pool } => Ok(sqlx::query_scalar(
                "SELECT value FROM app_setting WHERE key = $1",
            )
            .bind(key)
            .fetch_optional(pool)
            .await?),
        }
    }

    pub async fn set_app_setting(&self, key: &str, value: &str) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "INSERT INTO app_setting (key, value) VALUES (?, ?) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )
                .bind(key)
                .bind(value)
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO app_setting (key, value) VALUES ($1, $2) \
                     ON CONFLICT(key) DO UPDATE SET value = EXCLUDED.value",
                )
                .bind(key)
                .bind(value)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn get_two_factor_auth(
        &self,
        user_id: Uuid,
    ) -> Result<Option<TwoFactorAuthRow>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let row =
                    sqlx::query("SELECT secret, is_enabled FROM two_factor_auth WHERE user_id = ?")
                        .bind(user_id.to_string())
                        .fetch_optional(read_pool)
                        .await?;
                Ok(row.map(|r| TwoFactorAuthRow {
                    user_id,
                    secret: r.get("secret"),
                    is_enabled: r.get::<i64, _>("is_enabled") != 0,
                }))
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "SELECT secret, is_enabled FROM two_factor_auth WHERE user_id = $1",
                )
                .bind(user_id)
                .fetch_optional(pool)
                .await?;
                Ok(row.map(|r| TwoFactorAuthRow {
                    user_id,
                    secret: r.get("secret"),
                    is_enabled: r.get("is_enabled"),
                }))
            }
        }
    }

    pub async fn upsert_pending_two_factor(
        &self,
        user_id: Uuid,
        encrypted_secret: &str,
    ) -> Result<bool, DbError> {
        let now = Utc::now();
        let id = Uuid::new_v4().to_string();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let ms = now.timestamp_millis();
                if sqlx::query(
                    "INSERT INTO two_factor_auth (id, user_id, secret, is_enabled, created_at, updated_at) \
                     VALUES (?, ?, ?, 0, ?, ?) \
                     ON CONFLICT(user_id) DO UPDATE SET secret = excluded.secret, is_enabled = 0, updated_at = excluded.updated_at WHERE two_factor_auth.is_enabled = 0",
                )
                .bind(&id)
                .bind(user_id.to_string())
                .bind(encrypted_secret)
                .bind(ms)
                .bind(ms)
                .execute(write_pool)
                .await?.rows_affected() != 1 { return Ok(false); }
            }
            Self::Postgres { pool } => {
                if sqlx::query(
                    "INSERT INTO two_factor_auth (id, user_id, secret, is_enabled, created_at, updated_at) \
                     VALUES ($1, $2, $3, FALSE, $4, $4) \
                     ON CONFLICT(user_id) DO UPDATE SET secret = EXCLUDED.secret, is_enabled = FALSE, updated_at = EXCLUDED.updated_at WHERE NOT two_factor_auth.is_enabled",
                )
                .bind(&id)
                .bind(user_id)
                .bind(encrypted_secret)
                .bind(now)
                .execute(pool)
                .await?.rows_affected() != 1 { return Ok(false); }
            }
        }
        Ok(true)
    }

    pub async fn delete_pending_two_factor(&self, user_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("DELETE FROM two_factor_auth WHERE user_id = ? AND is_enabled = 0")
                    .bind(user_id.to_string())
                    .execute(write_pool)
                    .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "DELETE FROM two_factor_auth WHERE user_id = $1 AND is_enabled = FALSE",
                )
                .bind(user_id)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn enable_two_factor_with_backup_codes(
        &self,
        user_id: Uuid,
        secret: &str,
        hashed_codes: &[String],
    ) -> Result<bool, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let uid = user_id.to_string();
                let ms = now.timestamp_millis();
                if sqlx::query(
                    "UPDATE two_factor_auth SET is_enabled = 1, updated_at = ? WHERE user_id = ? AND NOT is_enabled AND secret = ?",
                )
                .bind(ms)
                .bind(&uid)
                .bind(secret)
                .execute(&mut *tx)
                .await?.rows_affected() != 1 { return Ok(false); }
                sqlx::query("DELETE FROM two_factor_backup_code WHERE user_id = ?")
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?;
                for code_hash in hashed_codes {
                    sqlx::query(
                        "INSERT INTO two_factor_backup_code (id, user_id, code_hash, used, created_at) \
                         VALUES (?, ?, ?, 0, ?)",
                    )
                    .bind(Uuid::new_v4().to_string())
                    .bind(&uid)
                    .bind(code_hash)
                    .bind(ms)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                if sqlx::query(
                    "UPDATE two_factor_auth SET is_enabled = TRUE, updated_at = $1 WHERE user_id = $2 AND NOT is_enabled AND secret = $3",
                )
                .bind(now)
                .bind(user_id)
                .bind(secret)
                .execute(&mut *tx)
                .await?.rows_affected() != 1 { return Ok(false); }
                sqlx::query("DELETE FROM two_factor_backup_code WHERE user_id = $1")
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?;
                for code_hash in hashed_codes {
                    sqlx::query(
                        "INSERT INTO two_factor_backup_code (id, user_id, code_hash, used, created_at) \
                         VALUES ($1, $2, $3, FALSE, $4)",
                    )
                    .bind(Uuid::new_v4().to_string())
                    .bind(user_id)
                    .bind(code_hash)
                    .bind(now)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
            }
        }
        Ok(true)
    }

    pub async fn disable_two_factor(&self, user_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let uid = user_id.to_string();
                sqlx::query("DELETE FROM two_factor_auth WHERE user_id = ?")
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM two_factor_backup_code WHERE user_id = ?")
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query("DELETE FROM two_factor_auth WHERE user_id = $1")
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM two_factor_backup_code WHERE user_id = $1")
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
            }
        }
        Ok(())
    }

    pub async fn get_unused_backup_codes(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<BackupCodeRow>, DbError> {
        match self {
            Self::Sqlite { read_pool, .. } => {
                let rows = sqlx::query(
                    "SELECT id, code_hash FROM two_factor_backup_code WHERE user_id = ? AND used = 0",
                )
                .bind(user_id.to_string())
                .fetch_all(read_pool)
                .await?;
                Ok(rows
                    .into_iter()
                    .map(|r| BackupCodeRow {
                        id: r.get("id"),
                        code_hash: r.get("code_hash"),
                    })
                    .collect())
            }
            Self::Postgres { pool } => {
                let rows = sqlx::query(
                    "SELECT id, code_hash FROM two_factor_backup_code WHERE user_id = $1 AND used = FALSE",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await?;
                Ok(rows
                    .into_iter()
                    .map(|r| BackupCodeRow {
                        id: r.get("id"),
                        code_hash: r.get("code_hash"),
                    })
                    .collect())
            }
        }
    }

    pub async fn mark_backup_code_used(&self, id: &str) -> Result<bool, DbError> {
        let affected = match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("UPDATE two_factor_backup_code SET used = 1 WHERE id = ? AND used = 0")
                    .bind(id)
                    .execute(write_pool)
                    .await?
                    .rows_affected()
            }
            Self::Postgres { pool } => sqlx::query(
                "UPDATE two_factor_backup_code SET used = TRUE WHERE id = $1 AND used = FALSE",
            )
            .bind(id)
            .execute(pool)
            .await?
            .rows_affected(),
        };
        Ok(affected > 0)
    }

    pub async fn claim_otp(&self, user_id: Uuid, otp: &str) -> Result<bool, DbError> {
        let now = Utc::now();
        let expires = now + Duration::seconds(90);
        match self {
            Self::Sqlite { write_pool, .. } => {
                let uid = user_id.to_string();
                sqlx::query(
                    "DELETE FROM two_factor_otp_used WHERE user_id = ? AND otp = ? AND expires_at < ?",
                )
                .bind(&uid)
                .bind(otp)
                .bind(now.timestamp_millis())
                .execute(write_pool)
                .await?;
                let res = sqlx::query(
                    "INSERT INTO two_factor_otp_used (id, user_id, otp, expires_at) VALUES (?, ?, ?, ?) \
                     ON CONFLICT(user_id, otp) DO NOTHING",
                )
                .bind(Uuid::new_v4().to_string())
                .bind(&uid)
                .bind(otp)
                .bind(expires.timestamp_millis())
                .execute(write_pool)
                .await?;
                Ok(res.rows_affected() > 0)
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "DELETE FROM two_factor_otp_used WHERE user_id = $1 AND otp = $2 AND expires_at < $3",
                )
                .bind(user_id)
                .bind(otp)
                .bind(now)
                .execute(pool)
                .await?;
                let res = sqlx::query(
                    "INSERT INTO two_factor_otp_used (id, user_id, otp, expires_at) VALUES ($1, $2, $3, $4) \
                     ON CONFLICT(user_id, otp) DO NOTHING",
                )
                .bind(Uuid::new_v4().to_string())
                .bind(user_id)
                .bind(otp)
                .bind(expires)
                .execute(pool)
                .await?;
                Ok(res.rows_affected() > 0)
            }
        }
    }

    pub async fn reserve_2fa_attempt(&self, user_id: Uuid) -> Result<RateLimitResult, DbError> {
        let now = Utc::now();
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let uid = user_id.to_string();
                let now_ms = now.timestamp_millis();
                let row = sqlx::query(
                    "SELECT attempts, locked_until FROM two_factor_rate_limit WHERE user_id = ?",
                )
                .bind(&uid)
                .fetch_optional(&mut *tx)
                .await?;

                if let Some(r) = &row
                    && let Some(lu) = r.get::<Option<i64>, _>("locked_until")
                    && lu > now_ms
                {
                    return Ok(RateLimitResult {
                        allowed: false,
                        locked_until: Some(ms_to_dt(lu)),
                    });
                }

                let attempts: i64 = if let Some(r) = row {
                    let next = r.get::<i64, _>("attempts") + 1;
                    sqlx::query(
                        "UPDATE two_factor_rate_limit SET attempts = ?, updated_at = ? WHERE user_id = ?",
                    )
                    .bind(next)
                    .bind(now_ms)
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?;
                    next
                } else {
                    sqlx::query(
                        "INSERT INTO two_factor_rate_limit (id, user_id, attempts, locked_until, updated_at) \
                         VALUES (?, ?, 1, NULL, ?)",
                    )
                    .bind(Uuid::new_v4().to_string())
                    .bind(&uid)
                    .bind(now_ms)
                    .execute(&mut *tx)
                    .await?;
                    1
                };

                let locked_until = if attempts >= MAX_ATTEMPTS {
                    let lu = now + Duration::minutes(LOCKOUT_MINUTES);
                    sqlx::query(
                        "UPDATE two_factor_rate_limit SET locked_until = ? WHERE user_id = ?",
                    )
                    .bind(lu.timestamp_millis())
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?;
                    Some(lu)
                } else {
                    None
                };

                tx.commit().await?;
                Ok(RateLimitResult {
                    allowed: true,
                    locked_until,
                })
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query("INSERT INTO two_factor_rate_limit (id, user_id, attempts, updated_at) VALUES ($1, $2, 0, $3) ON CONFLICT(user_id) DO NOTHING")
                    .bind(Uuid::new_v4().to_string()).bind(user_id).bind(now).execute(&mut *tx).await?;
                let locked: Option<DateTime<Utc>> = sqlx::query_scalar(
                    "SELECT locked_until FROM two_factor_rate_limit WHERE user_id = $1 FOR UPDATE",
                )
                .bind(user_id)
                .fetch_one(&mut *tx)
                .await?;
                if locked.is_some_and(|until| until > now) {
                    return Ok(RateLimitResult {
                        allowed: false,
                        locked_until: locked,
                    });
                }
                let attempts: i32 = sqlx::query_scalar(
                    "UPDATE two_factor_rate_limit SET attempts = attempts + 1, updated_at = $2
                     WHERE user_id = $1 RETURNING attempts",
                )
                .bind(user_id)
                .bind(now)
                .fetch_one(&mut *tx)
                .await?;

                let locked_until = if i64::from(attempts) >= MAX_ATTEMPTS {
                    let lu = now + Duration::minutes(LOCKOUT_MINUTES);
                    sqlx::query(
                        "UPDATE two_factor_rate_limit SET locked_until = $1 WHERE user_id = $2",
                    )
                    .bind(lu)
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?;
                    Some(lu)
                } else {
                    None
                };

                tx.commit().await?;
                Ok(RateLimitResult {
                    allowed: true,
                    locked_until,
                })
            }
        }
    }

    pub async fn reset_2fa_rate_limit(&self, user_id: Uuid) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query("DELETE FROM two_factor_rate_limit WHERE user_id = ?")
                    .bind(user_id.to_string())
                    .execute(write_pool)
                    .await?;
            }
            Self::Postgres { pool } => {
                // Keep the row stable between a concurrent reservation's INSERT and FOR UPDATE.
                sqlx::query("UPDATE two_factor_rate_limit SET attempts=0, locked_until=NULL, updated_at=CURRENT_TIMESTAMP WHERE user_id=$1")
                    .bind(user_id)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn get_two_factor_required_reason(
        &self,
        user_id: Uuid,
    ) -> Result<Option<&'static str>, DbError> {
        if self
            .get_app_setting("twoFactorRequiredGlobal")
            .await?
            .as_deref()
            == Some("true")
        {
            return Ok(Some("global"));
        }
        let user_req = match self {
            Self::Sqlite { read_pool, .. } => {
                sqlx::query_scalar::<_, Option<i64>>(
                    "SELECT two_factor_required FROM users WHERE user_id = ?",
                )
                .bind(user_id.to_string())
                .fetch_optional(read_pool)
                .await?
                .flatten()
                .unwrap_or(0)
                    != 0
            }
            Self::Postgres { pool } => sqlx::query_scalar::<_, Option<bool>>(
                "SELECT two_factor_required FROM users WHERE user_id = $1",
            )
            .bind(user_id)
            .fetch_optional(pool)
            .await?
            .flatten()
            .unwrap_or(false),
        };
        if user_req {
            return Ok(Some("user"));
        }

        let team_req = match self {
            Self::Sqlite { read_pool, .. } => {
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM team_user tu \
                 INNER JOIN team t ON t.team_id = tu.team_id \
                 WHERE tu.user_id = ? AND t.deleted_at IS NULL AND t.two_factor_required = 1",
                )
                .bind(user_id.to_string())
                .fetch_one(read_pool)
                .await?
                    > 0
            }
            Self::Postgres { pool } => {
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM team_user tu \
                 INNER JOIN team t ON t.team_id = tu.team_id \
                 WHERE tu.user_id = $1 AND t.deleted_at IS NULL AND t.two_factor_required = TRUE",
                )
                .bind(user_id)
                .fetch_one(pool)
                .await?
                    > 0
            }
        };
        if team_req {
            return Ok(Some("team"));
        }
        Ok(None)
    }

    pub async fn reset_user_2fa(&self, user_id: Uuid) -> Result<TwoFactorResetCounts, DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let uid = user_id.to_string();
                let a = sqlx::query("DELETE FROM two_factor_auth WHERE user_id = ?")
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as i64;
                let b = sqlx::query("DELETE FROM two_factor_backup_code WHERE user_id = ?")
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as i64;
                let c = sqlx::query("DELETE FROM two_factor_otp_used WHERE user_id = ?")
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as i64;
                let d = sqlx::query("DELETE FROM two_factor_rate_limit WHERE user_id = ?")
                    .bind(&uid)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as i64;
                tx.commit().await?;
                Ok(TwoFactorResetCounts {
                    two_factor_auth: a,
                    backup_codes: b,
                    otp_used: c,
                    rate_limit: d,
                })
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                let a = sqlx::query("DELETE FROM two_factor_auth WHERE user_id = $1")
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as i64;
                let b = sqlx::query("DELETE FROM two_factor_backup_code WHERE user_id = $1")
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as i64;
                let c = sqlx::query("DELETE FROM two_factor_otp_used WHERE user_id = $1")
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as i64;
                let d = sqlx::query("DELETE FROM two_factor_rate_limit WHERE user_id = $1")
                    .bind(user_id)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as i64;
                tx.commit().await?;
                Ok(TwoFactorResetCounts {
                    two_factor_auth: a,
                    backup_codes: b,
                    otp_used: c,
                    rate_limit: d,
                })
            }
        }
    }

    pub async fn set_user_two_factor_required(
        &self,
        user_id: Uuid,
        required: bool,
    ) -> Result<Option<Value>, DbError> {
        let now = Utc::now();
        let affected = match self {
            Self::Sqlite { write_pool, .. } => sqlx::query(
                "UPDATE users SET two_factor_required = ?, updated_at = ? WHERE user_id = ?",
            )
            .bind(i64::from(required))
            .bind(now.timestamp_millis())
            .bind(user_id.to_string())
            .execute(write_pool)
            .await?
            .rows_affected(),
            Self::Postgres { pool } => sqlx::query(
                "UPDATE users SET two_factor_required = $1, updated_at = $2 WHERE user_id = $3",
            )
            .bind(required)
            .bind(now)
            .bind(user_id)
            .execute(pool)
            .await?
            .rows_affected(),
        };
        if affected == 0 {
            return Ok(None);
        }
        Ok(Some(json!({
            "ok": true,
            "userId": user_id,
            "twoFactorRequired": required,
        })))
    }

    pub async fn set_team_two_factor_required(
        &self,
        team_id: Uuid,
        required: bool,
    ) -> Result<bool, DbError> {
        let now = Utc::now();
        let affected = match self {
            Self::Sqlite { write_pool, .. } => sqlx::query(
                "UPDATE team SET two_factor_required = ?, updated_at = ? WHERE team_id = ?",
            )
            .bind(i64::from(required))
            .bind(now.timestamp_millis())
            .bind(team_id.to_string())
            .execute(write_pool)
            .await?
            .rows_affected(),
            Self::Postgres { pool } => sqlx::query(
                "UPDATE team SET two_factor_required = $1, updated_at = $2 WHERE team_id = $3",
            )
            .bind(required)
            .bind(now)
            .bind(team_id)
            .execute(pool)
            .await?
            .rows_affected(),
        };
        Ok(affected > 0)
    }
}
