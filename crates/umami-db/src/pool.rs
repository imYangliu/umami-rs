use std::str::FromStr;
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};
use tracing::info;
use umami_core::DatabaseBackendKind;

use crate::sqlite_udf::register_sqlite_udfs;

const SQLITE_SCHEMA_SQL: &str = include_str!("schema_sqlite.sql");
const POSTGRES_SCHEMA_SQL: &str = include_str!("schema_postgres.sql");

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("invalid record format: {0}")]
    Data(String),
}

/// Unified dual-engine connection pool:
/// - **SQLite**: Single-writer pool (`max_connections = 1`) + parallel WAL reader pool,
///   with native Rust timezone (`umami_tz_bucket`, `umami_tz_dow`, `umami_tz_hour`) and
///   regex (`regexp`) scalar UDFs registered on every connection.
/// - **PostgreSQL**: Unified async `PgPool`.
#[derive(Debug, Clone)]
pub enum DbPools {
    Sqlite {
        write_pool: SqlitePool,
        read_pool: SqlitePool,
    },
    Postgres {
        pool: PgPool,
    },
}

impl DbPools {
    pub async fn connect_and_migrate(database_url: &str) -> Result<Self, DbError> {
        if database_url.starts_with("postgres://") || database_url.starts_with("postgresql://") {
            let opts = PgConnectOptions::from_str(database_url)?;
            let pool = PgPoolOptions::new()
                .max_connections(32)
                .acquire_timeout(Duration::from_secs(10))
                .connect_with(opts)
                .await?;

            let mut tx = pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(1182305731)")
                .execute(&mut *tx)
                .await?;
            if sqlx::query_scalar::<_, bool>("SELECT to_regclass('\"user\"') IS NOT NULL")
                .fetch_one(&mut *tx)
                .await?
            {
                return Err(DbError::Data("Upstream Prisma schema detected. Import it into a separate database before running umami-rs.".into()));
            }
            // Existing installations predate the marker. Never reseed a deleted account.
            let existing: bool = sqlx::query_scalar("SELECT to_regclass('users') IS NOT NULL")
                .fetch_one(&mut *tx)
                .await?;
            sqlx::raw_sql(POSTGRES_SCHEMA_SQL).execute(&mut *tx).await?;
            let first = sqlx::query("INSERT INTO schema_meta (migration_id) VALUES ('initial-admin') ON CONFLICT DO NOTHING")
                .execute(&mut *tx).await?.rows_affected() == 1;
            if first && !existing {
                use umami_core::constants::{SYSTEM_USER_ID, SYSTEM_USER_PASSWORD_HASH};
                sqlx::query("INSERT INTO users (user_id, username, password, role) VALUES ($1, 'admin', $2, 'admin')")
                    .bind(SYSTEM_USER_ID).bind(SYSTEM_USER_PASSWORD_HASH)
                    .execute(&mut *tx).await?;
            }
            tx.commit().await?;
            info!("Connected and migrated PostgreSQL schema (29 application tables + schema_meta)");
            Ok(Self::Postgres { pool })
        } else {
            let is_in_memory =
                database_url.contains(":memory:") || database_url.contains("mode=memory");

            let cache_size_kb = std::env::var("SQLITE_CACHE_SIZE_KB")
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
                .filter(|v| *v != 0)
                .map(|v| {
                    if v > 0 {
                        format!("-{v}")
                    } else {
                        v.to_string()
                    }
                })
                .unwrap_or_else(|| "-8000".to_string());

            let write_opts = SqliteConnectOptions::from_str(database_url)?
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal)
                .busy_timeout(Duration::from_secs(10))
                .foreign_keys(true)
                .pragma("cache_size", cache_size_kb)
                .pragma("temp_store", "MEMORY");

            let write_pool = SqlitePoolOptions::new()
                .max_connections(1)
                .after_connect(|conn, _meta| {
                    Box::pin(async move { register_sqlite_udfs(conn).await })
                })
                .connect_with(write_opts.clone())
                .await?;

            let mut tx = write_pool.begin_with("BEGIN IMMEDIATE").await?;
            if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='user' COLLATE NOCASE)")
                .fetch_one(&mut *tx).await? {
                return Err(DbError::Data("Incompatible user table detected. Import into a separate database before running umami-rs.".into()));
            }
            // Existing installations predate the marker. Never reseed a deleted account.
            let existing: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='users')",
            )
            .fetch_one(&mut *tx)
            .await?;
            sqlx::raw_sql(SQLITE_SCHEMA_SQL).execute(&mut *tx).await?;
            let first = sqlx::query("INSERT INTO schema_meta (migration_id) VALUES ('initial-admin') ON CONFLICT DO NOTHING")
                .execute(&mut *tx).await?.rows_affected() == 1;
            if first && !existing {
                use umami_core::constants::{SYSTEM_USER_ID, SYSTEM_USER_PASSWORD_HASH};
                sqlx::query("INSERT INTO users (user_id, username, password, role, created_at) VALUES (?, 'admin', ?, 'admin', 1704067200000)")
                    .bind(SYSTEM_USER_ID.to_string()).bind(SYSTEM_USER_PASSWORD_HASH)
                    .execute(&mut *tx).await?;
            }
            tx.commit().await?;

            let read_pool = if is_in_memory {
                write_pool.clone()
            } else {
                let cpus = std::thread::available_parallelism()
                    .map(|n| n.get() as u32)
                    .unwrap_or(4);
                let read_opts = write_opts.read_only(true);
                SqlitePoolOptions::new()
                    .max_connections((cpus * 2).max(4))
                    .after_connect(|conn, _meta| {
                        Box::pin(async move { register_sqlite_udfs(conn).await })
                    })
                    .connect_with(read_opts)
                    .await?
            };

            info!(
                in_memory = is_in_memory,
                "Connected and migrated SQLite WAL schema (29 application tables + schema_meta + native timezone/regex UDFs)"
            );
            Ok(Self::Sqlite {
                write_pool,
                read_pool,
            })
        }
    }

    pub fn kind(&self) -> DatabaseBackendKind {
        match self {
            Self::Sqlite { .. } => DatabaseBackendKind::Sqlite,
            Self::Postgres { .. } => DatabaseBackendKind::Postgres,
        }
    }
}

impl DbError {
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Sqlx(
                sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut | sqlx::Error::WorkerCrashed,
            ) => true,
            Self::Sqlx(sqlx::Error::Database(e)) => e.code().is_some_and(|code| {
                code.starts_with("08")
                    || matches!(
                        code.as_ref(),
                        "40001" | "40P01" | "55P03" | "57P01" | "57P03" | "53300"
                    )
                    || code.parse::<u32>().is_ok_and(|n| matches!(n & 255, 5 | 6))
            }),
            _ => false,
        }
    }
}
