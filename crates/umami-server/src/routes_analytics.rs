use std::collections::HashMap;
use std::io::{Cursor, Write};

use axum::Json;
use axum::extract::{Path, Query, State};
use base64::Engine;
use chrono::{DateTime, Duration, TimeZone, Utc};
use http::HeaderMap;
use serde_json::{Value, json};
use umami_analytics::core_stats::{
    get_active_visitors, get_breakdown, get_list_charts, get_metrics, get_pageview_series,
    get_realtime_data, get_values, get_website_daterange, get_website_stats,
};
use umami_analytics::events_sessions::{
    delete_website_session, get_event_data_by_id, get_event_data_events, get_event_data_fields,
    get_event_data_paged, get_event_data_pivot, get_event_data_properties, get_event_data_series,
    get_event_data_stats, get_event_data_values, get_event_series, get_linked_session_ids,
    get_session_activity, get_session_data_activity_stats, get_session_data_pivot,
    get_session_data_properties, get_session_data_series, get_session_data_values,
    get_session_properties, get_website_event_stats, get_website_events,
    get_website_session_detail, get_website_session_stats, get_website_sessions,
    get_weekly_traffic,
};
use umami_analytics::filters::{
    EVENT_COLUMNS, QueryFilters, SESSION_COLUMNS, filter_db_column, get_compare_date,
    parse_date_ms, parse_pf_filters, validate_timezone,
};
use umami_auth::permissions::{
    can_delete_website, can_view_authenticated_website, can_view_entity, can_view_website,
    can_view_website_section, can_view_website_section_rows,
};
use umami_auth::require_auth;
use umami_core::constants::event_type;
use umami_core::timezone::{TimeUnit, resolve_timezone};
use umami_core::{AppError, AppResult};
use uuid::Uuid;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::AppState;
use crate::extract::require_uuid;

fn err_db(e: umami_db::DbError) -> AppError {
    AppError::internal(e)
}

async fn parse_filters(
    params: &HashMap<String, String>,
    state: &AppState,
    website_id: Option<Uuid>,
    require_date_range: bool,
) -> AppResult<QueryFilters> {
    QueryFilters::from_params(params, &state.db, website_id, require_date_range)
        .await
        .map_err(AppError::bad_request)
}

fn require_tz(params: &HashMap<String, String>) -> AppResult<String> {
    let tz = params
        .get("timezone")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AppError::bad_request("timezone is required"))?;
    validate_timezone(tz).map_err(AppError::bad_request)
}

fn parse_ids_param(params: &HashMap<String, String>) -> AppResult<Vec<Uuid>> {
    let raw = params
        .get("ids")
        .ok_or_else(|| AppError::bad_request("ids is required"))?;
    let parts: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() || parts.len() > 20 {
        return Err(AppError::bad_request("ids must contain 1 to 20 UUIDs"));
    }
    let mut out = Vec::with_capacity(parts.len());
    for p in parts {
        out.push(Uuid::parse_str(p).map_err(|_| AppError::bad_request("Invalid UUID in ids"))?);
    }
    Ok(out)
}

fn charts_window(
    params: &HashMap<String, String>,
) -> AppResult<(DateTime<Utc>, DateTime<Utc>, String)> {
    let timezone = match params.get("timezone").filter(|s| !s.trim().is_empty()) {
        Some(tz) => validate_timezone(tz).map_err(AppError::bad_request)?,
        None => "UTC".to_string(),
    };
    let tz = resolve_timezone(&timezone);
    let now = Utc::now();
    let local = now.with_timezone(&tz);
    let start_default = tz
        .with_ymd_and_hms(
            chrono::Datelike::year(&local),
            chrono::Datelike::month(&local),
            chrono::Datelike::day(&local),
            0,
            0,
            0,
        )
        .single()
        .map(|d| d.with_timezone(&Utc) - Duration::days(6))
        .unwrap_or_else(|| now - Duration::days(7));
    let (s, e) = match (
        params.get("startAt").filter(|s| !s.is_empty()),
        params.get("endAt").filter(|s| !s.is_empty()),
    ) {
        (Some(sr), Some(er)) => (
            parse_date_ms(sr).ok_or_else(|| AppError::bad_request("Invalid startAt"))?,
            parse_date_ms(er).ok_or_else(|| AppError::bad_request("Invalid endAt"))?,
        ),
        _ => (start_default, now),
    };
    if e < s
        || (e.with_timezone(&tz).date_naive() - s.with_timezone(&tz).date_naive()).num_days()
            >= 5000
    {
        return Err(AppError::bad_request("Invalid chart range"));
    }
    Ok((s, e, timezone))
}

fn is_valid_metric_type(t: &str) -> bool {
    t == "channel" || SESSION_COLUMNS.contains(&t) || EVENT_COLUMNS.contains(&t)
}

fn is_valid_values_type(t: &str) -> bool {
    t != "fullPath"
        && t != "channel"
        && (SESSION_COLUMNS.contains(&t)
            || EVENT_COLUMNS.contains(&t)
            || t == "segment"
            || t == "cohort")
}

fn parse_numeric_metric(params: &HashMap<String, String>) -> AppResult<&'static str> {
    match params.get("metric").map(String::as_str).unwrap_or("sum") {
        "sum" => Ok("sum"),
        "avg" => Ok("avg"),
        "count" => Ok("count"),
        other => Err(AppError::bad_request(format!("Invalid metric: {other}"))),
    }
}

fn csv_sanitize_cell(v: &Value) -> String {
    let raw = match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    };
    let sanitized = match raw.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{raw}"),
        _ => raw,
    };
    if sanitized.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", sanitized.replace('"', "\"\""))
    } else {
        sanitized
    }
}

fn rows_to_csv(rows: &[Value]) -> String {
    let Some(first) = rows.first().and_then(Value::as_object) else {
        return "x,y\n".to_string();
    };
    let keys: Vec<String> = first.keys().cloned().collect();
    let mut out = String::new();
    out.push_str(&keys.join(","));
    out.push('\n');
    for r in rows {
        if let Some(obj) = r.as_object() {
            let line: Vec<String> = keys
                .iter()
                .map(|k| csv_sanitize_cell(obj.get(k).unwrap_or(&Value::Null)))
                .collect();
            out.push_str(&line.join(","));
            out.push('\n');
        }
    }
    out
}

// ---- List Charts ----

pub async fn websites_charts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    let ids = parse_ids_param(&params)?;
    let (start, end, timezone) = charts_window(&params)?;
    let mut allowed = Vec::new();
    for id in ids {
        if can_view_authenticated_website(&auth, &state.db, id).await? {
            allowed.push(id);
        }
    }
    let data = get_list_charts(&state.db, &allowed, start, end, &timezone, None)
        .await
        .map_err(err_db)?;
    Ok(Json(json!({ "data": data })))
}

pub async fn links_charts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    let ids = parse_ids_param(&params)?;
    let (start, end, timezone) = charts_window(&params)?;
    let mut allowed = Vec::new();
    for id in ids {
        if can_view_entity(&auth, &state.db, id).await? {
            allowed.push(id);
        }
    }
    let data = get_list_charts(
        &state.db,
        &allowed,
        start,
        end,
        &timezone,
        Some(event_type::LINK_EVENT),
    )
    .await
    .map_err(err_db)?;
    Ok(Json(json!({ "data": data })))
}

pub async fn pixels_charts(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    let ids = parse_ids_param(&params)?;
    let (start, end, timezone) = charts_window(&params)?;
    let mut allowed = Vec::new();
    for id in ids {
        if can_view_entity(&auth, &state.db, id).await? {
            allowed.push(id);
        }
    }
    let data = get_list_charts(
        &state.db,
        &allowed,
        start,
        end,
        &timezone,
        Some(event_type::PIXEL_EVENT),
    )
    .await
    .map_err(err_db)?;
    Ok(Json(json!({ "data": data })))
}

// ---- Core Website Analytics ----

pub async fn website_active(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["overview", "realtime"]).await? {
        return Err(AppError::unauthorized());
    }
    Ok(Json(
        get_active_visitors(&state.db, wid).await.map_err(err_db)?,
    ))
}

pub async fn website_daterange(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    Ok(Json(
        get_website_daterange(&state.db, wid)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["overview", "compare"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let current = get_website_stats(&state.db, wid, &filters)
        .await
        .map_err(err_db)?;
    let (cs, ce) = get_compare_date(
        filters.compare.as_deref().unwrap_or("prev"),
        filters.start_date,
        filters.end_date,
    );
    let comparison = get_website_stats(&state.db, wid, &filters.with_range(cs, ce))
        .await
        .map_err(err_db)?;
    let mut obj = current.as_object().cloned().unwrap_or_default();
    obj.insert("comparison".into(), comparison);
    Ok(Json(Value::Object(obj)))
}

pub async fn website_pageviews(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["overview", "compare"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let pageviews = get_pageview_series(&state.db, wid, &filters, false)
        .await
        .map_err(err_db)?;
    let sessions = get_pageview_series(&state.db, wid, &filters, true)
        .await
        .map_err(err_db)?;

    if let Some(ref cmp) = filters.compare {
        let (cs, ce) = get_compare_date(cmp, filters.start_date, filters.end_date);
        let cf = filters.with_range(cs, ce);
        let cpv = get_pageview_series(&state.db, wid, &cf, false)
            .await
            .map_err(err_db)?;
        let csess = get_pageview_series(&state.db, wid, &cf, true)
            .await
            .map_err(err_db)?;
        return Ok(Json(json!({
            "pageviews": pageviews,
            "sessions": sessions,
            "startDate": filters.start_date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "endDate": filters.end_date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "compare": {
                "pageviews": cpv,
                "sessions": csess,
                "startDate": cs.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "endDate": ce.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            },
        })));
    }
    Ok(Json(json!({
        "pageviews": pageviews,
        "sessions": sessions,
    })))
}

const METRIC_SECTIONS: &[&str] = &[
    "overview",
    "events",
    "sessions",
    "compare",
    "breakdown",
    "utm",
    "attribution",
];

async fn website_metrics_inner(
    state: AppState,
    headers: HeaderMap,
    website_id: String,
    params: HashMap<String, String>,
    expanded: bool,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(
        &auth,
        &state.db,
        wid,
        if expanded {
            &["overview", "compare"]
        } else {
            METRIC_SECTIONS
        },
    )
    .await?
    {
        return Err(AppError::unauthorized());
    }
    let mtype = params
        .get("type")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("type is required"))?;
    if !is_valid_metric_type(mtype) {
        return Err(AppError::bad_request(format!(
            "Invalid metric type: {mtype}"
        )));
    }
    let mut filters = parse_filters(&params, &state, Some(wid), true).await?;
    if let Some(ref s) = filters.search.clone() {
        filters.add_search_filter(mtype, s);
    }
    let limit = filters.limit.unwrap_or(500);
    let offset = filters.offset.unwrap_or(0);
    let rows = get_metrics(&state.db, wid, mtype, &filters, limit, offset, expanded)
        .await
        .map_err(err_db)?;
    Ok(Json(Value::Array(rows)))
}

pub async fn website_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    website_metrics_inner(state, headers, website_id, params, false).await
}

pub async fn website_metrics_expanded(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    website_metrics_inner(state, headers, website_id, params, true).await
}

pub async fn website_values(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, METRIC_SECTIONS).await? {
        return Err(AppError::unauthorized());
    }
    let ptype = params
        .get("type")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("type is required"))?;
    if !is_valid_values_type(ptype) {
        return Err(AppError::bad_request(format!(
            "Invalid values type: {ptype}"
        )));
    }
    if ptype == "distinctId"
        && !can_view_website_section(&auth, &state.db, wid, &["sessions"]).await?
    {
        // Shares that expose the sessions section are permitted; keep simple for share tokens lacking sessions scope
        if auth.share_token.is_none() {
            return Err(AppError::unauthorized());
        }
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    if ptype == "segment" || ptype == "cohort" {
        let segs = state
            .db
            .list_segments(wid, ptype, filters.search.as_deref())
            .await
            .map_err(err_db)?;
        let out: Vec<Value> = segs
            .data
            .into_iter()
            .filter_map(|s| s.get("name").cloned().map(|n| json!({ "value": n })))
            .collect();
        return Ok(Json(Value::Array(out)));
    }
    let rows = get_values(&state.db, wid, ptype, &filters)
        .await
        .map_err(err_db)?;
    Ok(Json(Value::Array(rows)))
}

pub async fn website_breakdown(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["breakdown"]).await? {
        return Err(AppError::unauthorized());
    }
    let raw_fields = params
        .get("fields")
        .ok_or_else(|| AppError::bad_request("fields is required"))?;
    let fields: Vec<String> = if raw_fields.trim_start().starts_with('[') {
        serde_json::from_str::<Vec<String>>(raw_fields)
            .map_err(|_| AppError::bad_request("Invalid fields array"))?
    } else {
        raw_fields
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect()
    };
    if fields.is_empty() {
        return Err(AppError::bad_request("fields must not be empty"));
    }
    for f in &fields {
        if filter_db_column(f).is_none() {
            return Err(AppError::bad_request(format!(
                "Invalid breakdown field: {f}"
            )));
        }
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let limit = filters.limit.unwrap_or(500);
    let offset = filters.offset.unwrap_or(0);
    let rows = get_breakdown(&state.db, wid, &fields, &filters, limit, offset)
        .await
        .map_err(err_db)?;
    Ok(Json(Value::Array(rows)))
}

pub async fn website_export(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let files = [
        ("events.csv", "event"),
        ("pages.csv", "path"),
        ("referrers.csv", "referrer"),
        ("browsers.csv", "browser"),
        ("os.csv", "os"),
        ("devices.csv", "device"),
        ("countries.csv", "country"),
    ];
    let mut buf = Cursor::new(Vec::<u8>::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (fname, dim) in files {
            let rows = get_metrics(&state.db, wid, dim, &filters, 500, 0, false)
                .await
                .map_err(err_db)?;
            let csv = rows_to_csv(&rows);
            zip.start_file(fname, opts).map_err(AppError::internal)?;
            zip.write_all(csv.as_bytes()).map_err(AppError::internal)?;
        }
        zip.finish().map_err(AppError::internal)?;
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(buf.into_inner());
    Ok(Json(json!({ "zip": b64 })))
}

pub async fn realtime(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["realtime"]).await? {
        return Err(AppError::unauthorized());
    }
    let timezone = match params.get("timezone").filter(|s| !s.trim().is_empty()) {
        Some(tz) => validate_timezone(tz).map_err(AppError::bad_request)?,
        None => "UTC".to_string(),
    };
    let unit = match params.get("unit").filter(|s| !s.trim().is_empty()) {
        Some(u) => {
            TimeUnit::parse(u).ok_or_else(|| AppError::bad_request(format!("Invalid unit: {u}")))?
        }
        None => TimeUnit::Minute,
    };
    let end = Utc::now();
    let start = end - Duration::minutes(30);
    let mut qp = params.clone();
    qp.insert("startAt".into(), start.timestamp_millis().to_string());
    qp.insert("endAt".into(), end.timestamp_millis().to_string());
    qp.insert("timezone".into(), timezone);
    qp.insert("unit".into(), unit.as_pg_str().to_string());
    let filters = parse_filters(&qp, &state, Some(wid), true).await?;
    let mut data = get_realtime_data(&state.db, wid, &filters)
        .await
        .map_err(err_db)?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["realtime"]).await? {
        data["events"] = json!([]);
    }
    Ok(Json(data))
}

// ---- Events ----

pub async fn website_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    Ok(Json(
        get_website_events(&state.db, wid, &filters)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_events_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let current = get_website_event_stats(&state.db, wid, &filters)
        .await
        .map_err(err_db)?;
    let (cs, ce) = get_compare_date(
        filters.compare.as_deref().unwrap_or("prev"),
        filters.start_date,
        filters.end_date,
    );
    let comparison = get_website_event_stats(&state.db, wid, &filters.with_range(cs, ce))
        .await
        .map_err(err_db)?;
    let mut obj = current.as_object().cloned().unwrap_or_default();
    obj.insert("comparison".into(), comparison);
    Ok(Json(json!({ "data": Value::Object(obj) })))
}

pub async fn website_events_series(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let _tz = require_tz(&params)?;
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let rows = get_event_series(&state.db, wid, &filters, filters.limit)
        .await
        .map_err(err_db)?;
    Ok(Json(Value::Array(rows)))
}

// ---- Event Data ----

pub async fn website_event_data(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    Ok(Json(
        get_event_data_paged(&state.db, wid, &filters)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_event_data_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, event_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let eid = require_uuid(&event_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    Ok(Json(Value::Array(
        get_event_data_by_id(&state.db, wid, eid)
            .await
            .map_err(err_db)?,
    )))
}

pub async fn website_event_data_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let has_ev = params.get("event").map(|s| !s.is_empty()).unwrap_or(false);
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    Ok(Json(Value::Array(
        get_event_data_events(&state.db, wid, &filters, has_ev)
            .await
            .map_err(err_db)?,
    )))
}

pub async fn website_event_data_fields(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let event_name = params
        .get("eventName")
        .map(String::as_str)
        .filter(|s| !s.is_empty());
    Ok(Json(Value::Array(
        get_event_data_fields(&state.db, wid, &filters, event_name)
            .await
            .map_err(err_db)?,
    )))
}

pub async fn website_event_data_properties(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let prop_name = params
        .get("propertyName")
        .map(String::as_str)
        .filter(|s| !s.is_empty());
    Ok(Json(Value::Array(
        get_event_data_properties(&state.db, wid, &filters, prop_name)
            .await
            .map_err(err_db)?,
    )))
}

pub async fn website_event_data_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    Ok(Json(
        get_event_data_stats(&state.db, wid, &filters)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_event_data_values(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let prop_name = params
        .get("propertyName")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("propertyName is required"))?;
    let event_name = params
        .get("eventName")
        .map(String::as_str)
        .filter(|s| !s.is_empty());
    let dt_filter = match params.get("dataType").filter(|s| !s.is_empty()) {
        Some(s) => Some(
            s.parse::<i32>()
                .map_err(|_| AppError::bad_request("Invalid dataType"))?,
        ),
        None => None,
    };
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    Ok(Json(Value::Array(
        get_event_data_values(&state.db, wid, &filters, event_name, prop_name, dt_filter)
            .await
            .map_err(err_db)?,
    )))
}

// ---- Event Data Pivot ----

pub async fn website_event_data_pivot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let event_name = params
        .get("eventName")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("eventName is required"))?;
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let pfs = parse_pf_filters(&params);
    Ok(Json(
        get_event_data_pivot(&state.db, wid, event_name, &filters, &pfs)
            .await
            .map_err(err_db)?,
    ))
}

async fn event_data_pivot_series_inner(
    state: AppState,
    headers: HeaderMap,
    website_id: String,
    params: HashMap<String, String>,
    kind: &str,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["events"]).await? {
        return Err(AppError::unauthorized());
    }
    let event_name = params
        .get("eventName")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("eventName is required"))?;
    let prop_name = params
        .get("propertyName")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("propertyName is required"))?;
    let metric = if kind == "numeric-series" {
        Some(parse_numeric_metric(&params)?)
    } else {
        None
    };
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let pfs = parse_pf_filters(&params);
    Ok(Json(
        get_event_data_series(
            &state.db, wid, event_name, prop_name, &filters, &pfs, kind, metric,
        )
        .await
        .map_err(err_db)?,
    ))
}

pub async fn edp_array_series(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    event_data_pivot_series_inner(s, h, w, p, "array-series").await
}

pub async fn edp_date_series(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    event_data_pivot_series_inner(s, h, w, p, "date-series").await
}

pub async fn edp_numeric_series(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    event_data_pivot_series_inner(s, h, w, p, "numeric-series").await
}

pub async fn edp_numeric_stats(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    event_data_pivot_series_inner(s, h, w, p, "numeric-stats").await
}

pub async fn edp_property_series(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    event_data_pivot_series_inner(s, h, w, p, "property-series").await
}

// ---- Session Data & Pivot ----

pub async fn website_session_data_pivot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let prop_name = params
        .get("propertyName")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("propertyName is required"))?;
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let pfs = parse_pf_filters(&params);
    Ok(Json(
        get_session_data_pivot(&state.db, wid, prop_name, &filters, &pfs)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_session_data_properties(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let pfs = parse_pf_filters(&params);
    let prop_name = params
        .get("propertyName")
        .map(String::as_str)
        .filter(|s| !s.is_empty());
    Ok(Json(Value::Array(
        get_session_data_properties(&state.db, wid, &filters, &pfs, prop_name)
            .await
            .map_err(err_db)?,
    )))
}

pub async fn website_session_data_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let prop_name = params
        .get("propertyName")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("propertyName is required"))?;
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let pfs = parse_pf_filters(&params);
    Ok(Json(Value::Array(
        get_session_data_activity_stats(&state.db, wid, prop_name, &filters, &pfs)
            .await
            .map_err(err_db)?,
    )))
}

pub async fn website_session_data_values(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let prop_name = params
        .get("propertyName")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("propertyName is required"))?;
    let dt_filter = match params.get("dataType").filter(|s| !s.is_empty()) {
        Some(s) => Some(
            s.parse::<i32>()
                .map_err(|_| AppError::bad_request("Invalid dataType"))?,
        ),
        None => None,
    };
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    Ok(Json(Value::Array(
        get_session_data_values(&state.db, wid, &filters, prop_name, dt_filter)
            .await
            .map_err(err_db)?,
    )))
}

async fn session_data_series_inner(
    state: AppState,
    headers: HeaderMap,
    website_id: String,
    params: HashMap<String, String>,
    kind: &str,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let prop_name = params
        .get("propertyName")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("propertyName is required"))?;
    let metric = if kind == "numeric-series" {
        Some(parse_numeric_metric(&params)?)
    } else {
        None
    };
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let pfs = parse_pf_filters(&params);
    Ok(Json(
        get_session_data_series(&state.db, wid, prop_name, &filters, &pfs, kind, metric)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn sd_array_series(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    session_data_series_inner(s, h, w, p, "array-series").await
}

pub async fn sd_date_series(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    session_data_series_inner(s, h, w, p, "date-series").await
}

pub async fn sd_numeric_series(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    session_data_series_inner(s, h, w, p, "numeric-series").await
}

pub async fn sd_numeric_stats(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    session_data_series_inner(s, h, w, p, "numeric-stats").await
}

pub async fn sd_property_series(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    session_data_series_inner(s, h, w, p, "property-series").await
}

// ---- Sessions ----

pub async fn website_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    Ok(Json(
        get_website_sessions(&state.db, wid, &filters)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_sessions_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    Ok(Json(
        get_website_session_stats(&state.db, wid, &filters)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_sessions_weekly(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["overview", "sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let _tz = require_tz(&params)?;
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    Ok(Json(
        get_weekly_traffic(&state.db, wid, &filters)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_session_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, session_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let sid = require_uuid(&session_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let can_del = can_delete_website(&auth, &state.db, wid).await?;
    let detail = get_website_session_detail(&state.db, wid, sid, can_del)
        .await
        .map_err(err_db)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(detail))
}

pub async fn website_session_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, session_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let sid = require_uuid(&session_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_delete_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let deleted = delete_website_session(&state.db, wid, sid)
        .await
        .map_err(err_db)?;
    if !deleted {
        return Err(AppError::not_found());
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn website_session_activity(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, session_id)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let sid = require_uuid(&session_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let mut sids = vec![sid];
    if let Some(did) = params.get("distinctId").filter(|s| !s.is_empty()) {
        for lid in get_linked_session_ids(&state.db, wid, did)
            .await
            .map_err(err_db)?
        {
            if !sids.contains(&lid) {
                sids.push(lid);
            }
        }
    }
    Ok(Json(Value::Array(
        get_session_activity(&state.db, wid, &sids, &filters)
            .await
            .map_err(err_db)?,
    )))
}

pub async fn website_session_properties(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, session_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let sid = require_uuid(&session_id)?;
    let auth = require_auth(&headers, "/api/analytics", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["sessions"]).await? {
        return Err(AppError::unauthorized());
    }
    Ok(Json(Value::Array(
        get_session_properties(&state.db, wid, sid)
            .await
            .map_err(err_db)?,
    )))
}
