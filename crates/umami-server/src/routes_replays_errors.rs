use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, SecondsFormat, Utc};
use http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use umami_analytics::filters::{QueryFilters, parse_date_ms};
use umami_analytics::replays_errors::{
    ErrorQueryParams, get_error_event_detail, get_error_events, get_error_issue, get_error_issues,
    get_error_stats, get_error_values, get_replay_chunks_raw, get_saved_replays,
    get_session_replays, is_replay_saved, set_replay_saved, update_error_issue_status,
};
use umami_auth::permissions::{can_update_website, can_view_authenticated_website};
use umami_auth::require_auth;
use umami_core::{AppError, AppResult};
use umami_ingest::replay::{decompress_replay_events, restore_replay_fragments};
use uuid::Uuid;

use crate::AppState;
use crate::extract::{AppJson, require_uuid};

const ERROR_STATUSES: &[&str] = &["unresolved", "resolved", "ignored"];
const ERROR_VALUE_TYPES: &[&str] = &["release", "environment", "browser", "urlPath"];

fn err_db(e: umami_db::DbError) -> AppError {
    AppError::internal(e)
}

fn dt_to_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_opt_int(params: &HashMap<String, String>, key: &str) -> Option<i64> {
    params.get(key).and_then(|s| s.trim().parse::<i64>().ok())
}

fn event_timestamp(ev: &Value) -> Option<i64> {
    ev.get("timestamp")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v as i64)
}

// =========================================================================
// REPLAYS (strictly reject share tokens!)
// =========================================================================

pub async fn replays_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/replays",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    if let Some(md_raw) = params.get("minDuration").filter(|s| !s.is_empty()) {
        let md = md_raw
            .parse::<i64>()
            .map_err(|_| AppError::bad_request("Invalid minDuration"))?;
        if md < 0 || md.checked_mul(1000).is_none() {
            return Err(AppError::bad_request("minDuration must be non-negative"));
        }
    }
    let filters = QueryFilters::from_params(&params, &state.db, Some(wid), true)
        .await
        .map_err(AppError::bad_request)?;
    Ok(Json(
        get_session_replays(&state.db, wid, &filters, None)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn session_replays_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, session_id)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let sid = require_uuid(&session_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/sessions/replays",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    if let Some(md_raw) = params.get("minDuration").filter(|s| !s.is_empty()) {
        let md = md_raw
            .parse::<i64>()
            .map_err(|_| AppError::bad_request("Invalid minDuration"))?;
        if md < 0 || md.checked_mul(1000).is_none() {
            return Err(AppError::bad_request("minDuration must be non-negative"));
        }
    }
    let filters = QueryFilters::from_params(&params, &state.db, Some(wid), true)
        .await
        .map_err(AppError::bad_request)?;
    Ok(Json(
        get_session_replays(&state.db, wid, &filters, Some(sid))
            .await
            .map_err(err_db)?,
    ))
}

pub async fn replay_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, replay_id)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let vid = require_uuid(&replay_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/replays",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let until = parse_opt_int(&params, "until");
    let end_chunk_index = params
        .get("chunkIndex")
        .map(|value| {
            value
                .parse::<i32>()
                .ok()
                .filter(|n| *n >= 0)
                .map(i64::from)
                .ok_or_else(|| AppError::bad_request("Invalid chunkIndex"))
        })
        .transpose()?;
    let end_event_index = parse_opt_int(&params, "eventIndex");
    let end_at = until.and_then(DateTime::<Utc>::from_timestamp_millis);

    let chunks = get_replay_chunks_raw(&state.db, wid, vid, end_at, end_chunk_index)
        .await
        .map_err(err_db)?;
    if chunks.is_empty() {
        return Ok(Json(json!({
            "sessionId": null,
            "events": [],
            "startedAt": null,
            "endedAt": null,
            "eventCount": 0,
            "chunkCount": 0,
        })));
    }

    let mut events = Vec::new();
    let mut is_sorted = true;
    let mut last_ts = i64::MIN;
    let mut remaining = umami_ingest::replay::MAX_RECORDING_BYTES;
    for chunk in &chunks {
        if let Some(eci) = end_chunk_index
            && chunk.chunk_index > eci
        {
            continue;
        }
        let decoded = decompress_replay_events(&chunk.events_blob, &mut remaining)
            .map_err(AppError::internal)?;
        for (ev_idx, ev) in decoded.into_iter().enumerate() {
            if Some(chunk.chunk_index) == end_chunk_index
                && let Some(eei) = end_event_index
                && (ev_idx as i64) > eei
            {
                continue;
            }
            let ts = event_timestamp(&ev);
            if let (Some(u), Some(t)) = (until, ts)
                && t > u
            {
                continue;
            }
            if let Some(t) = ts {
                if t < last_ts {
                    is_sorted = false;
                } else {
                    last_ts = t;
                }
            }
            events.push(ev);
        }
    }
    if !is_sorted {
        events.sort_by_key(|ev| event_timestamp(ev).unwrap_or(0));
    }
    let all_events = restore_replay_fragments(events);
    let session_id = chunks[0].session_id.clone();
    let started_at = dt_to_iso(chunks[0].started_at);
    let ended_at = dt_to_iso(chunks.last().unwrap().ended_at);

    Ok(Json(json!({
        "sessionId": session_id,
        "events": all_events,
        "startedAt": started_at,
        "endedAt": ended_at,
        "eventCount": all_events.len(),
        "chunkCount": chunks.len(),
    })))
}

pub async fn replays_saved_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/replays/saved",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let page = params
        .get("page")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(1)
        .max(1);
    let page_size = params
        .get("pageSize")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(20)
        .clamp(1, 200);
    let search = params.get("search").map(String::as_str);
    Ok(Json(
        get_saved_replays(&state.db, wid, page, page_size, search)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn replay_saved_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, replay_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let vid = require_uuid(&replay_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/replays/saved",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let saved = is_replay_saved(&state.db, wid, vid).await.map_err(err_db)?;
    Ok(Json(json!({ "isSaved": saved })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveReplayBody {
    pub is_saved: bool,
    pub name: Option<String>,
}

pub async fn replay_saved_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, replay_id)): Path<(String, String)>,
    AppJson(body): AppJson<SaveReplayBody>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let vid = require_uuid(&replay_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/replays/saved",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let name = body.name.as_deref().unwrap_or("");
    if name.len() > 100 {
        return Err(AppError::bad_request("name must be at most 100 characters"));
    }
    set_replay_saved(
        &state.db,
        wid,
        vid,
        body.is_saved,
        name,
        state.config.use_uuidv7,
    )
    .await
    .map_err(err_db)?;
    Ok(Json(json!({ "ok": true })))
}

// =========================================================================
// ERROR TRACKING
// =========================================================================

async fn build_error_params(
    state: &AppState,
    wid: Uuid,
    reset_at: DateTime<Utc>,
    params: &HashMap<String, String>,
) -> AppResult<ErrorQueryParams> {
    let start_raw = params
        .get("startAt")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("startAt is required"))?;
    let end_raw = params
        .get("endAt")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("endAt is required"))?;
    let start_at =
        parse_date_ms(start_raw).ok_or_else(|| AppError::bad_request("Invalid startAt"))?;
    let end_at = parse_date_ms(end_raw).ok_or_else(|| AppError::bad_request("Invalid endAt"))?;
    if end_at < start_at {
        return Err(AppError::bad_request("endAt must follow startAt"));
    }
    if let Some(st) = params.get("status").filter(|s| !s.is_empty())
        && !ERROR_STATUSES.contains(&st.as_str())
    {
        return Err(AppError::bad_request("Invalid error status"));
    }
    let page = params
        .get("page")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(1)
        .clamp(1, 10000);
    let page_size = params
        .get("pageSize")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(25)
        .clamp(1, 100);
    let _ = state;
    Ok(ErrorQueryParams {
        website_id: wid,
        reset_at,
        start_at,
        end_at,
        status: params.get("status").cloned().filter(|s| !s.is_empty()),
        search: params.get("search").cloned().filter(|s| !s.is_empty()),
        release: params.get("release").cloned().filter(|s| !s.is_empty()),
        environment: params.get("environment").cloned().filter(|s| !s.is_empty()),
        browser: params.get("browser").cloned().filter(|s| !s.is_empty()),
        url_path: params.get("urlPath").cloned().filter(|s| !s.is_empty()),
        page,
        page_size,
    })
}

async fn website_reset_at(state: &AppState, wid: Uuid) -> AppResult<DateTime<Utc>> {
    let ws = state
        .db
        .get_website(wid)
        .await
        .map_err(err_db)?
        .filter(|w| w.deleted_at.is_none())
        .ok_or_else(AppError::not_found)?;
    Ok(ws
        .reset_at
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp_millis(0).unwrap()))
}

pub async fn errors_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/errors",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let reset_at = website_reset_at(&state, wid).await?;
    let ep = build_error_params(&state, wid, reset_at, &params).await?;
    Ok(Json(
        get_error_issues(&state.db, &ep).await.map_err(err_db)?,
    ))
}

pub async fn errors_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/errors/stats",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let reset_at = website_reset_at(&state, wid).await?;
    let ep = build_error_params(&state, wid, reset_at, &params).await?;
    Ok(Json(
        get_error_stats(&state.db, &ep, None)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn errors_values(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/errors/values",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let vtype = params
        .get("type")
        .map(String::as_str)
        .filter(|t| ERROR_VALUE_TYPES.contains(t))
        .ok_or_else(|| AppError::bad_request("Invalid error values type"))?;
    let reset_at = website_reset_at(&state, wid).await?;
    let ep = build_error_params(&state, wid, reset_at, &params).await?;
    let sval = params.get("value").map(String::as_str);
    Ok(Json(
        get_error_values(&state.db, &ep, vtype, sval, None)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn error_issue_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, issue_id)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let iid = require_uuid(&issue_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/errors",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let reset_at = website_reset_at(&state, wid).await?;
    let issue = get_error_issue(&state.db, wid, iid)
        .await
        .map_err(err_db)?
        .ok_or_else(AppError::not_found)?;
    let ep = build_error_params(&state, wid, reset_at, &params).await?;
    let stats = get_error_stats(&state.db, &ep, Some(iid))
        .await
        .map_err(err_db)?;
    let can_update = can_update_website(&auth, &state.db, wid).await?;
    let mut obj = issue.as_object().cloned().unwrap_or_default();
    if let Some(st_obj) = stats.as_object() {
        for (k, v) in st_obj {
            obj.insert(k.clone(), v.clone());
        }
    }
    obj.insert("canUpdate".into(), json!(can_update));
    Ok(Json(Value::Object(obj)))
}

#[derive(Debug, Deserialize)]
pub struct UpdateErrorStatusBody {
    pub status: String,
}

pub async fn error_issue_patch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, issue_id)): Path<(String, String)>,
    AppJson(body): AppJson<UpdateErrorStatusBody>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let iid = require_uuid(&issue_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/errors",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    if !ERROR_STATUSES.contains(&body.status.as_str()) {
        return Err(AppError::bad_request("Invalid error status"));
    }
    let _ = website_reset_at(&state, wid).await?;
    let updated = update_error_issue_status(&state.db, wid, iid, &body.status)
        .await
        .map_err(err_db)?;
    if !updated {
        return Err(AppError::not_found());
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn error_issue_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, issue_id)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let iid = require_uuid(&issue_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/errors",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let reset_at = website_reset_at(&state, wid).await?;
    let _ = get_error_issue(&state.db, wid, iid)
        .await
        .map_err(err_db)?
        .ok_or_else(AppError::not_found)?;
    let ep = build_error_params(&state, wid, reset_at, &params).await?;
    Ok(Json(
        get_error_events(&state.db, &ep, iid)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn error_issue_event_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, issue_id, event_id)): Path<(String, String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let iid = require_uuid(&issue_id)?;
    let eid = require_uuid(&event_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/errors",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let reset_at = website_reset_at(&state, wid).await?;
    let detail = get_error_event_detail(&state.db, wid, iid, eid, reset_at)
        .await
        .map_err(err_db)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(detail))
}

pub async fn error_issue_values(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((website_id, issue_id)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let iid = require_uuid(&issue_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/errors",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let vtype = params
        .get("type")
        .map(String::as_str)
        .filter(|t| ERROR_VALUE_TYPES.contains(t))
        .ok_or_else(|| AppError::bad_request("Invalid error values type"))?;
    let reset_at = website_reset_at(&state, wid).await?;
    let _ = get_error_issue(&state.db, wid, iid)
        .await
        .map_err(err_db)?
        .ok_or_else(AppError::not_found)?;
    let ep = build_error_params(&state, wid, reset_at, &params).await?;
    let sval = params.get("value").map(String::as_str);
    Ok(Json(
        get_error_values(&state.db, &ep, vtype, sval, Some(iid))
            .await
            .map_err(err_db)?,
    ))
}
