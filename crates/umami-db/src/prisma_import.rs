use std::str::FromStr;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgRow};
use sqlx::{Row, Sqlite, Transaction};
use tracing::info;
use uuid::Uuid;

use crate::pool::{DbError, DbPools};

const CHUNK_SIZE: i64 = 500;

async fn pg_table_exists(pool: &PgPool, table: &str) -> Result<bool, DbError> {
    let reg = format!("public.\"{table}\"");
    Ok(
        sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
            .bind(reg)
            .fetch_one(pool)
            .await?,
    )
}

async fn pg_count(pool: &PgPool, table: &str) -> Result<i64, DbError> {
    if !pg_table_exists(pool, table).await? {
        return Ok(0);
    }
    let sql = format!("SELECT COUNT(*) FROM \"{table}\"");
    Ok(sqlx::query_scalar::<_, i64>(&sql).fetch_one(pool).await?)
}

async fn target_count(db: &DbPools, table: &str) -> Result<i64, DbError> {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    match db {
        DbPools::Sqlite { read_pool, .. } => Ok(sqlx::query_scalar::<_, i64>(&sql)
            .fetch_one(read_pool)
            .await?),
        DbPools::Postgres { pool } => {
            Ok(sqlx::query_scalar::<_, i64>(&sql).fetch_one(pool).await?)
        }
    }
}

fn dt_ms(dt: DateTime<Utc>) -> i64 {
    dt.timestamp_millis()
}

fn opt_dt_ms(dt: Option<DateTime<Utc>>) -> Option<i64> {
    dt.map(dt_ms)
}

fn row_opt_dt(row: &PgRow, col: &str) -> Option<DateTime<Utc>> {
    row.try_get::<Option<DateTime<Utc>>, _>(col).ok().flatten()
}

fn row_dt_or_now(row: &PgRow, col: &str) -> DateTime<Utc> {
    row_opt_dt(row, col).unwrap_or_else(Utc::now)
}

const CLEAR_ORDER: &[&str] = &[
    "error_event",
    "error_issue",
    "revenue",
    "event_data",
    "session_data",
    "website_event",
    "session_link",
    "session",
    "two_factor_backup_code",
    "two_factor_otp_used",
    "two_factor_rate_limit",
    "two_factor_auth",
    "segment",
    "annotation",
    "report",
    "share",
    "board",
    "pixel",
    "link",
    "website",
    "team_user",
    "team",
    "app_setting",
    "api_key",
    "users",
];

/// Migrates data losslessly from an upstream Umami v3 Prisma PostgreSQL database (`"user"` table)
/// into a fresh (or `--force` overwritten) `umami-rs` SQLite WAL or PostgreSQL database.
///
/// Returns `(target_table_name, source_count, target_count)` for every table verified.
pub async fn import_from_prisma(
    source_pg_url: &str,
    target_db_url: &str,
    force: bool,
) -> Result<Vec<(String, i64, i64)>, DbError> {
    let src_opts = PgConnectOptions::from_str(source_pg_url)?;
    let src = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(src_opts)
        .await?;

    if !pg_table_exists(&src, "user").await? {
        return Err(DbError::Data(
            "source PostgreSQL database does not contain upstream Prisma \"user\" table".into(),
        ));
    }

    let target = DbPools::connect_and_migrate(target_db_url).await?;

    let existing_websites = target_count(&target, "website").await?;
    let existing_events = target_count(&target, "website_event").await?;
    if !force && (existing_websites > 0 || existing_events > 0) {
        return Err(DbError::Data(format!(
            "target database is not empty (website={existing_websites}, website_event={existing_events}); pass --force to overwrite"
        )));
    }

    let mut summary: Vec<(String, i64, i64)> = Vec::new();
    let table_pairs: &[(&str, &str)] = &[
        ("user", "users"),
        ("api_key", "api_key"),
        ("app_setting", "app_setting"),
        ("team", "team"),
        ("team_user", "team_user"),
        ("website", "website"),
        ("link", "link"),
        ("pixel", "pixel"),
        ("board", "board"),
        ("share", "share"),
        ("report", "report"),
        ("annotation", "annotation"),
        ("segment", "segment"),
        ("two_factor_auth", "two_factor_auth"),
        ("two_factor_backup_code", "two_factor_backup_code"),
        ("session", "session"),
        ("session_link", "session_link"),
        ("website_event", "website_event"),
        ("event_data", "event_data"),
        ("session_data", "session_data"),
        ("revenue", "revenue"),
        ("error_issue", "error_issue"),
        ("error_event", "error_event"),
    ];

    match &target {
        DbPools::Sqlite { write_pool, .. } => {
            let mut tx = write_pool.begin_with("BEGIN IMMEDIATE").await?;
            import_into_sqlite(&src, &mut tx).await?;
            tx.commit().await?;
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE);")
                .execute(write_pool)
                .await?;
            sqlx::query("ANALYZE;").execute(write_pool).await?;
        }
        DbPools::Postgres { pool } => {
            let mut tx = pool.begin().await?;
            import_into_postgres(&src, &mut tx).await?;
            tx.commit().await?;
            sqlx::query("ANALYZE;").execute(pool).await?;
        }
    }

    for &(src_tbl, dst_tbl) in table_pairs {
        let s_cnt = pg_count(&src, src_tbl).await?;
        let t_cnt = target_count(&target, dst_tbl).await?;
        if s_cnt != t_cnt {
            return Err(DbError::Data(format!(
                "row count mismatch for {src_tbl} -> {dst_tbl}: source={s_cnt}, target={t_cnt}"
            )));
        }
        if s_cnt > 0 || t_cnt > 0 {
            summary.push((dst_tbl.to_string(), s_cnt, t_cnt));
        }
    }

    src.close().await;
    info!(tables = summary.len(), "Prisma import verified cleanly");
    Ok(summary)
}

async fn import_into_sqlite(src: &PgPool, tx: &mut Transaction<'_, Sqlite>) -> Result<(), DbError> {
    for tbl in CLEAR_ORDER {
        sqlx::query(&format!("DELETE FROM {tbl}"))
            .execute(&mut **tx)
            .await?;
    }

    // user -> users
    let users = sqlx::query(
        "SELECT user_id, username, password, role, logo_url, display_name, \
         COALESCE(two_factor_required, FALSE) AS two_factor_required, \
         created_at, updated_at, deleted_at FROM \"user\" ORDER BY user_id",
    )
    .fetch_all(src)
    .await?;
    for r in users {
        let id: Uuid = r.get("user_id");
        let two_fa: bool = r.get("two_factor_required");
        sqlx::query(
            "INSERT INTO users (user_id, username, password, role, logo_url, display_name, two_factor_required, created_at, updated_at, deleted_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(r.get::<String, _>("username"))
        .bind(r.get::<String, _>("password"))
        .bind(r.get::<String, _>("role"))
        .bind(r.try_get::<Option<String>, _>("logo_url").ok().flatten())
        .bind(r.try_get::<Option<String>, _>("display_name").ok().flatten())
        .bind(i64::from(two_fa))
        .bind(dt_ms(row_dt_or_now(&r, "created_at")))
        .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
        .bind(opt_dt_ms(row_opt_dt(&r, "deleted_at")))
        .execute(&mut **tx)
        .await?;
    }

    if pg_table_exists(src, "api_key").await? {
        for r in sqlx::query(
            "SELECT api_key_id, user_id, name, key_hash, key_prefix, last_used_at, created_at FROM api_key ORDER BY api_key_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO api_key (api_key_id, user_id, name, key_hash, key_prefix, last_used_at, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("api_key_id").to_string())
            .bind(r.get::<Uuid, _>("user_id").to_string())
            .bind(r.get::<String, _>("name"))
            .bind(r.get::<String, _>("key_hash"))
            .bind(r.get::<String, _>("key_prefix"))
            .bind(opt_dt_ms(row_opt_dt(&r, "last_used_at")))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "app_setting").await? {
        for r in sqlx::query("SELECT key, value FROM app_setting ORDER BY key")
            .fetch_all(src)
            .await?
        {
            sqlx::query("INSERT INTO app_setting (key, value) VALUES (?, ?)")
                .bind(r.get::<String, _>("key"))
                .bind(r.get::<String, _>("value"))
                .execute(&mut **tx)
                .await?;
        }
    }

    if pg_table_exists(src, "team").await? {
        for r in sqlx::query(
            "SELECT team_id, name, access_code, logo_url, COALESCE(two_factor_required, FALSE) AS two_factor_required, created_at, updated_at, deleted_at FROM team ORDER BY team_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO team (team_id, name, access_code, logo_url, two_factor_required, created_at, updated_at, deleted_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("team_id").to_string())
            .bind(r.get::<String, _>("name"))
            .bind(r.try_get::<Option<String>, _>("access_code").ok().flatten())
            .bind(r.try_get::<Option<String>, _>("logo_url").ok().flatten())
            .bind(i64::from(r.get::<bool, _>("two_factor_required")))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "deleted_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "team_user").await? {
        for r in sqlx::query(
            "SELECT team_user_id, team_id, user_id, role, created_at, updated_at FROM team_user ORDER BY team_user_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO team_user (team_user_id, team_id, user_id, role, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("team_user_id").to_string())
            .bind(r.get::<Uuid, _>("team_id").to_string())
            .bind(r.get::<Uuid, _>("user_id").to_string())
            .bind(r.get::<String, _>("role"))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "website").await? {
        for r in sqlx::query(
            "SELECT website_id, name, domain, reset_at, user_id, team_id, created_by, COALESCE(recorder_enabled, FALSE) AS recorder_enabled, replay_config, created_at, updated_at, deleted_at FROM website ORDER BY website_id",
        )
        .fetch_all(src)
        .await?
        {
            let replay_cfg = r
                .try_get::<Option<Value>, _>("replay_config")
                .ok()
                .flatten()
                .map(|v| v.to_string());
            sqlx::query(
                "INSERT INTO website (website_id, name, domain, reset_at, user_id, team_id, created_by, recorder_enabled, replay_config, created_at, updated_at, deleted_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("website_id").to_string())
            .bind(r.get::<String, _>("name"))
            .bind(r.try_get::<Option<String>, _>("domain").ok().flatten())
            .bind(opt_dt_ms(row_opt_dt(&r, "reset_at")))
            .bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten().map(|u| u.to_string()))
            .bind(r.try_get::<Option<Uuid>, _>("team_id").ok().flatten().map(|u| u.to_string()))
            .bind(r.try_get::<Option<Uuid>, _>("created_by").ok().flatten().map(|u| u.to_string()))
            .bind(i64::from(r.get::<bool, _>("recorder_enabled")))
            .bind(replay_cfg)
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "deleted_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "link").await? {
        for r in sqlx::query(
            "SELECT link_id, name, url, slug, user_id, team_id, created_at, updated_at, deleted_at FROM link ORDER BY link_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO link (link_id, name, url, slug, user_id, team_id, created_at, updated_at, deleted_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("link_id").to_string())
            .bind(r.get::<String, _>("name"))
            .bind(r.get::<String, _>("url"))
            .bind(r.get::<String, _>("slug"))
            .bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten().map(|u| u.to_string()))
            .bind(r.try_get::<Option<Uuid>, _>("team_id").ok().flatten().map(|u| u.to_string()))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "deleted_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "pixel").await? {
        for r in sqlx::query(
            "SELECT pixel_id, name, slug, user_id, team_id, created_at, updated_at, deleted_at FROM pixel ORDER BY pixel_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO pixel (pixel_id, name, slug, user_id, team_id, created_at, updated_at, deleted_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("pixel_id").to_string())
            .bind(r.get::<String, _>("name"))
            .bind(r.get::<String, _>("slug"))
            .bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten().map(|u| u.to_string()))
            .bind(r.try_get::<Option<Uuid>, _>("team_id").ok().flatten().map(|u| u.to_string()))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "deleted_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "board").await? {
        for r in sqlx::query(
            "SELECT board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at FROM board ORDER BY board_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO board (board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("board_id").to_string())
            .bind(r.get::<String, _>("type"))
            .bind(r.get::<String, _>("name"))
            .bind(
                r.try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            )
            .bind(r.get::<Value, _>("parameters").to_string())
            .bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten().map(|u| u.to_string()))
            .bind(r.try_get::<Option<Uuid>, _>("team_id").ok().flatten().map(|u| u.to_string()))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "share").await? {
        for r in sqlx::query(
            "SELECT share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at FROM share ORDER BY share_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO share (share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("share_id").to_string())
            .bind(r.get::<Uuid, _>("entity_id").to_string())
            .bind(r.get::<String, _>("name"))
            .bind(r.get::<i32, _>("share_type"))
            .bind(r.get::<String, _>("slug"))
            .bind(r.get::<Value, _>("parameters").to_string())
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "report").await? {
        for r in sqlx::query(
            "SELECT report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at FROM report ORDER BY report_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO report (report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("report_id").to_string())
            .bind(r.get::<Uuid, _>("user_id").to_string())
            .bind(r.get::<Uuid, _>("website_id").to_string())
            .bind(r.get::<String, _>("type"))
            .bind(r.get::<String, _>("name"))
            .bind(
                r.try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            )
            .bind(r.get::<Value, _>("parameters").to_string())
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "annotation").await? {
        for r in sqlx::query(
            "SELECT annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at FROM annotation ORDER BY annotation_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO annotation (annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("annotation_id").to_string())
            .bind(r.get::<Uuid, _>("website_id").to_string())
            .bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten().map(|u| u.to_string()))
            .bind(dt_ms(row_dt_or_now(&r, "date")))
            .bind(i64::from(r.get::<bool, _>("all_day")))
            .bind(r.get::<String, _>("note"))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "segment").await? {
        for r in sqlx::query(
            "SELECT segment_id, website_id, type, name, parameters, created_at, updated_at FROM segment ORDER BY segment_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO segment (segment_id, website_id, type, name, parameters, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("segment_id").to_string())
            .bind(r.get::<Uuid, _>("website_id").to_string())
            .bind(r.get::<String, _>("type"))
            .bind(r.get::<String, _>("name"))
            .bind(r.get::<Value, _>("parameters").to_string())
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(opt_dt_ms(row_opt_dt(&r, "updated_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "two_factor_auth").await? {
        for r in sqlx::query(
            "SELECT id, user_id, secret, is_enabled, created_at, updated_at FROM two_factor_auth ORDER BY id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO two_factor_auth (id, user_id, secret, is_enabled, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<String, _>("id"))
            .bind(r.get::<Uuid, _>("user_id").to_string())
            .bind(r.get::<String, _>("secret"))
            .bind(i64::from(r.get::<bool, _>("is_enabled")))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .bind(dt_ms(row_dt_or_now(&r, "updated_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "two_factor_backup_code").await? {
        for r in sqlx::query(
            "SELECT id, user_id, code_hash, used, created_at FROM two_factor_backup_code ORDER BY id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO two_factor_backup_code (id, user_id, code_hash, used, created_at) VALUES (?, ?, ?, ?, ?)",
            )
            .bind(r.get::<String, _>("id"))
            .bind(r.get::<Uuid, _>("user_id").to_string())
            .bind(r.get::<String, _>("code_hash"))
            .bind(i64::from(r.get::<bool, _>("used")))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "session").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query(
                "SELECT session_id, website_id, browser, os, device, screen, language, country::text AS country, region, city, distinct_id, created_at \
                 FROM session ORDER BY session_id LIMIT $1 OFFSET $2",
            )
            .bind(CHUNK_SIZE)
            .bind(offset)
            .fetch_all(src)
            .await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                sqlx::query(
                    "INSERT INTO session (session_id, website_id, browser, os, device, screen, language, country, region, city, distinct_id, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(r.get::<Uuid, _>("session_id").to_string())
                .bind(r.get::<Uuid, _>("website_id").to_string())
                .bind(r.try_get::<Option<String>, _>("browser").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("os").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("device").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("screen").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("language").ok().flatten())
                .bind(
                    r.try_get::<Option<String>, _>("country")
                        .ok()
                        .flatten()
                        .map(|s| s.trim().to_string()),
                )
                .bind(r.try_get::<Option<String>, _>("region").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("city").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("distinct_id").ok().flatten())
                .bind(dt_ms(row_dt_or_now(r, "created_at")))
                .execute(&mut **tx)
                .await?;
            }
            offset += rows.len() as i64;
        }
    }

    if pg_table_exists(src, "session_link").await? {
        for r in sqlx::query(
            "SELECT website_id, distinct_id, session_id, created_at FROM session_link ORDER BY website_id, distinct_id, session_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO session_link (website_id, distinct_id, session_id, created_at) VALUES (?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("website_id").to_string())
            .bind(r.get::<String, _>("distinct_id"))
            .bind(r.get::<Uuid, _>("session_id").to_string())
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "website_event").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query(
                "SELECT event_id, website_id, session_id, visit_id, created_at, \
                 url_path, url_query, utm_source, utm_medium, utm_campaign, utm_content, utm_term, \
                 referrer_path, referrer_query, referrer_domain, page_title, \
                 gclid, fbclid, msclkid, ttclid, li_fat_id, twclid, \
                 event_type, event_name, tag, hostname, \
                 lcp::float8 AS lcp, inp::float8 AS inp, cls::float8 AS cls, fcp::float8 AS fcp, ttfb::float8 AS ttfb \
                 FROM website_event ORDER BY event_id LIMIT $1 OFFSET $2",
            )
            .bind(CHUNK_SIZE)
            .bind(offset)
            .fetch_all(src)
            .await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                sqlx::query(
                    "INSERT INTO website_event (event_id, website_id, session_id, visit_id, created_at, \
                     url_path, url_query, utm_source, utm_medium, utm_campaign, utm_content, utm_term, \
                     referrer_path, referrer_query, referrer_domain, page_title, \
                     gclid, fbclid, msclkid, ttclid, li_fat_id, twclid, \
                     event_type, event_name, tag, hostname, lcp, inp, cls, fcp, ttfb) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(r.get::<Uuid, _>("event_id").to_string())
                .bind(r.get::<Uuid, _>("website_id").to_string())
                .bind(r.get::<Uuid, _>("session_id").to_string())
                .bind(r.get::<Uuid, _>("visit_id").to_string())
                .bind(dt_ms(row_dt_or_now(r, "created_at")))
                .bind(r.get::<String, _>("url_path"))
                .bind(r.try_get::<Option<String>, _>("url_query").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_source").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_medium").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_campaign").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_content").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_term").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("referrer_path").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("referrer_query").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("referrer_domain").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("page_title").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("gclid").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("fbclid").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("msclkid").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("ttclid").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("li_fat_id").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("twclid").ok().flatten())
                .bind(r.get::<i32, _>("event_type"))
                .bind(r.try_get::<Option<String>, _>("event_name").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("tag").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("hostname").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("lcp").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("inp").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("cls").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("fcp").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("ttfb").ok().flatten())
                .execute(&mut **tx)
                .await?;
            }
            offset += rows.len() as i64;
        }
    }

    if pg_table_exists(src, "event_data").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query(
                "SELECT event_data_id, website_id, website_event_id, data_key, string_value, number_value::float8 AS number_value, date_value, data_type, created_at \
                 FROM event_data ORDER BY event_data_id LIMIT $1 OFFSET $2",
            )
            .bind(CHUNK_SIZE)
            .bind(offset)
            .fetch_all(src)
            .await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                sqlx::query(
                    "INSERT INTO event_data (event_data_id, website_id, website_event_id, data_key, string_value, number_value, date_value, data_type, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(r.get::<Uuid, _>("event_data_id").to_string())
                .bind(r.get::<Uuid, _>("website_id").to_string())
                .bind(r.get::<Uuid, _>("website_event_id").to_string())
                .bind(r.get::<String, _>("data_key"))
                .bind(r.try_get::<Option<String>, _>("string_value").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("number_value").ok().flatten())
                .bind(opt_dt_ms(row_opt_dt(r, "date_value")))
                .bind(r.get::<i32, _>("data_type"))
                .bind(dt_ms(row_dt_or_now(r, "created_at")))
                .execute(&mut **tx)
                .await?;
            }
            offset += rows.len() as i64;
        }
    }

    if pg_table_exists(src, "session_data").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query(
                "SELECT session_data_id, website_id, session_id, data_key, string_value, number_value::float8 AS number_value, date_value, data_type, distinct_id, created_at \
                 FROM session_data ORDER BY session_data_id LIMIT $1 OFFSET $2",
            )
            .bind(CHUNK_SIZE)
            .bind(offset)
            .fetch_all(src)
            .await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                sqlx::query(
                    "INSERT INTO session_data (session_data_id, website_id, session_id, data_key, string_value, number_value, date_value, data_type, distinct_id, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(r.get::<Uuid, _>("session_data_id").to_string())
                .bind(r.get::<Uuid, _>("website_id").to_string())
                .bind(r.get::<Uuid, _>("session_id").to_string())
                .bind(r.get::<String, _>("data_key"))
                .bind(r.try_get::<Option<String>, _>("string_value").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("number_value").ok().flatten())
                .bind(opt_dt_ms(row_opt_dt(r, "date_value")))
                .bind(r.get::<i32, _>("data_type"))
                .bind(r.try_get::<Option<String>, _>("distinct_id").ok().flatten())
                .bind(dt_ms(row_dt_or_now(r, "created_at")))
                .execute(&mut **tx)
                .await?;
            }
            offset += rows.len() as i64;
        }
    }

    if pg_table_exists(src, "revenue").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query(
                "SELECT revenue_id, website_id, session_id, event_id, event_name, currency, revenue::float8 AS revenue, created_at \
                 FROM revenue ORDER BY revenue_id LIMIT $1 OFFSET $2",
            )
            .bind(CHUNK_SIZE)
            .bind(offset)
            .fetch_all(src)
            .await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                let rev_val = r.try_get::<Option<f64>, _>("revenue").ok().flatten();
                sqlx::query(
                    "INSERT INTO revenue (revenue_id, website_id, session_id, event_id, event_name, currency, revenue, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(r.get::<Uuid, _>("revenue_id").to_string())
                .bind(r.get::<Uuid, _>("website_id").to_string())
                .bind(r.get::<Uuid, _>("session_id").to_string())
                .bind(r.get::<Uuid, _>("event_id").to_string())
                .bind(r.get::<String, _>("event_name"))
                .bind(r.get::<String, _>("currency"))
                .bind(rev_val)
                .bind(dt_ms(row_dt_or_now(r, "created_at")))
                .execute(&mut **tx)
                .await?;
            }
            offset += rows.len() as i64;
        }
    }

    if pg_table_exists(src, "error_issue").await? {
        for r in sqlx::query(
            "SELECT issue_id, website_id, fingerprint, grouping_version, title, status, resolved_at, created_at FROM error_issue ORDER BY issue_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO error_issue (issue_id, website_id, fingerprint, grouping_version, title, status, resolved_at, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(r.get::<Uuid, _>("issue_id").to_string())
            .bind(r.get::<Uuid, _>("website_id").to_string())
            .bind(r.get::<String, _>("fingerprint"))
            .bind(r.get::<i32, _>("grouping_version"))
            .bind(r.get::<String, _>("title"))
            .bind(r.get::<String, _>("status"))
            .bind(opt_dt_ms(row_opt_dt(&r, "resolved_at")))
            .bind(dt_ms(row_dt_or_now(&r, "created_at")))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "error_event").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query(
                "SELECT website_id, event_id, issue_id, session_id, visit_id, created_at, received_at, name, message, stack, frames, tags, handled, url_path, release, environment, browser, os, device \
                 FROM error_event ORDER BY event_id LIMIT $1 OFFSET $2",
            )
            .bind(CHUNK_SIZE)
            .bind(offset)
            .fetch_all(src)
            .await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                sqlx::query(
                    "INSERT INTO error_event (website_id, event_id, issue_id, session_id, visit_id, created_at, received_at, name, message, stack, frames, tags, handled, url_path, release, environment, browser, os, device) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(r.get::<Uuid, _>("website_id").to_string())
                .bind(r.get::<Uuid, _>("event_id").to_string())
                .bind(r.get::<Uuid, _>("issue_id").to_string())
                .bind(r.get::<Uuid, _>("session_id").to_string())
                .bind(r.get::<Uuid, _>("visit_id").to_string())
                .bind(dt_ms(row_dt_or_now(r, "created_at")))
                .bind(dt_ms(row_dt_or_now(r, "received_at")))
                .bind(r.get::<String, _>("name"))
                .bind(r.get::<String, _>("message"))
                .bind(
                    r.try_get::<Option<String>, _>("stack")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                )
                .bind(r.try_get::<Option<Value>, _>("frames").ok().flatten().map(|v| v.to_string()).unwrap_or_else(|| "[]".into()))
                .bind(r.try_get::<Option<Value>, _>("tags").ok().flatten().map(|v| v.to_string()).unwrap_or_else(|| "{}".into()))
                .bind(i64::from(r.get::<bool, _>("handled")))
                .bind(
                    r.try_get::<Option<String>, _>("url_path")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                )
                .bind(
                    r.try_get::<Option<String>, _>("release")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                )
                .bind(
                    r.try_get::<Option<String>, _>("environment")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                )
                .bind(
                    r.try_get::<Option<String>, _>("browser")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                )
                .bind(
                    r.try_get::<Option<String>, _>("os")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                )
                .bind(
                    r.try_get::<Option<String>, _>("device")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                )
                .execute(&mut **tx)
                .await?;
            }
            offset += rows.len() as i64;
        }
    }

    Ok(())
}

async fn import_into_postgres(
    src: &PgPool,
    tx: &mut Transaction<'_, sqlx::Postgres>,
) -> Result<(), DbError> {
    for tbl in CLEAR_ORDER {
        sqlx::query(&format!("DELETE FROM {tbl}"))
            .execute(&mut **tx)
            .await?;
    }

    let users = sqlx::query(
        "SELECT user_id, username, password, role, logo_url, display_name, \
         COALESCE(two_factor_required, FALSE) AS two_factor_required, \
         created_at, updated_at, deleted_at FROM \"user\" ORDER BY user_id",
    )
    .fetch_all(src)
    .await?;
    for r in users {
        sqlx::query(
            "INSERT INTO users (user_id, username, password, role, logo_url, display_name, two_factor_required, created_at, updated_at, deleted_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(r.get::<Uuid, _>("user_id"))
        .bind(r.get::<String, _>("username"))
        .bind(r.get::<String, _>("password"))
        .bind(r.get::<String, _>("role"))
        .bind(r.try_get::<Option<String>, _>("logo_url").ok().flatten())
        .bind(r.try_get::<Option<String>, _>("display_name").ok().flatten())
        .bind(r.get::<bool, _>("two_factor_required"))
        .bind(row_dt_or_now(&r, "created_at"))
        .bind(row_opt_dt(&r, "updated_at"))
        .bind(row_opt_dt(&r, "deleted_at"))
        .execute(&mut **tx)
        .await?;
    }

    if pg_table_exists(src, "api_key").await? {
        for r in sqlx::query(
            "SELECT api_key_id, user_id, name, key_hash, key_prefix, last_used_at, created_at FROM api_key ORDER BY api_key_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO api_key (api_key_id, user_id, name, key_hash, key_prefix, last_used_at, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(r.get::<Uuid, _>("api_key_id"))
            .bind(r.get::<Uuid, _>("user_id"))
            .bind(r.get::<String, _>("name"))
            .bind(r.get::<String, _>("key_hash"))
            .bind(r.get::<String, _>("key_prefix"))
            .bind(row_opt_dt(&r, "last_used_at"))
            .bind(row_dt_or_now(&r, "created_at"))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "app_setting").await? {
        for r in sqlx::query("SELECT key, value FROM app_setting ORDER BY key")
            .fetch_all(src)
            .await?
        {
            sqlx::query("INSERT INTO app_setting (key, value) VALUES ($1, $2)")
                .bind(r.get::<String, _>("key"))
                .bind(r.get::<String, _>("value"))
                .execute(&mut **tx)
                .await?;
        }
    }

    if pg_table_exists(src, "team").await? {
        for r in sqlx::query(
            "SELECT team_id, name, access_code, logo_url, COALESCE(two_factor_required, FALSE) AS two_factor_required, created_at, updated_at, deleted_at FROM team ORDER BY team_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO team (team_id, name, access_code, logo_url, two_factor_required, created_at, updated_at, deleted_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(r.get::<Uuid, _>("team_id"))
            .bind(r.get::<String, _>("name"))
            .bind(r.try_get::<Option<String>, _>("access_code").ok().flatten())
            .bind(r.try_get::<Option<String>, _>("logo_url").ok().flatten())
            .bind(r.get::<bool, _>("two_factor_required"))
            .bind(row_dt_or_now(&r, "created_at"))
            .bind(row_opt_dt(&r, "updated_at"))
            .bind(row_opt_dt(&r, "deleted_at"))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "team_user").await? {
        for r in sqlx::query(
            "SELECT team_user_id, team_id, user_id, role, created_at, updated_at FROM team_user ORDER BY team_user_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO team_user (team_user_id, team_id, user_id, role, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(r.get::<Uuid, _>("team_user_id"))
            .bind(r.get::<Uuid, _>("team_id"))
            .bind(r.get::<Uuid, _>("user_id"))
            .bind(r.get::<String, _>("role"))
            .bind(row_dt_or_now(&r, "created_at"))
            .bind(row_opt_dt(&r, "updated_at"))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "website").await? {
        for r in sqlx::query(
            "SELECT website_id, name, domain, reset_at, user_id, team_id, created_by, COALESCE(recorder_enabled, FALSE) AS recorder_enabled, replay_config, created_at, updated_at, deleted_at FROM website ORDER BY website_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO website (website_id, name, domain, reset_at, user_id, team_id, created_by, recorder_enabled, replay_config, created_at, updated_at, deleted_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            )
            .bind(r.get::<Uuid, _>("website_id"))
            .bind(r.get::<String, _>("name"))
            .bind(r.try_get::<Option<String>, _>("domain").ok().flatten())
            .bind(row_opt_dt(&r, "reset_at"))
            .bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten())
            .bind(r.try_get::<Option<Uuid>, _>("team_id").ok().flatten())
            .bind(r.try_get::<Option<Uuid>, _>("created_by").ok().flatten())
            .bind(r.get::<bool, _>("recorder_enabled"))
            .bind(r.try_get::<Option<Value>, _>("replay_config").ok().flatten())
            .bind(row_dt_or_now(&r, "created_at"))
            .bind(row_opt_dt(&r, "updated_at"))
            .bind(row_opt_dt(&r, "deleted_at"))
            .execute(&mut **tx)
            .await?;
        }
    }

    if pg_table_exists(src, "link").await? {
        for r in sqlx::query("SELECT link_id, name, url, slug, user_id, team_id, created_at, updated_at, deleted_at FROM link ORDER BY link_id").fetch_all(src).await? {
            sqlx::query("INSERT INTO link (link_id, name, url, slug, user_id, team_id, created_at, updated_at, deleted_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                .bind(r.get::<Uuid, _>("link_id")).bind(r.get::<String, _>("name")).bind(r.get::<String, _>("url"))
                .bind(r.get::<String, _>("slug")).bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten())
                .bind(r.try_get::<Option<Uuid>, _>("team_id").ok().flatten())
                .bind(row_dt_or_now(&r, "created_at")).bind(row_opt_dt(&r, "updated_at")).bind(row_opt_dt(&r, "deleted_at"))
                .execute(&mut **tx).await?;
        }
    }
    if pg_table_exists(src, "pixel").await? {
        for r in sqlx::query("SELECT pixel_id, name, slug, user_id, team_id, created_at, updated_at, deleted_at FROM pixel ORDER BY pixel_id").fetch_all(src).await? {
            sqlx::query("INSERT INTO pixel (pixel_id, name, slug, user_id, team_id, created_at, updated_at, deleted_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(r.get::<Uuid, _>("pixel_id")).bind(r.get::<String, _>("name")).bind(r.get::<String, _>("slug"))
                .bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten()).bind(r.try_get::<Option<Uuid>, _>("team_id").ok().flatten())
                .bind(row_dt_or_now(&r, "created_at")).bind(row_opt_dt(&r, "updated_at")).bind(row_opt_dt(&r, "deleted_at"))
                .execute(&mut **tx).await?;
        }
    }
    if pg_table_exists(src, "board").await? {
        for r in sqlx::query("SELECT board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at FROM board ORDER BY board_id").fetch_all(src).await? {
            sqlx::query("INSERT INTO board (board_id, type, name, description, parameters, user_id, team_id, created_at, updated_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                .bind(r.get::<Uuid, _>("board_id")).bind(r.get::<String, _>("type")).bind(r.get::<String, _>("name"))
                .bind(r.try_get::<Option<String>, _>("description").ok().flatten().unwrap_or_default()).bind(r.get::<Value, _>("parameters"))
                .bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten()).bind(r.try_get::<Option<Uuid>, _>("team_id").ok().flatten())
                .bind(row_dt_or_now(&r, "created_at")).bind(row_opt_dt(&r, "updated_at"))
                .execute(&mut **tx).await?;
        }
    }
    if pg_table_exists(src, "share").await? {
        for r in sqlx::query(
            "SELECT share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at FROM share ORDER BY share_id",
        )
        .fetch_all(src)
        .await?
        {
            sqlx::query(
                "INSERT INTO share (share_id, entity_id, name, share_type, slug, parameters, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(r.get::<Uuid, _>("share_id"))
            .bind(r.get::<Uuid, _>("entity_id"))
            .bind(r.get::<String, _>("name"))
            .bind(r.get::<i32, _>("share_type"))
            .bind(r.get::<String, _>("slug"))
            .bind(r.get::<Value, _>("parameters"))
            .bind(row_dt_or_now(&r, "created_at"))
            .bind(row_opt_dt(&r, "updated_at"))
            .execute(&mut **tx)
            .await?;
        }
    }
    if pg_table_exists(src, "report").await? {
        for r in sqlx::query("SELECT report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at FROM report ORDER BY report_id").fetch_all(src).await? {
            sqlx::query("INSERT INTO report (report_id, user_id, website_id, type, name, description, parameters, created_at, updated_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                .bind(r.get::<Uuid, _>("report_id")).bind(r.get::<Uuid, _>("user_id")).bind(r.get::<Uuid, _>("website_id"))
                .bind(r.get::<String, _>("type")).bind(r.get::<String, _>("name")).bind(r.try_get::<Option<String>, _>("description").ok().flatten().unwrap_or_default())
                .bind(r.get::<Value, _>("parameters")).bind(row_dt_or_now(&r, "created_at")).bind(row_opt_dt(&r, "updated_at"))
                .execute(&mut **tx).await?;
        }
    }
    if pg_table_exists(src, "annotation").await? {
        for r in sqlx::query("SELECT annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at FROM annotation ORDER BY annotation_id").fetch_all(src).await? {
            sqlx::query("INSERT INTO annotation (annotation_id, website_id, user_id, date, all_day, note, created_at, updated_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(r.get::<Uuid, _>("annotation_id")).bind(r.get::<Uuid, _>("website_id"))
                .bind(r.try_get::<Option<Uuid>, _>("user_id").ok().flatten()).bind(row_dt_or_now(&r, "date"))
                .bind(r.get::<bool, _>("all_day")).bind(r.get::<String, _>("note"))
                .bind(row_dt_or_now(&r, "created_at")).bind(row_opt_dt(&r, "updated_at"))
                .execute(&mut **tx).await?;
        }
    }
    if pg_table_exists(src, "segment").await? {
        for r in sqlx::query("SELECT segment_id, website_id, type, name, parameters, created_at, updated_at FROM segment ORDER BY segment_id").fetch_all(src).await? {
            sqlx::query("INSERT INTO segment (segment_id, website_id, type, name, parameters, created_at, updated_at) VALUES ($1,$2,$3,$4,$5,$6,$7)")
                .bind(r.get::<Uuid, _>("segment_id")).bind(r.get::<Uuid, _>("website_id")).bind(r.get::<String, _>("type"))
                .bind(r.get::<String, _>("name")).bind(r.get::<Value, _>("parameters"))
                .bind(row_dt_or_now(&r, "created_at")).bind(row_opt_dt(&r, "updated_at"))
                .execute(&mut **tx).await?;
        }
    }
    if pg_table_exists(src, "two_factor_auth").await? {
        for r in sqlx::query("SELECT id, user_id, secret, is_enabled, created_at, updated_at FROM two_factor_auth ORDER BY id").fetch_all(src).await? {
            sqlx::query("INSERT INTO two_factor_auth (id, user_id, secret, is_enabled, created_at, updated_at) VALUES ($1,$2,$3,$4,$5,$6)")
                .bind(r.get::<String, _>("id")).bind(r.get::<Uuid, _>("user_id")).bind(r.get::<String, _>("secret"))
                .bind(r.get::<bool, _>("is_enabled")).bind(row_dt_or_now(&r, "created_at")).bind(row_dt_or_now(&r, "updated_at"))
                .execute(&mut **tx).await?;
        }
    }
    if pg_table_exists(src, "two_factor_backup_code").await? {
        for r in sqlx::query("SELECT id, user_id, code_hash, used, created_at FROM two_factor_backup_code ORDER BY id").fetch_all(src).await? {
            sqlx::query("INSERT INTO two_factor_backup_code (id, user_id, code_hash, used, created_at) VALUES ($1,$2,$3,$4,$5)")
                .bind(r.get::<String, _>("id")).bind(r.get::<Uuid, _>("user_id")).bind(r.get::<String, _>("code_hash"))
                .bind(r.get::<bool, _>("used")).bind(row_dt_or_now(&r, "created_at"))
                .execute(&mut **tx).await?;
        }
    }

    if pg_table_exists(src, "session").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query(
                "SELECT session_id, website_id, browser, os, device, screen, language, country::text AS country, region, city, distinct_id, created_at \
                 FROM session ORDER BY session_id LIMIT $1 OFFSET $2",
            )
            .bind(CHUNK_SIZE)
            .bind(offset)
            .fetch_all(src)
            .await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                sqlx::query(
                    "INSERT INTO session (session_id, website_id, browser, os, device, screen, language, country, region, city, distinct_id, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
                )
                .bind(r.get::<Uuid, _>("session_id"))
                .bind(r.get::<Uuid, _>("website_id"))
                .bind(r.try_get::<Option<String>, _>("browser").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("os").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("device").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("screen").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("language").ok().flatten())
                .bind(
                    r.try_get::<Option<String>, _>("country")
                        .ok()
                        .flatten()
                        .map(|s| s.trim().to_string()),
                )
                .bind(r.try_get::<Option<String>, _>("region").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("city").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("distinct_id").ok().flatten())
                .bind(row_dt_or_now(r, "created_at"))
                .execute(&mut **tx)
                .await?;
            }
            offset += rows.len() as i64;
        }
    }

    if pg_table_exists(src, "website_event").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query(
                "SELECT event_id, website_id, session_id, visit_id, created_at, \
                 url_path, url_query, utm_source, utm_medium, utm_campaign, utm_content, utm_term, \
                 referrer_path, referrer_query, referrer_domain, page_title, \
                 gclid, fbclid, msclkid, ttclid, li_fat_id, twclid, \
                 event_type, event_name, tag, hostname, \
                 lcp::float8 AS lcp, inp::float8 AS inp, cls::float8 AS cls, fcp::float8 AS fcp, ttfb::float8 AS ttfb \
                 FROM website_event ORDER BY event_id LIMIT $1 OFFSET $2",
            )
            .bind(CHUNK_SIZE)
            .bind(offset)
            .fetch_all(src)
            .await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                sqlx::query(
                    "INSERT INTO website_event (event_id, website_id, session_id, visit_id, created_at, \
                     url_path, url_query, utm_source, utm_medium, utm_campaign, utm_content, utm_term, \
                     referrer_path, referrer_query, referrer_domain, page_title, \
                     gclid, fbclid, msclkid, ttclid, li_fat_id, twclid, \
                     event_type, event_name, tag, hostname, lcp, inp, cls, fcp, ttfb) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27::float8::numeric(10,1), $28::float8::numeric(10,1), $29::float8::numeric(10,4), $30::float8::numeric(10,1), $31::float8::numeric(10,1))",
                )
                .bind(r.get::<Uuid, _>("event_id"))
                .bind(r.get::<Uuid, _>("website_id"))
                .bind(r.get::<Uuid, _>("session_id"))
                .bind(r.get::<Uuid, _>("visit_id"))
                .bind(row_dt_or_now(r, "created_at"))
                .bind(r.get::<String, _>("url_path"))
                .bind(r.try_get::<Option<String>, _>("url_query").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_source").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_medium").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_campaign").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_content").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("utm_term").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("referrer_path").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("referrer_query").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("referrer_domain").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("page_title").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("gclid").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("fbclid").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("msclkid").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("ttclid").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("li_fat_id").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("twclid").ok().flatten())
                .bind(r.get::<i32, _>("event_type"))
                .bind(r.try_get::<Option<String>, _>("event_name").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("tag").ok().flatten())
                .bind(r.try_get::<Option<String>, _>("hostname").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("lcp").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("inp").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("cls").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("fcp").ok().flatten())
                .bind(r.try_get::<Option<f64>, _>("ttfb").ok().flatten())
                .execute(&mut **tx)
                .await?;
            }
            offset += rows.len() as i64;
        }
    }

    if pg_table_exists(src, "session_link").await? {
        for r in sqlx::query("SELECT website_id, distinct_id, session_id, created_at FROM session_link ORDER BY website_id, distinct_id, session_id").fetch_all(src).await? {
            sqlx::query("INSERT INTO session_link (website_id, distinct_id, session_id, created_at) VALUES ($1,$2,$3,$4)")
                .bind(r.get::<Uuid, _>("website_id")).bind(r.get::<String, _>("distinct_id"))
                .bind(r.get::<Uuid, _>("session_id")).bind(row_dt_or_now(&r, "created_at"))
                .execute(&mut **tx).await?;
        }
    }
    if pg_table_exists(src, "event_data").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query("SELECT event_data_id, website_id, website_event_id, data_key, string_value, number_value::text AS number_value, date_value, data_type, created_at FROM event_data ORDER BY event_data_id LIMIT $1 OFFSET $2")
                .bind(CHUNK_SIZE).bind(offset).fetch_all(src).await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                let num = r
                    .try_get::<Option<String>, _>("number_value")
                    .ok()
                    .flatten()
                    .map(|s| Decimal::from_str(&s))
                    .transpose()
                    .map_err(|e| DbError::Data(format!("invalid event_data decimal: {e}")))?;
                sqlx::query("INSERT INTO event_data (event_data_id, website_id, website_event_id, data_key, string_value, number_value, date_value, data_type, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                    .bind(r.get::<Uuid, _>("event_data_id")).bind(r.get::<Uuid, _>("website_id"))
                    .bind(r.get::<Uuid, _>("website_event_id")).bind(r.get::<String, _>("data_key"))
                    .bind(r.try_get::<Option<String>, _>("string_value").ok().flatten()).bind(num)
                    .bind(row_opt_dt(r, "date_value")).bind(r.get::<i32, _>("data_type")).bind(row_dt_or_now(r, "created_at"))
                    .execute(&mut **tx).await?;
            }
            offset += rows.len() as i64;
        }
    }
    if pg_table_exists(src, "session_data").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query("SELECT session_data_id, website_id, session_id, data_key, string_value, number_value::text AS number_value, date_value, data_type, distinct_id, created_at FROM session_data ORDER BY session_data_id LIMIT $1 OFFSET $2")
                .bind(CHUNK_SIZE).bind(offset).fetch_all(src).await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                let num = r
                    .try_get::<Option<String>, _>("number_value")
                    .ok()
                    .flatten()
                    .map(|s| Decimal::from_str(&s))
                    .transpose()
                    .map_err(|e| DbError::Data(format!("invalid session_data decimal: {e}")))?;
                sqlx::query("INSERT INTO session_data (session_data_id, website_id, session_id, data_key, string_value, number_value, date_value, data_type, distinct_id, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                    .bind(r.get::<Uuid, _>("session_data_id")).bind(r.get::<Uuid, _>("website_id"))
                    .bind(r.get::<Uuid, _>("session_id")).bind(r.get::<String, _>("data_key"))
                    .bind(r.try_get::<Option<String>, _>("string_value").ok().flatten()).bind(num)
                    .bind(row_opt_dt(r, "date_value")).bind(r.get::<i32, _>("data_type"))
                    .bind(r.try_get::<Option<String>, _>("distinct_id").ok().flatten()).bind(row_dt_or_now(r, "created_at"))
                    .execute(&mut **tx).await?;
            }
            offset += rows.len() as i64;
        }
    }
    if pg_table_exists(src, "revenue").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query("SELECT revenue_id, website_id, session_id, event_id, event_name, currency, revenue::text AS revenue, created_at FROM revenue ORDER BY revenue_id LIMIT $1 OFFSET $2")
                .bind(CHUNK_SIZE).bind(offset).fetch_all(src).await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                let rev = r
                    .try_get::<Option<String>, _>("revenue")
                    .ok()
                    .flatten()
                    .map(|s| Decimal::from_str(&s))
                    .transpose()
                    .map_err(|e| DbError::Data(format!("invalid revenue decimal: {e}")))?;
                sqlx::query("INSERT INTO revenue (revenue_id, website_id, session_id, event_id, event_name, currency, revenue, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
                    .bind(r.get::<Uuid, _>("revenue_id")).bind(r.get::<Uuid, _>("website_id"))
                    .bind(r.get::<Uuid, _>("session_id")).bind(r.get::<Uuid, _>("event_id"))
                    .bind(r.get::<String, _>("event_name")).bind(r.get::<String, _>("currency"))
                    .bind(rev).bind(row_dt_or_now(r, "created_at"))
                    .execute(&mut **tx).await?;
            }
            offset += rows.len() as i64;
        }
    }
    if pg_table_exists(src, "error_issue").await? {
        for r in sqlx::query("SELECT issue_id, website_id, fingerprint, grouping_version, title, status, resolved_at, created_at FROM error_issue ORDER BY issue_id").fetch_all(src).await? {
            sqlx::query("INSERT INTO error_issue (issue_id, website_id, fingerprint, grouping_version, title, status, resolved_at, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(r.get::<Uuid, _>("issue_id")).bind(r.get::<Uuid, _>("website_id"))
                .bind(r.get::<String, _>("fingerprint")).bind(r.get::<i32, _>("grouping_version"))
                .bind(r.get::<String, _>("title")).bind(r.get::<String, _>("status"))
                .bind(row_opt_dt(&r, "resolved_at")).bind(row_dt_or_now(&r, "created_at"))
                .execute(&mut **tx).await?;
        }
    }
    if pg_table_exists(src, "error_event").await? {
        let mut offset = 0_i64;
        loop {
            let rows = sqlx::query("SELECT website_id, event_id, issue_id, session_id, visit_id, created_at, received_at, name, message, stack, frames, tags, handled, url_path, release, environment, browser, os, device FROM error_event ORDER BY event_id LIMIT $1 OFFSET $2")
                .bind(CHUNK_SIZE).bind(offset).fetch_all(src).await?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                sqlx::query("INSERT INTO error_event (website_id, event_id, issue_id, session_id, visit_id, created_at, received_at, name, message, stack, frames, tags, handled, url_path, release, environment, browser, os, device) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)")
                    .bind(r.get::<Uuid, _>("website_id")).bind(r.get::<Uuid, _>("event_id"))
                    .bind(r.get::<Uuid, _>("issue_id")).bind(r.get::<Uuid, _>("session_id"))
                    .bind(r.get::<Uuid, _>("visit_id")).bind(row_dt_or_now(r, "created_at"))
                    .bind(row_dt_or_now(r, "received_at")).bind(r.get::<String, _>("name"))
                    .bind(r.get::<String, _>("message")).bind(r.try_get::<Option<String>, _>("stack").ok().flatten())
                    .bind(r.try_get::<Option<Value>, _>("frames").ok().flatten().unwrap_or_else(|| serde_json::json!([])))
                    .bind(r.try_get::<Option<Value>, _>("tags").ok().flatten().unwrap_or_else(|| serde_json::json!({})))
                    .bind(r.get::<bool, _>("handled")).bind(r.try_get::<Option<String>, _>("url_path").ok().flatten())
                    .bind(r.try_get::<Option<String>, _>("release").ok().flatten()).bind(r.try_get::<Option<String>, _>("environment").ok().flatten())
                    .bind(r.try_get::<Option<String>, _>("browser").ok().flatten()).bind(r.try_get::<Option<String>, _>("os").ok().flatten())
                    .bind(r.try_get::<Option<String>, _>("device").ok().flatten())
                    .execute(&mut **tx).await?;
            }
            offset += rows.len() as i64;
        }
    }

    Ok(())
}
