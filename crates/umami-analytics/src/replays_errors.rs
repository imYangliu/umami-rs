use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use umami_core::helpers::new_uuid;
use umami_db::{DbError, DbPools};
use uuid::Uuid;

use crate::filters::QueryFilters;
use crate::sql_exec::{SqlBuilder, query_maps, val_i64};

fn fmt_ts_iso(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .and_then(DateTime::<Utc>::from_timestamp_millis)
            .map(|d| json!(d.to_rfc3339_opts(SecondsFormat::Millis, true)))
            .unwrap_or(Value::Null),
        Some(Value::String(s)) => json!(s),
        _ => Value::Null,
    }
}

fn ts_ms_of(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s)
            .map(|d| d.timestamp_millis())
            .unwrap_or(0),
        _ => 0,
    }
}

fn dt_to_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn ms_to_dt(ms: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_else(Utc::now)
}

// =========================================================================
// REPLAYS
// =========================================================================

pub async fn get_replay_distinct_ids(
    db: &DbPools,
    website_id: Uuid,
    visit_ids: &[String],
) -> Result<HashMap<String, Vec<String>>, DbError> {
    let mut out: HashMap<String, Vec<String>> = visit_ids
        .iter()
        .map(|id| (id.clone(), Vec::new()))
        .collect();
    if visit_ids.is_empty() {
        return Ok(out);
    }
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let mut vph = Vec::with_capacity(visit_ids.len());
    for vid in visit_ids {
        if let Ok(u) = Uuid::parse_str(vid) {
            vph.push(sb.bind_uuid(u));
        }
    }
    if vph.is_empty() {
        return Ok(out);
    }
    let in_list = vph.join(", ");
    let sql = format!(
        "SELECT DISTINCT sr.visit_id AS \"visitId\", \
           COALESCE(sl.distinct_id, s.distinct_id) AS \"distinctId\" \
         FROM session_replay sr \
         INNER JOIN session s ON s.session_id = sr.session_id AND s.website_id = sr.website_id \
         LEFT JOIN session_link sl ON sl.website_id = sr.website_id AND sl.session_id = sr.session_id \
         WHERE sr.website_id = {p_wid} AND sr.visit_id IN ({in_list})"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    for r in rows {
        let vid = r
            .get("visitId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(did) = r
            .get("distinctId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let list = out.entry(vid).or_default();
            if !list.iter().any(|x| x == did) {
                list.push(did.to_string());
            }
        }
    }
    Ok(out)
}

pub async fn get_session_replays(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
    session_id: Option<Uuid>,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let sess_cond = if let Some(sid) = session_id {
        format!("AND sr.session_id = {}", sb.bind_uuid(sid))
    } else {
        String::new()
    };
    let search_cond = if let Some(ref srch) = q.search {
        let a = sb.ilike("s.distinct_id", &format!("%{srch}%"));
        let b = sb.ilike("s.city", &format!("%{srch}%"));
        let c = sb.ilike("s.browser", &format!("%{srch}%"));
        let d = sb.ilike("s.os", &format!("%{srch}%"));
        let e = sb.ilike("s.device", &format!("%{srch}%"));
        format!("AND ({a} OR {b} OR {c} OR {d} OR {e})")
    } else {
        String::new()
    };

    let duration_ms = if sb.is_pg() {
        "EXTRACT(EPOCH FROM MAX(sr.ended_at) - MIN(sr.started_at)) * 1000"
    } else {
        "MAX(sr.ended_at) - MIN(sr.started_at)"
    };
    let minimum = q
        .min_duration
        .unwrap_or_default()
        .checked_mul(1000)
        .ok_or_else(|| DbError::Data("Invalid duration".into()))?;
    let having = if minimum > 0 {
        format!("HAVING {duration_ms} >= {}", sb.bind_i64(minimum))
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT sr.visit_id AS id, sr.session_id AS \"sessionId\", sr.website_id AS \"websiteId\", \
           s.browser, s.os, s.device, s.country, s.city, \
           SUM(sr.event_count) AS \"eventCount\", \
           COUNT(sr.replay_id) AS \"chunkCount\", \
           MIN(sr.started_at) AS \"startedAt\", \
           MAX(sr.ended_at) AS \"endedAt\", \
           MAX(sr.created_at) AS \"createdAt\" \
         FROM session_replay sr \
         INNER JOIN session s ON s.session_id = sr.session_id AND s.website_id = sr.website_id \
         WHERE sr.website_id = {p_wid} AND sr.created_at BETWEEN {p_s} AND {p_e} \
           {sess_cond} {search_cond} \
         GROUP BY sr.visit_id, sr.session_id, sr.website_id, s.browser, s.os, s.device, s.country, s.city \
         {having}"
    );
    let totals = query_maps(
        db,
        &format!("SELECT COUNT(*) AS total FROM ({sql}) grouped"),
        &sb.args,
    )
    .await?;
    let count = totals.first().map_or(0, |r| val_i64(r, "total"));
    let limit = sb.bind_i64(umami_db::crud_util::page_limit(q.page_size));
    let offset = sb.bind_i64(umami_db::crud_util::page_offset(q.page, q.page_size));
    let sql = format!(
        "{sql} ORDER BY MAX(sr.created_at) DESC, sr.visit_id LIMIT {limit} OFFSET {offset}"
    );
    let page_rows: Vec<_> = query_maps(db, &sql, &sb.args)
        .await?
        .into_iter()
        .map(|r| {
            let duration = ts_ms_of(r.get("endedAt"))
                .saturating_sub(ts_ms_of(r.get("startedAt")))
                .max(0);
            (r, duration)
        })
        .collect();
    let visit_ids: Vec<String> = page_rows
        .iter()
        .filter_map(|(r, _)| r.get("id").and_then(Value::as_str).map(String::from))
        .collect();
    let distinct_map = get_replay_distinct_ids(db, website_id, &visit_ids).await?;

    let data: Vec<Value> = page_rows
        .into_iter()
        .map(|(r, duration)| {
            let id = r
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let dids = distinct_map.get(&id).cloned().unwrap_or_default();
            json!({
                "id": id,
                "websiteId": r.get("websiteId").cloned().unwrap_or(Value::Null),
                "sessionId": r.get("sessionId").cloned().unwrap_or(Value::Null),
                "createdAt": fmt_ts_iso(r.get("createdAt")),
                "startedAt": fmt_ts_iso(r.get("startedAt")),
                "endedAt": fmt_ts_iso(r.get("endedAt")),
                "duration": duration,
                "eventCount": val_i64(&r, "eventCount"),
                "chunkCount": val_i64(&r, "chunkCount"),
                "browser": r.get("browser").cloned().unwrap_or(Value::Null),
                "os": r.get("os").cloned().unwrap_or(Value::Null),
                "device": r.get("device").cloned().unwrap_or(Value::Null),
                "country": r.get("country").cloned().unwrap_or(Value::Null),
                "city": r.get("city").cloned().unwrap_or(Value::Null),
                "distinctIds": dids,
            })
        })
        .collect();

    Ok(json!({
        "data": data,
        "count": count,
        "page": q.page,
        "pageSize": q.page_size,
    }))
}

#[derive(Debug, Clone)]
pub struct RawReplayChunk {
    pub session_id: String,
    pub visit_id: String,
    pub chunk_index: i64,
    pub events_blob: Vec<u8>,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
}

pub async fn get_replay_chunks_raw(
    db: &DbPools,
    website_id: Uuid,
    visit_id: Uuid,
    end_at: Option<DateTime<Utc>>,
    end_chunk_index: Option<i64>,
) -> Result<Vec<RawReplayChunk>, DbError> {
    use futures_util::TryStreamExt;
    let mut chunks = Vec::new();
    let mut bytes_left = 64 * 1024 * 1024usize;
    match db {
        DbPools::Sqlite { read_pool, .. } => {
            let mut sql = String::from(
                "SELECT session_id, visit_id, chunk_index, events, started_at, ended_at \
                 FROM session_replay WHERE website_id = ?1 AND visit_id = ?2",
            );
            let mut idx = 3usize;
            if end_at.is_some() {
                sql.push_str(&format!(" AND started_at <= ?{idx}"));
                idx += 1;
            }
            if end_chunk_index.is_some() {
                sql.push_str(&format!(" AND chunk_index <= ?{idx}"));
            }
            sql.push_str(" ORDER BY chunk_index ASC");

            let mut q = sqlx::query(&sql)
                .bind(website_id.to_string())
                .bind(visit_id.to_string());
            if let Some(ea) = end_at {
                q = q.bind(ea.timestamp_millis());
            }
            if let Some(eci) = end_chunk_index {
                q = q.bind(eci);
            }
            let mut rows = q.fetch(read_pool);
            while let Some(r) = rows.try_next().await? {
                let blob: Vec<u8> = r.try_get("events")?;
                bytes_left = bytes_left
                    .checked_sub(blob.len() + std::mem::size_of::<RawReplayChunk>())
                    .ok_or_else(|| DbError::Data("Replay exceeds stored byte limit".into()))?;
                chunks.push(RawReplayChunk {
                    session_id: r.get("session_id"),
                    visit_id: r.get("visit_id"),
                    chunk_index: r.get("chunk_index"),
                    events_blob: blob,
                    started_at: ms_to_dt(r.get("started_at")),
                    ended_at: ms_to_dt(r.get("ended_at")),
                });
            }
            Ok(chunks)
        }
        DbPools::Postgres { pool } => {
            let mut sql = String::from(
                "SELECT session_id, visit_id, chunk_index, events, started_at, ended_at \
                 FROM session_replay WHERE website_id = $1 AND visit_id = $2",
            );
            let mut idx = 3usize;
            if end_at.is_some() {
                sql.push_str(&format!(" AND started_at <= ${idx}"));
                idx += 1;
            }
            if end_chunk_index.is_some() {
                sql.push_str(&format!(" AND chunk_index <= ${idx}"));
            }
            sql.push_str(" ORDER BY chunk_index ASC");

            let mut q = sqlx::query(&sql).bind(website_id).bind(visit_id);
            if let Some(ea) = end_at {
                q = q.bind(ea);
            }
            if let Some(eci) = end_chunk_index {
                q = q.bind(eci);
            }
            let mut rows = q.fetch(pool);
            while let Some(r) = rows.try_next().await? {
                let blob: Vec<u8> = r.try_get("events")?;
                bytes_left = bytes_left
                    .checked_sub(blob.len() + std::mem::size_of::<RawReplayChunk>())
                    .ok_or_else(|| DbError::Data("Replay exceeds stored byte limit".into()))?;
                chunks.push(RawReplayChunk {
                    session_id: r.get::<Uuid, _>("session_id").to_string(),
                    visit_id: r.get::<Uuid, _>("visit_id").to_string(),
                    chunk_index: i64::from(r.get::<i32, _>("chunk_index")),
                    events_blob: blob,
                    started_at: r.get("started_at"),
                    ended_at: r.get("ended_at"),
                });
            }
            Ok(chunks)
        }
    }
}

pub async fn get_saved_replays(
    db: &DbPools,
    website_id: Uuid,
    page: u64,
    page_size: u64,
    search: Option<&str>,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let search_cond = if let Some(s) = search.filter(|x| !x.is_empty()) {
        format!("AND {}", sb.ilike("name", &format!("%{s}%")))
    } else {
        String::new()
    };
    let csql = format!(
        "SELECT COUNT(*) AS cnt FROM session_replay_saved WHERE website_id = {p_wid} {search_cond}"
    );
    let count = query_maps(db, &csql, &sb.args)
        .await?
        .first()
        .map(|r| val_i64(r, "cnt"))
        .unwrap_or(0);
    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(page_size));
    let p_off = sb.bind_i64(umami_db::crud_util::page_offset(page, page_size));
    let sql = format!(
        "SELECT saved_replay_id AS id, website_id AS \"websiteId\", visit_id AS \"visitId\", \
           name, created_at AS \"createdAt\", updated_at AS \"updatedAt\" \
         FROM session_replay_saved \
         WHERE website_id = {p_wid} {search_cond} \
         ORDER BY created_at DESC LIMIT {p_lim} OFFSET {p_off}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let visit_ids: Vec<String> = rows
        .iter()
        .filter_map(|r| r.get("visitId").and_then(Value::as_str).map(String::from))
        .collect();
    let distinct_map = get_replay_distinct_ids(db, website_id, &visit_ids).await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|mut r| {
            let vid = r
                .get("visitId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let ca = fmt_ts_iso(r.get("createdAt"));
            let ua = fmt_ts_iso(r.get("updatedAt"));
            r.insert("createdAt".into(), ca);
            r.insert("updatedAt".into(), ua);
            r.insert(
                "distinctIds".into(),
                json!(distinct_map.get(&vid).cloned().unwrap_or_default()),
            );
            Value::Object(r)
        })
        .collect();
    Ok(json!({
        "data": data,
        "count": count,
        "page": page,
        "pageSize": page_size,
    }))
}

pub async fn is_replay_saved(
    db: &DbPools,
    website_id: Uuid,
    visit_id: Uuid,
) -> Result<bool, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_vid = sb.bind_uuid(visit_id);
    let sql = format!(
        "SELECT 1 AS ok FROM session_replay_saved WHERE website_id = {p_wid} AND visit_id = {p_vid} LIMIT 1"
    );
    Ok(!query_maps(db, &sql, &sb.args).await?.is_empty())
}

pub async fn set_replay_saved(
    db: &DbPools,
    website_id: Uuid,
    visit_id: Uuid,
    is_saved: bool,
    name: &str,
    use_uuidv7: bool,
) -> Result<(), DbError> {
    let now = Utc::now();
    match db {
        DbPools::Sqlite { write_pool, .. } => {
            if is_saved {
                sqlx::query(
                    "INSERT INTO session_replay_saved (saved_replay_id, name, website_id, visit_id, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?)",
                )
                .bind(new_uuid(use_uuidv7).to_string())
                .bind(name)
                .bind(website_id.to_string())
                .bind(visit_id.to_string())
                .bind(now.timestamp_millis())
                .bind(now.timestamp_millis())
                .execute(write_pool)
                .await?;
            } else {
                sqlx::query(
                    "DELETE FROM session_replay_saved WHERE website_id = ? AND visit_id = ?",
                )
                .bind(website_id.to_string())
                .bind(visit_id.to_string())
                .execute(write_pool)
                .await?;
            }
        }
        DbPools::Postgres { pool } => {
            if is_saved {
                sqlx::query(
                    "INSERT INTO session_replay_saved (saved_replay_id, name, website_id, visit_id, created_at, updated_at) \
                     VALUES ($1, $2, $3, $4, $5, $5)",
                )
                .bind(new_uuid(use_uuidv7))
                .bind(name)
                .bind(website_id)
                .bind(visit_id)
                .bind(now)
                .execute(pool)
                .await?;
            } else {
                sqlx::query(
                    "DELETE FROM session_replay_saved WHERE website_id = $1 AND visit_id = $2",
                )
                .bind(website_id)
                .bind(visit_id)
                .execute(pool)
                .await?;
            }
        }
    }
    Ok(())
}

// =========================================================================
// ERROR TRACKING
// =========================================================================

#[derive(Debug, Clone)]
pub struct ErrorQueryParams {
    pub website_id: Uuid,
    pub reset_at: DateTime<Utc>,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub status: Option<String>,
    pub search: Option<String>,
    pub release: Option<String>,
    pub environment: Option<String>,
    pub browser: Option<String>,
    pub url_path: Option<String>,
    pub page: u64,
    pub page_size: u64,
}

fn push_error_where(
    sb: &mut SqlBuilder,
    p: &ErrorQueryParams,
    issue_id: Option<Uuid>,
    exclude_col: Option<&str>,
) -> String {
    let mut conds = Vec::new();
    let p_wid = sb.bind_uuid(p.website_id);
    let p_rst = sb.bind_dt(p.reset_at);
    let p_s = sb.bind_dt(p.start_at);
    let p_e = sb.bind_dt(p.end_at);
    conds.push(format!("e.website_id = {p_wid}"));
    conds.push(format!("e.created_at > {p_rst}"));
    conds.push(format!("e.created_at BETWEEN {p_s} AND {p_e}"));
    for (k, col, val) in [
        ("release", "e.release", p.release.as_deref()),
        ("environment", "e.environment", p.environment.as_deref()),
        ("browser", "e.browser", p.browser.as_deref()),
        ("urlPath", "e.url_path", p.url_path.as_deref()),
    ] {
        if exclude_col == Some(k) {
            continue;
        }
        if let Some(v) = val.filter(|s| !s.is_empty()) {
            conds.push(format!("{col} = {}", sb.bind_str(v)));
        }
    }
    if let Some(s) = p.search.as_ref().filter(|x| !x.is_empty()) {
        let pat = format!("%{}%", s.to_lowercase());
        conds.push(format!(
            "LOWER(e.name || ': ' || e.message) LIKE {}",
            sb.bind_str(pat)
        ));
    }
    if let Some(st) = p.status.as_ref().filter(|x| !x.is_empty()) {
        conds.push(format!("i.status = {}", sb.bind_str(st.as_str())));
    }
    if let Some(iid) = issue_id {
        conds.push(format!("e.issue_id = {}", sb.bind_uuid(iid)));
    }
    conds.join(" AND ")
}

pub async fn get_error_issue(
    db: &DbPools,
    website_id: Uuid,
    issue_id: Uuid,
) -> Result<Option<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_iid = sb.bind_uuid(issue_id);
    let sql = format!(
        "SELECT issue_id AS id, website_id AS \"websiteId\", fingerprint, \
           grouping_version AS \"groupingVersion\", title, status, \
           resolved_at AS \"resolvedAt\", created_at AS \"createdAt\" \
         FROM error_issue WHERE website_id = {p_wid} AND issue_id = {p_iid} LIMIT 1"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows.into_iter().next().map(|mut r| {
        let ra = fmt_ts_iso(r.get("resolvedAt"));
        let ca = fmt_ts_iso(r.get("createdAt"));
        r.insert("resolvedAt".into(), ra);
        r.insert("createdAt".into(), ca);
        Value::Object(r)
    }))
}

pub async fn update_error_issue_status(
    db: &DbPools,
    website_id: Uuid,
    issue_id: Uuid,
    status: &str,
) -> Result<bool, DbError> {
    let resolved_at = if status == "resolved" {
        Some(Utc::now())
    } else {
        None
    };
    match db {
        DbPools::Sqlite { write_pool, .. } => {
            let affected = sqlx::query(
                "UPDATE error_issue SET status = ?, resolved_at = ? WHERE website_id = ? AND issue_id = ?",
            )
            .bind(status)
            .bind(resolved_at.map(|d| d.timestamp_millis()))
            .bind(website_id.to_string())
            .bind(issue_id.to_string())
            .execute(write_pool)
            .await?
            .rows_affected();
            Ok(affected > 0)
        }
        DbPools::Postgres { pool } => {
            let affected = sqlx::query(
                "UPDATE error_issue SET status = $1, resolved_at = $2 WHERE website_id = $3 AND issue_id = $4",
            )
            .bind(status)
            .bind(resolved_at)
            .bind(website_id)
            .bind(issue_id)
            .execute(pool)
            .await?
            .rows_affected();
            Ok(affected > 0)
        }
    }
}

pub async fn get_error_issues(db: &DbPools, p: &ErrorQueryParams) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let where_sql = push_error_where(&mut sb, p, None, None);
    let csql = format!(
        "SELECT COUNT(DISTINCT e.issue_id) AS cnt \
         FROM error_event e \
         INNER JOIN error_issue i ON i.issue_id = e.issue_id AND i.website_id = e.website_id \
         WHERE {where_sql}"
    );
    let count = query_maps(db, &csql, &sb.args)
        .await?
        .first()
        .map(|r| val_i64(r, "cnt"))
        .unwrap_or(0);
    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(p.page_size));
    let p_off = sb.bind_i64(umami_db::crud_util::page_offset(p.page, p.page_size));
    let sql = format!(
        "SELECT i.issue_id AS id, i.website_id AS \"websiteId\", i.fingerprint, \
           i.grouping_version AS \"groupingVersion\", i.title, i.status, \
           i.resolved_at AS \"resolvedAt\", i.created_at AS \"createdAt\", \
           COUNT(*) AS occurrences, COUNT(DISTINCT e.visit_id) AS visits, \
           MIN(e.created_at) AS \"firstSeen\", MAX(e.created_at) AS \"lastSeen\" \
         FROM error_event e \
         INNER JOIN error_issue i ON i.issue_id = e.issue_id AND i.website_id = e.website_id \
         WHERE {where_sql} \
         GROUP BY i.issue_id, i.website_id, i.fingerprint, i.grouping_version, i.title, i.status, i.resolved_at, i.created_at \
         ORDER BY MAX(e.created_at) DESC, i.issue_id ASC \
         LIMIT {p_lim} OFFSET {p_off}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|mut r| {
            let ra = fmt_ts_iso(r.get("resolvedAt"));
            let ca = fmt_ts_iso(r.get("createdAt"));
            let fs = fmt_ts_iso(r.get("firstSeen"));
            let ls = fmt_ts_iso(r.get("lastSeen"));
            r.insert("resolvedAt".into(), ra);
            r.insert("createdAt".into(), ca);
            r.insert("firstSeen".into(), fs);
            r.insert("lastSeen".into(), ls);
            r.insert("occurrences".into(), json!(val_i64(&r, "occurrences")));
            r.insert("visits".into(), json!(val_i64(&r, "visits")));
            Value::Object(r)
        })
        .collect();
    Ok(json!({
        "data": data,
        "count": count,
        "page": p.page,
        "pageSize": p.page_size,
    }))
}

pub async fn get_error_stats(
    db: &DbPools,
    p: &ErrorQueryParams,
    issue_id: Option<Uuid>,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let where_sql = push_error_where(&mut sb, p, issue_id, None);
    let sql = format!(
        "SELECT e.issue_id, e.visit_id, e.created_at \
         FROM error_event e \
         INNER JOIN error_issue i ON i.issue_id = e.issue_id AND i.website_id = e.website_id \
         WHERE {where_sql}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let occurrences = rows.len() as i64;
    let mut visits = std::collections::HashSet::new();
    let mut issues = std::collections::HashSet::new();
    let mut first_ms: Option<i64> = None;
    let mut last_ms: Option<i64> = None;
    let mut by_day: BTreeMap<String, i64> = BTreeMap::new();
    for r in rows {
        let iid = r
            .get("issue_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let vid = r
            .get("visit_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ms = ts_ms_of(r.get("created_at"));
        issues.insert(iid);
        visits.insert(vid);
        first_ms = Some(first_ms.map_or(ms, |f| f.min(ms)));
        last_ms = Some(last_ms.map_or(ms, |l| l.max(ms)));
        if let Some(dt) = DateTime::<Utc>::from_timestamp_millis(ms) {
            *by_day.entry(dt.format("%Y-%m-%d").to_string()).or_insert(0) += 1;
        }
    }
    let series: Vec<Value> = by_day
        .into_iter()
        .map(|(date, occ)| json!({ "date": date, "occurrences": occ }))
        .collect();
    Ok(json!({
        "occurrences": occurrences,
        "visits": visits.len() as i64,
        "issues": issues.len() as i64,
        "firstSeen": first_ms.map(|m| dt_to_iso(ms_to_dt(m))),
        "lastSeen": last_ms.map(|m| dt_to_iso(ms_to_dt(m))),
        "series": series,
    }))
}

pub async fn get_error_values(
    db: &DbPools,
    p: &ErrorQueryParams,
    value_type: &str,
    search_val: Option<&str>,
    issue_id: Option<Uuid>,
) -> Result<Value, DbError> {
    let col = match value_type {
        "release" => "e.release",
        "environment" => "e.environment",
        "browser" => "e.browser",
        "urlPath" => "e.url_path",
        _ => return Ok(json!([])),
    };
    let mut sb = SqlBuilder::new(db.kind());
    let where_sql = push_error_where(&mut sb, p, issue_id, Some(value_type));
    let search_cond = if let Some(sv) = search_val.filter(|x| !x.is_empty()) {
        format!("AND {}", sb.ilike(col, &format!("%{sv}%")))
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT {col} AS value, COUNT(*) AS count \
         FROM error_event e \
         INNER JOIN error_issue i ON i.issue_id = e.issue_id AND i.website_id = e.website_id \
         WHERE {where_sql} AND {col} != '' {search_cond} \
         GROUP BY {col} ORDER BY 2 DESC, 1 ASC LIMIT 100"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(Value::Array(
        rows.into_iter()
            .map(|r| {
                json!({
                    "value": r.get("value").cloned().unwrap_or(Value::Null),
                    "count": val_i64(&r, "count"),
                })
            })
            .collect(),
    ))
}

pub async fn get_error_events(
    db: &DbPools,
    p: &ErrorQueryParams,
    issue_id: Uuid,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let where_sql = push_error_where(&mut sb, p, Some(issue_id), None);
    let csql = format!(
        "SELECT COUNT(*) AS cnt \
         FROM error_event e \
         INNER JOIN error_issue i ON i.issue_id = e.issue_id AND i.website_id = e.website_id \
         WHERE {where_sql}"
    );
    let count = query_maps(db, &csql, &sb.args)
        .await?
        .first()
        .map(|r| val_i64(r, "cnt"))
        .unwrap_or(0);
    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(p.page_size));
    let p_off = sb.bind_i64(umami_db::crud_util::page_offset(p.page, p.page_size));
    let sql = format!(
        "SELECT e.event_id AS id, e.created_at AS \"createdAt\", e.name, e.message, \
           e.handled, e.release, e.environment, e.browser, e.os, e.device, \
           e.url_path AS \"urlPath\", e.session_id AS \"sessionId\", e.visit_id AS \"visitId\" \
         FROM error_event e \
         INNER JOIN error_issue i ON i.issue_id = e.issue_id AND i.website_id = e.website_id \
         WHERE {where_sql} \
         ORDER BY e.created_at DESC, e.event_id ASC \
         LIMIT {p_lim} OFFSET {p_off}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|mut r| {
            let ca = fmt_ts_iso(r.get("createdAt"));
            r.insert("createdAt".into(), ca);
            let h = match r.get("handled") {
                Some(Value::Bool(b)) => *b,
                Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
                _ => false,
            };
            r.insert("handled".into(), json!(h));
            Value::Object(r)
        })
        .collect();
    Ok(json!({
        "data": data,
        "count": count,
        "page": p.page,
        "pageSize": p.page_size,
    }))
}

pub async fn get_error_event_detail(
    db: &DbPools,
    website_id: Uuid,
    issue_id: Uuid,
    event_id: Uuid,
    reset_at: DateTime<Utc>,
) -> Result<Option<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_iid = sb.bind_uuid(issue_id);
    let p_eid = sb.bind_uuid(event_id);
    let p_rst = sb.bind_dt(reset_at);
    let sql = format!(
        "SELECT event_id AS id, created_at AS \"createdAt\", name, message, stack, \
           frames, tags, handled, release, environment, browser, os, device, \
           url_path AS \"urlPath\", session_id AS \"sessionId\", visit_id AS \"visitId\" \
         FROM error_event \
         WHERE website_id = {p_wid} AND issue_id = {p_iid} AND event_id = {p_eid} \
           AND created_at > {p_rst} LIMIT 1"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let Some(mut r) = rows.into_iter().next() else {
        return Ok(None);
    };
    let created_ms = ts_ms_of(r.get("createdAt"));
    let created_dt = ms_to_dt(created_ms);
    let ca = fmt_ts_iso(r.get("createdAt"));
    r.insert("createdAt".into(), ca);
    let h = match r.get("handled") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    };
    r.insert("handled".into(), json!(h));
    for jk in ["frames", "tags"] {
        if let Some(Value::String(s)) = r.get(jk).cloned()
            && let Ok(parsed) = serde_json::from_str::<Value>(&s)
        {
            r.insert(jk.into(), parsed);
        }
    }
    // Check if a session_replay covers this error timestamp
    let sid = r
        .get("sessionId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let vid = r
        .get("visitId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let mut replay_id = Value::Null;
    if let (Some(sid), Some(vid)) = (sid, vid) {
        let mut sb2 = SqlBuilder::new(db.kind());
        let pw = sb2.bind_uuid(website_id);
        let ps = sb2.bind_uuid(sid);
        let pv = sb2.bind_uuid(vid);
        let pt = sb2.bind_dt(created_dt);
        let rsql = format!(
            "SELECT visit_id FROM session_replay \
             WHERE website_id = {pw} AND session_id = {ps} AND visit_id = {pv} \
               AND started_at <= {pt} AND ended_at >= {pt} LIMIT 1"
        );
        if !query_maps(db, &rsql, &sb2.args).await?.is_empty() {
            replay_id = json!(vid.to_string());
        }
    }
    r.insert("replayId".into(), replay_id);
    Ok(Some(Value::Object(r)))
}
