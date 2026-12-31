use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use umami_analytics::core_stats::get_breakdown;
use umami_analytics::filters::{QueryFilters, filter_db_column, get_compare_date, parse_date_ms};
use umami_analytics::reports::{
    get_attribution, get_funnel, get_funnel_breakdown, get_funnel_chart, get_funnel_times,
    get_goal, get_goal_breakdown, get_goal_chart, get_goal_summary, get_heatmap, get_journey,
    get_performance_chart, get_performance_metrics, get_performance_stats, get_retention,
    get_revenue_chart, get_revenue_metrics, get_revenue_sessions, get_revenue_stats,
    get_utm_column, parse_funnel_steps,
};
use umami_auth::permissions::{
    can_update_website, can_view_authenticated_website, can_view_website_section,
    can_view_website_section_rows,
};
use umami_auth::require_auth;
use umami_core::helpers::new_uuid;
use umami_core::{AppError, AppResult};
use umami_db::crud_util::ListQuery;
use uuid::Uuid;

use crate::AppState;
use crate::extract::{AppJson, AppQuery, PagingQuery, require_uuid};

const VALID_REPORT_TYPES: &[&str] = &[
    "funnel",
    "goal",
    "retention",
    "journey",
    "utm",
    "revenue",
    "attribution",
    "breakdown",
    "heatmap",
    "performance",
];

const VALID_PERF_METRICS: &[&str] = &["lcp", "inp", "cls", "fcp", "ttfb"];
const VALID_UTM_COLS: &[&str] = &[
    "utm_source",
    "utm_medium",
    "utm_campaign",
    "utm_term",
    "utm_content",
];
const VALID_REVENUE_METRICS: &[&str] = &["country", "region", "referrer", "channel"];

fn err_db(e: umami_db::DbError) -> AppError {
    AppError::internal(e)
}

fn validate_report_type(t: &str) -> AppResult<&str> {
    if VALID_REPORT_TYPES.contains(&t) {
        Ok(t)
    } else {
        Err(AppError::bad_request(format!("Invalid report type: {t}")))
    }
}

fn validate_perf_metric(m: Option<&str>) -> AppResult<&str> {
    let metric = m.filter(|s| !s.is_empty()).unwrap_or("lcp");
    if VALID_PERF_METRICS.contains(&metric) {
        Ok(metric)
    } else {
        Err(AppError::bad_request(format!(
            "Invalid performance metric: {metric}"
        )))
    }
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

fn json_to_str_map(v: Option<&Value>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(obj) = v.and_then(Value::as_object) else {
        return map;
    };
    for (k, val) in obj {
        match val {
            Value::Null => {}
            Value::String(s) => {
                map.insert(k.clone(), s.clone());
            }
            Value::Number(n) => {
                map.insert(k.clone(), n.to_string());
            }
            Value::Bool(b) => {
                map.insert(k.clone(), b.to_string());
            }
            other => {
                map.insert(k.clone(), other.to_string());
            }
        }
    }
    map
}

/// Build `QueryFilters` from a legacy `POST /api/reports/{type}` body `{ filters, parameters }`.
async fn filters_from_legacy(
    state: &AppState,
    website_id: Uuid,
    filters_val: &Value,
    params_val: &Value,
) -> AppResult<QueryFilters> {
    let mut map = json_to_str_map(Some(filters_val));
    if !map.contains_key("startAt")
        && let Some(sd) = params_val.get("startDate").and_then(Value::as_str)
        && let Some(dt) = parse_date_ms(sd)
    {
        map.insert("startAt".into(), dt.timestamp_millis().to_string());
    }
    if !map.contains_key("endAt")
        && let Some(ed) = params_val.get("endDate").and_then(Value::as_str)
        && let Some(dt) = parse_date_ms(ed)
    {
        map.insert("endAt".into(), dt.timestamp_millis().to_string());
    }
    if !map.contains_key("timezone")
        && let Some(tz) = params_val.get("timezone").and_then(Value::as_str)
    {
        map.insert("timezone".into(), tz.to_string());
    }
    if !map.contains_key("unit")
        && let Some(u) = params_val.get("unit").and_then(Value::as_str)
    {
        map.insert("unit".into(), u.to_string());
    }
    parse_filters(&map, state, Some(website_id), true).await
}

fn paging_to_list_query(pq: &PagingQuery) -> ListQuery {
    ListQuery {
        page: pq.page.unwrap_or(1).max(1),
        page_size: pq.page_size.unwrap_or(20).clamp(1, 200),
        search: pq.search.clone().filter(|s| !s.is_empty()),
        order_by: pq.order_by.clone().filter(|s| !s.is_empty()),
        sort_descending: pq.sort_descending.unwrap_or(false),
    }
}

fn page_result_to_json(pr: umami_db::crud_util::PageResult<Value>) -> Value {
    json!({
        "data": pr.data,
        "count": pr.count,
        "page": pr.page,
        "pageSize": pr.page_size,
    })
}

// =========================================================================
// SAVED REPORTS CRUD (/api/reports, /api/reports/{id}, /api/websites/{id}/reports)
// =========================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportsListQuery {
    pub website_id: Option<String>,
    #[serde(rename = "type")]
    pub report_type: Option<String>,
    #[serde(flatten)]
    pub paging: PagingQuery,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateReportBody {
    pub website_id: String,
    #[serde(rename = "type")]
    pub report_type: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub parameters: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReportBody {
    #[allow(dead_code)]
    pub website_id: Option<String>,
    #[serde(rename = "type")]
    #[allow(dead_code)]
    pub report_type: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub parameters: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTypedReportBody {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub parameters: Value,
}

pub async fn list_reports(
    State(state): State<AppState>,
    headers: HeaderMap,
    AppQuery(q): AppQuery<ReportsListQuery>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, "/api/reports", &state.config, &state.db, false).await?;
    let wid_str = q
        .website_id
        .as_deref()
        .ok_or_else(|| AppError::bad_request("websiteId is required"))?;
    let wid = require_uuid(wid_str)?;
    if let Some(ref rt) = q.report_type {
        validate_report_type(rt)?;
    }
    // Share tokens can only list a single section (type must be provided)
    if q.report_type.is_none() {
        if !can_view_authenticated_website(&auth, &state.db, wid).await? {
            return Err(AppError::unauthorized());
        }
    } else if !can_view_website_section(
        &auth,
        &state.db,
        wid,
        report_sections(q.report_type.as_deref().unwrap_or_default()),
    )
    .await?
    {
        return Err(AppError::unauthorized());
    }
    let lq = paging_to_list_query(&q.paging);
    let res = state
        .db
        .list_reports(Some(wid), q.report_type.as_deref(), &lq)
        .await
        .map_err(err_db)?;
    Ok(Json(page_result_to_json(res)))
}

pub async fn website_list_reports(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(website_id): Path<String>,
    AppQuery(q): AppQuery<ReportsListQuery>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(
        &headers,
        "/api/websites/reports",
        &state.config,
        &state.db,
        false,
    )
    .await?;
    if let Some(ref rt) = q.report_type {
        validate_report_type(rt)?;
    }
    if !can_view_website_section(
        &auth,
        &state.db,
        wid,
        report_sections(q.report_type.as_deref().unwrap_or_default()),
    )
    .await?
    {
        return Err(AppError::unauthorized());
    }
    let lq = paging_to_list_query(&q.paging);
    let res = state
        .db
        .list_reports(Some(wid), q.report_type.as_deref(), &lq)
        .await
        .map_err(err_db)?;
    Ok(Json(page_result_to_json(res)))
}

pub async fn create_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    AppJson(body): AppJson<CreateReportBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, "/api/reports", &state.config, &state.db, false).await?;
    let user = auth.user.as_ref().ok_or_else(AppError::unauthorized)?;
    let wid = require_uuid(&body.website_id)?;
    let rt = validate_report_type(&body.report_type)?;
    if body.name.trim().is_empty() || body.name.len() > 200 {
        return Err(AppError::bad_request("name must be 1..=200 characters"));
    }
    if !body.parameters.is_object() {
        return Err(AppError::bad_request("parameters must be an object"));
    }
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let id = new_uuid(state.config.use_uuidv7);
    let created = state
        .db
        .create_report(
            id,
            user.id,
            wid,
            rt,
            body.name.trim(),
            body.description.as_deref().unwrap_or(""),
            &body.parameters,
        )
        .await
        .map_err(err_db)?;
    Ok(Json(created))
}

pub async fn get_report_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(report_id): Path<String>,
) -> AppResult<Json<Value>> {
    let rid = require_uuid(&report_id)?;
    let auth = require_auth(&headers, "/api/reports", &state.config, &state.db, false).await?;
    let Some(rep) = state.db.get_report(rid).await.map_err(err_db)? else {
        return Err(AppError::not_found());
    };
    let wid = rep["websiteId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(AppError::not_found)?;
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    Ok(Json(rep))
}

pub async fn update_report_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(report_id): Path<String>,
    AppJson(body): AppJson<UpdateReportBody>,
) -> AppResult<Json<Value>> {
    let rid = require_uuid(&report_id)?;
    let auth = require_auth(&headers, "/api/reports", &state.config, &state.db, false).await?;
    // Validate required fields matching legacy POST /api/reports/{reportId}
    let name = body
        .name
        .as_deref()
        .filter(|s| !s.trim().is_empty() && s.len() <= 200)
        .ok_or_else(|| AppError::bad_request("name is required (1..=200 chars)"))?;
    let Some(params_val) = body.parameters.as_ref().filter(|v| v.is_object()) else {
        return Err(AppError::bad_request("parameters object is required"));
    };
    let Some(existing) = state.db.get_report(rid).await.map_err(err_db)? else {
        return Err(AppError::not_found());
    };
    let wid = existing["websiteId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(AppError::not_found)?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let updated = state
        .db
        .update_report(
            rid,
            Some(name.trim()),
            body.description.as_deref(),
            Some(params_val),
        )
        .await
        .map_err(err_db)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated))
}

pub async fn delete_report_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(report_id): Path<String>,
) -> AppResult<Json<Value>> {
    let rid = require_uuid(&report_id)?;
    let auth = require_auth(&headers, "/api/reports", &state.config, &state.db, false).await?;
    let Some(existing) = state.db.get_report(rid).await.map_err(err_db)? else {
        return Err(AppError::not_found());
    };
    let wid = existing["websiteId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(AppError::not_found)?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    state.db.delete_report(rid).await.map_err(err_db)?;
    Ok(Json(json!({ "ok": true })))
}

// =========================================================================
// FUNNELS & GOALS SCOPED CRUD (/api/websites/{websiteId}/{funnels,goals}...)
// =========================================================================

async fn list_typed_reports(
    state: AppState,
    headers: HeaderMap,
    website_id: String,
    pq: PagingQuery,
    rtype: &str,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, report_sections(rtype)).await? {
        return Err(AppError::unauthorized());
    }
    let res = state
        .db
        .list_reports(Some(wid), Some(rtype), &paging_to_list_query(&pq))
        .await
        .map_err(err_db)?;
    Ok(Json(page_result_to_json(res)))
}

async fn create_typed_report(
    state: AppState,
    headers: HeaderMap,
    website_id: String,
    body: CreateTypedReportBody,
    rtype: &str,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&website_id)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    let user = auth.user.as_ref().ok_or_else(AppError::unauthorized)?;
    if body.name.trim().is_empty() || body.name.len() > 200 {
        return Err(AppError::bad_request("name must be 1..=200 characters"));
    }
    if !body.parameters.is_object() {
        return Err(AppError::bad_request("parameters must be an object"));
    }
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    if rtype == "funnel" {
        validate_funnel_parameters(&body.parameters)?;
    }
    let id = new_uuid(state.config.use_uuidv7);
    let created = state
        .db
        .create_report(
            id,
            user.id,
            wid,
            rtype,
            body.name.trim(),
            body.description.as_deref().unwrap_or(""),
            &body.parameters,
        )
        .await
        .map_err(err_db)?;
    Ok(Json(created))
}

async fn get_scoped_report(
    state: &AppState,
    wid: Uuid,
    rid: Uuid,
    rtype: &str,
) -> AppResult<Value> {
    let Some(rep) = state.db.get_report(rid).await.map_err(err_db)? else {
        return Err(AppError::not_found());
    };
    if rep["websiteId"].as_str() != Some(&wid.to_string()) || rep["type"].as_str() != Some(rtype) {
        return Err(AppError::not_found());
    }
    Ok(rep)
}

pub async fn funnels_list(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    list_typed_reports(s, h, w, q, "funnel").await
}

pub async fn funnels_create(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    AppJson(b): AppJson<CreateTypedReportBody>,
) -> AppResult<Json<Value>> {
    create_typed_report(s, h, w, b, "funnel").await
}

pub async fn funnel_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((w, id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let rid = require_uuid(&id)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["funnels"]).await? {
        return Err(AppError::unauthorized());
    }
    Ok(Json(get_scoped_report(&state, wid, rid, "funnel").await?))
}

pub async fn funnel_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    AppJson(body): AppJson<UpdateReportBody>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let rid = require_uuid(&id)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let _ = get_scoped_report(&state, wid, rid, "funnel").await?;
    if let Some(parameters) = &body.parameters {
        validate_funnel_parameters(parameters)?;
    }
    // Ignore body.websiteId / body.type to keep report strictly scoped
    let updated = state
        .db
        .update_report(
            rid,
            body.name.as_deref().map(str::trim),
            body.description.as_deref(),
            body.parameters.as_ref(),
        )
        .await
        .map_err(err_db)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated))
}

pub async fn funnel_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((w, id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let rid = require_uuid(&id)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let _ = get_scoped_report(&state, wid, rid, "funnel").await?;
    state.db.delete_report(rid).await.map_err(err_db)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn goals_list(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    list_typed_reports(s, h, w, q, "goal").await
}

pub async fn goals_create(
    State(s): State<AppState>,
    h: HeaderMap,
    Path(w): Path<String>,
    AppJson(b): AppJson<CreateTypedReportBody>,
) -> AppResult<Json<Value>> {
    create_typed_report(s, h, w, b, "goal").await
}

pub async fn goal_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((w, id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let rid = require_uuid(&id)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["goals"]).await? {
        return Err(AppError::unauthorized());
    }
    Ok(Json(get_scoped_report(&state, wid, rid, "goal").await?))
}

pub async fn goal_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    AppJson(body): AppJson<UpdateReportBody>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let rid = require_uuid(&id)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let _ = get_scoped_report(&state, wid, rid, "goal").await?;
    let updated = state
        .db
        .update_report(
            rid,
            body.name.as_deref().map(str::trim),
            body.description.as_deref(),
            body.parameters.as_ref(),
        )
        .await
        .map_err(err_db)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated))
}

pub async fn goal_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((w, id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let rid = require_uuid(&id)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let _ = get_scoped_report(&state, wid, rid, "goal").await?;
    state.db.delete_report(rid).await.map_err(err_db)?;
    Ok(Json(json!({ "ok": true })))
}

// =========================================================================
// FUNNEL & GOAL CALCULATIONS (v3 GET routes)
// =========================================================================

pub async fn funnel_stats_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["funnels"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let steps_raw: Value = params
        .get("steps")
        .ok_or_else(|| AppError::bad_request("steps is required"))
        .and_then(|s| {
            serde_json::from_str(s).map_err(|_| AppError::bad_request("Invalid steps JSON"))
        })?;
    let steps = parse_funnel_steps(&steps_raw).map_err(AppError::bad_request)?;
    let window = funnel_window(params.get("window").map(String::as_str))?;
    let strict = params
        .get("strict")
        .map(|s| s == "true" || s == "1")
        .unwrap_or(false);
    Ok(Json(
        get_funnel(&state.db, wid, &steps, window, strict, &filters)
            .await
            .map_err(err_db)?,
    ))
}

async fn saved_funnel_ctx(
    state: &AppState,
    headers: &HeaderMap,
    w: &str,
    id: &str,
    params: &HashMap<String, String>,
) -> AppResult<(
    Uuid,
    Vec<umami_analytics::reports::FunnelStepDef>,
    i64,
    bool,
    QueryFilters,
)> {
    let wid = require_uuid(w)?;
    let rid = require_uuid(id)?;
    let auth = require_auth(headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["funnels"]).await? {
        return Err(AppError::unauthorized());
    }
    let rep = get_scoped_report(state, wid, rid, "funnel").await?;
    let p = &rep["parameters"];
    let steps = parse_funnel_steps(&p["steps"]).map_err(AppError::bad_request)?;
    let window = funnel_window(p.get("window").map(Value::to_string).as_deref())?;
    let strict = p.get("strict").and_then(Value::as_bool).unwrap_or(false);
    let filters = parse_filters(params, state, Some(wid), true).await?;
    Ok((wid, steps, window, strict, filters))
}

pub async fn funnel_saved_stats(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let (wid, steps, win, strict, f) = saved_funnel_ctx(&s, &h, &w, &id, &p).await?;
    Ok(Json(
        get_funnel(&s.db, wid, &steps, win, strict, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn funnel_saved_chart(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let (wid, steps, win, strict, f) = saved_funnel_ctx(&s, &h, &w, &id, &p).await?;
    Ok(Json(
        get_funnel_chart(&s.db, wid, &steps, win, strict, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn funnel_saved_times(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let (wid, steps, win, strict, f) = saved_funnel_ctx(&s, &h, &w, &id, &p).await?;
    Ok(Json(
        get_funnel_times(&s.db, wid, &steps, win, strict, &f)
            .await
            .map_err(err_db)?,
    ))
}

const BREAKDOWN_FIELDS: &[&str] = &["device", "browser", "os", "country"];

pub async fn funnel_saved_breakdown(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let (wid, steps, win, strict, f) = saved_funnel_ctx(&s, &h, &w, &id, &p).await?;
    let field = p
        .get("field")
        .map(String::as_str)
        .filter(|x| !x.is_empty())
        .ok_or_else(|| AppError::bad_request("field is required"))?;
    if !BREAKDOWN_FIELDS.contains(&field) {
        return Err(AppError::bad_request("Invalid breakdown field"));
    }
    Ok(Json(
        get_funnel_breakdown(&s.db, wid, &steps, win, strict, field, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn goal_stats_preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["goals"]).await? {
        return Err(AppError::unauthorized());
    }
    let filters = parse_filters(&params, &state, Some(wid), true).await?;
    let gtype = params
        .get("type")
        .map(String::as_str)
        .filter(|s| *s == "path" || *s == "event")
        .ok_or_else(|| AppError::bad_request("type must be path or event"))?;
    let gval = params
        .get("value")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("value is required"))?;
    Ok(Json(
        get_goal(&state.db, wid, gtype, gval, &filters)
            .await
            .map_err(err_db)?,
    ))
}

async fn saved_goal_ctx(
    state: &AppState,
    headers: &HeaderMap,
    w: &str,
    id: &str,
    params: &HashMap<String, String>,
) -> AppResult<(Uuid, String, String, QueryFilters)> {
    let wid = require_uuid(w)?;
    let rid = require_uuid(id)?;
    let auth = require_auth(headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["goals"]).await? {
        return Err(AppError::unauthorized());
    }
    let rep = get_scoped_report(state, wid, rid, "goal").await?;
    let p = &rep["parameters"];
    let gtype = p
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("path")
        .to_string();
    let gval = p
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let filters = parse_filters(params, state, Some(wid), true).await?;
    Ok((wid, gtype, gval, filters))
}

pub async fn goal_saved_stats(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let (wid, gt, gv, f) = saved_goal_ctx(&s, &h, &w, &id, &p).await?;
    Ok(Json(
        get_goal(&s.db, wid, &gt, &gv, &f).await.map_err(err_db)?,
    ))
}

pub async fn goal_saved_chart(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let (wid, gt, gv, f) = saved_goal_ctx(&s, &h, &w, &id, &p).await?;
    Ok(Json(
        get_goal_chart(&s.db, wid, &gt, &gv, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn goal_saved_summary(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let (wid, gt, gv, f) = saved_goal_ctx(&s, &h, &w, &id, &p).await?;
    Ok(Json(
        get_goal_summary(&s.db, wid, &gt, &gv, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn goal_saved_breakdown(
    State(s): State<AppState>,
    h: HeaderMap,
    Path((w, id)): Path<(String, String)>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let (wid, gt, gv, f) = saved_goal_ctx(&s, &h, &w, &id, &p).await?;
    let field = p
        .get("field")
        .map(String::as_str)
        .filter(|x| !x.is_empty())
        .ok_or_else(|| AppError::bad_request("field is required"))?;
    if !BREAKDOWN_FIELDS.contains(&field) {
        return Err(AppError::bad_request("Invalid breakdown field"));
    }
    Ok(Json(
        get_goal_breakdown(&s.db, wid, &gt, &gv, field, &f)
            .await
            .map_err(err_db)?,
    ))
}

// =========================================================================
// V3 GET REPORT ROUTES (retention, journeys, attribution, utm, revenue, performance, heatmaps)
// =========================================================================

pub async fn website_retention(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["retention"]).await? {
        return Err(AppError::unauthorized());
    }
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    Ok(Json(
        get_retention(&state.db, wid, &f).await.map_err(err_db)?,
    ))
}

pub async fn website_journeys(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["journeys"]).await? {
        return Err(AppError::unauthorized());
    }
    let steps = p
        .get("steps")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(3);
    if !(3..=7).contains(&steps) {
        return Err(AppError::bad_request("steps must be between 3 and 7"));
    }
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    let ss = p
        .get("startStep")
        .map(String::as_str)
        .filter(|s| !s.is_empty());
    let es = p
        .get("endStep")
        .map(String::as_str)
        .filter(|s| !s.is_empty());
    Ok(Json(
        get_journey(&state.db, wid, steps, ss, es, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_attribution(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["attribution"]).await? {
        return Err(AppError::unauthorized());
    }
    let model = p
        .get("model")
        .map(String::as_str)
        .filter(|s| *s == "first-click" || *s == "last-click")
        .ok_or_else(|| AppError::bad_request("model must be first-click or last-click"))?;
    let st = p
        .get("type")
        .map(String::as_str)
        .filter(|s| *s == "path" || *s == "event")
        .ok_or_else(|| AppError::bad_request("type must be path or event"))?;
    let step = p
        .get("step")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("step is required"))?;
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    Ok(Json(
        get_attribution(&state.db, wid, model, st, step, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_utm_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["utm"]).await? {
        return Err(AppError::unauthorized());
    }
    let col = p
        .get("type")
        .map(String::as_str)
        .filter(|c| VALID_UTM_COLS.contains(c))
        .ok_or_else(|| AppError::bad_request("Invalid utm type"))?;
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    Ok(Json(
        get_utm_column(&state.db, wid, col, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_revenue_chart(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["revenue"]).await? {
        return Err(AppError::unauthorized());
    }
    let cur = p
        .get("currency")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("currency is required"))?;
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    Ok(Json(
        get_revenue_chart(&state.db, wid, cur, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_revenue_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["revenue"]).await? {
        return Err(AppError::unauthorized());
    }
    let cur = p
        .get("currency")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("currency is required"))?;
    let mtype = p
        .get("type")
        .map(String::as_str)
        .filter(|t| VALID_REVENUE_METRICS.contains(t))
        .ok_or_else(|| AppError::bad_request("Invalid revenue metric type"))?;
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    Ok(Json(
        get_revenue_metrics(&state.db, wid, cur, mtype, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_revenue_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section_rows(&auth, &state.db, wid, &["revenue"]).await? {
        return Err(AppError::unauthorized());
    }
    let cur = p
        .get("currency")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("currency is required"))?;
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    Ok(Json(
        get_revenue_sessions(&state.db, wid, cur, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_revenue_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["revenue"]).await? {
        return Err(AppError::unauthorized());
    }
    let cur = p
        .get("currency")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::bad_request("currency is required"))?;
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    let current = get_revenue_stats(&state.db, wid, cur, &f)
        .await
        .map_err(err_db)?;
    let (cs, ce) = get_compare_date(
        f.compare.as_deref().unwrap_or("prev"),
        f.start_date,
        f.end_date,
    );
    let cmp = get_revenue_stats(&state.db, wid, cur, &f.with_range(cs, ce))
        .await
        .map_err(err_db)?;
    let mut obj = current.as_object().cloned().unwrap_or_default();
    obj.insert("comparison".into(), cmp);
    Ok(Json(Value::Object(obj)))
}

pub async fn website_performance_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["performance"]).await? {
        return Err(AppError::unauthorized());
    }
    let metric = validate_perf_metric(p.get("metric").map(String::as_str))?;
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    Ok(Json(
        get_performance_stats(&state.db, wid, metric, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_performance_chart(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["performance"]).await? {
        return Err(AppError::unauthorized());
    }
    let metric = validate_perf_metric(p.get("metric").map(String::as_str))?;
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    Ok(Json(
        get_performance_chart(&state.db, wid, metric, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_performance_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    if !can_view_website_section(&auth, &state.db, wid, &["performance"]).await? {
        return Err(AppError::unauthorized());
    }
    let metric = validate_perf_metric(p.get("metric").map(String::as_str))?;
    let col = match p.get("type").map(String::as_str) {
        Some("path") => "url_path",
        Some("title") => "page_title",
        Some("device") => "device",
        Some("browser") => "browser",
        _ => return Err(AppError::bad_request("Invalid performance metrics type")),
    };
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    let lim = f
        .limit
        .map(|n| n as usize)
        .or(if col == "device" { None } else { Some(500) });
    Ok(Json(
        get_performance_metrics(&state.db, wid, metric, col, lim, &f)
            .await
            .map_err(err_db)?,
    ))
}

pub async fn website_heatmaps(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(w): Path<String>,
    Query(p): Query<HashMap<String, String>>,
) -> AppResult<Json<Value>> {
    let wid = require_uuid(&w)?;
    let auth = require_auth(&headers, "/api/websites", &state.config, &state.db, false).await?;
    // Heatmaps strictly reject share tokens
    if !can_view_authenticated_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let mode = p
        .get("mode")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("click");
    if mode != "click" && mode != "scroll" {
        return Err(AppError::bad_request("mode must be click or scroll"));
    }
    let f = parse_filters(&p, &state, Some(wid), true).await?;
    let up = p.get("urlPath").map(String::as_str);
    Ok(Json(
        get_heatmap(&state.db, wid, up, mode, &f)
            .await
            .map_err(err_db)?,
    ))
}

// =========================================================================
// LEGACY REPORT RUN ENVELOPE (POST /api/reports/{type} & /compat/api/reports/{type})
// =========================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyReportRunBody {
    pub website_id: String,
    #[serde(rename = "type")]
    pub report_type: String,
    pub filters: Value,
    pub parameters: Value,
}

async fn run_legacy_report(
    state: AppState,
    headers: HeaderMap,
    expected_type: &str,
    body: LegacyReportRunBody,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, "/api/reports", &state.config, &state.db, false).await?;
    let wid = require_uuid(&body.website_id)?;
    if body.report_type != expected_type {
        return Err(AppError::bad_request(format!(
            "Report type mismatch: expected {expected_type}"
        )));
    }
    if !body.filters.is_object() || !body.parameters.is_object() {
        return Err(AppError::bad_request(
            "filters and parameters objects are required",
        ));
    }
    // Heatmap rejects share tokens
    if expected_type == "heatmap" {
        if !can_view_authenticated_website(&auth, &state.db, wid).await? {
            return Err(AppError::unauthorized());
        }
    } else if !can_view_website_section(&auth, &state.db, wid, report_sections(expected_type))
        .await?
    {
        return Err(AppError::unauthorized());
    }

    let f = filters_from_legacy(&state, wid, &body.filters, &body.parameters).await?;
    let p = &body.parameters;

    let res = match expected_type {
        "attribution" => {
            let model = p
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| *s == "first-click" || *s == "last-click")
                .ok_or_else(|| AppError::bad_request("Invalid attribution model"))?;
            let st = p
                .get("type")
                .and_then(Value::as_str)
                .filter(|s| *s == "path" || *s == "event")
                .ok_or_else(|| AppError::bad_request("Invalid attribution type"))?;
            let step = p
                .get("step")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::bad_request("step is required"))?;
            get_attribution(&state.db, wid, model, st, step, &f)
                .await
                .map_err(err_db)?
        }
        "breakdown" => {
            let arr = p
                .get("fields")
                .and_then(Value::as_array)
                .ok_or_else(|| AppError::bad_request("fields array is required"))?;
            let mut fields = Vec::new();
            for v in arr {
                let s = v
                    .as_str()
                    .ok_or_else(|| AppError::bad_request("Invalid field"))?;
                if filter_db_column(s).is_none() {
                    return Err(AppError::bad_request(format!(
                        "Invalid breakdown field: {s}"
                    )));
                }
                fields.push(s.to_string());
            }
            if fields.is_empty() {
                return Err(AppError::bad_request("fields must not be empty"));
            }
            let rows = get_breakdown(&state.db, wid, &fields, &f, 500, 0)
                .await
                .map_err(err_db)?;
            Value::Array(rows)
        }
        "funnel" => {
            let steps = parse_funnel_steps(&p["steps"]).map_err(AppError::bad_request)?;
            let win = funnel_window(p.get("window").map(Value::to_string).as_deref())?;
            let strict = p.get("strict").and_then(Value::as_bool).unwrap_or(false);
            get_funnel(&state.db, wid, &steps, win, strict, &f)
                .await
                .map_err(err_db)?
        }
        "goal" => {
            let gtype = p
                .get("type")
                .and_then(Value::as_str)
                .filter(|s| *s == "path" || *s == "event")
                .ok_or_else(|| AppError::bad_request("type must be path or event"))?;
            let gval = p
                .get("value")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::bad_request("value is required"))?;
            get_goal(&state.db, wid, gtype, gval, &f)
                .await
                .map_err(err_db)?
        }
        "heatmap" => {
            let mode = p
                .get("mode")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("click");
            if mode != "click" && mode != "scroll" {
                return Err(AppError::bad_request("mode must be click or scroll"));
            }
            let up = p.get("urlPath").and_then(Value::as_str);
            get_heatmap(&state.db, wid, up, mode, &f)
                .await
                .map_err(err_db)?
        }
        "journey" => {
            let steps = p.get("steps").and_then(Value::as_u64).unwrap_or(3) as usize;
            if !(3..=7).contains(&steps) {
                return Err(AppError::bad_request("steps must be between 3 and 7"));
            }
            let ss = p
                .get("startStep")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let es = p
                .get("endStep")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            get_journey(&state.db, wid, steps, ss, es, &f)
                .await
                .map_err(err_db)?
        }
        "performance" => {
            let metric = validate_perf_metric(p.get("metric").and_then(Value::as_str))?;
            let chart = get_performance_chart(&state.db, wid, metric, &f)
                .await
                .map_err(err_db)?;
            let summary = get_performance_stats(&state.db, wid, metric, &f)
                .await
                .map_err(err_db)?;
            let pages = get_performance_metrics(&state.db, wid, metric, "url_path", Some(500), &f)
                .await
                .map_err(err_db)?;
            let page_titles =
                get_performance_metrics(&state.db, wid, metric, "page_title", Some(500), &f)
                    .await
                    .map_err(err_db)?;
            let devices = get_performance_metrics(&state.db, wid, metric, "device", None, &f)
                .await
                .map_err(err_db)?;
            let browsers =
                get_performance_metrics(&state.db, wid, metric, "browser", Some(500), &f)
                    .await
                    .map_err(err_db)?;
            json!({
                "chart": chart["chart"],
                "summary": summary,
                "pages": pages,
                "pageTitles": page_titles,
                "devices": devices,
                "browsers": browsers,
            })
        }
        "retention" => get_retention(&state.db, wid, &f).await.map_err(err_db)?,
        "revenue" => {
            let cur = p
                .get("currency")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AppError::bad_request("currency is required"))?;
            let chart = get_revenue_chart(&state.db, wid, cur, &f)
                .await
                .map_err(err_db)?;
            let stats = get_revenue_stats(&state.db, wid, cur, &f)
                .await
                .map_err(err_db)?;
            let country = get_revenue_metrics(&state.db, wid, cur, "country", &f)
                .await
                .map_err(err_db)?;
            let region = get_revenue_metrics(&state.db, wid, cur, "region", &f)
                .await
                .map_err(err_db)?;
            let referrer = get_revenue_metrics(&state.db, wid, cur, "referrer", &f)
                .await
                .map_err(err_db)?;
            let channel = get_revenue_metrics(&state.db, wid, cur, "channel", &f)
                .await
                .map_err(err_db)?;
            json!({
                "chart": chart["chart"],
                "total": {
                    "sum": stats["sum"],
                    "count": stats["count"],
                    "average": stats["average"],
                    "unique_count": stats["unique_count"],
                },
                "country": country,
                "region": region,
                "referrer": referrer,
                "channel": channel,
            })
        }
        "utm" => {
            json!({
                "utm_source": get_utm_column(&state.db, wid, "utm_source", &f).await.map_err(err_db)?,
                "utm_medium": get_utm_column(&state.db, wid, "utm_medium", &f).await.map_err(err_db)?,
                "utm_campaign": get_utm_column(&state.db, wid, "utm_campaign", &f).await.map_err(err_db)?,
                "utm_term": get_utm_column(&state.db, wid, "utm_term", &f).await.map_err(err_db)?,
                "utm_content": get_utm_column(&state.db, wid, "utm_content", &f).await.map_err(err_db)?,
            })
        }
        _ => return Err(AppError::not_found()),
    };
    Ok(Json(res))
}

pub async fn report_run_attribution(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "attribution", b).await
}
pub async fn report_run_breakdown(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "breakdown", b).await
}
pub async fn report_run_funnel(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "funnel", b).await
}
pub async fn report_run_goal(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "goal", b).await
}
pub async fn report_run_heatmap(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "heatmap", b).await
}
pub async fn report_run_journey(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "journey", b).await
}
pub async fn report_run_performance(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "performance", b).await
}
pub async fn report_run_retention(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "retention", b).await
}
pub async fn report_run_revenue(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "revenue", b).await
}
pub async fn report_run_utm(
    State(s): State<AppState>,
    h: HeaderMap,
    AppJson(b): AppJson<LegacyReportRunBody>,
) -> AppResult<Json<Value>> {
    run_legacy_report(s, h, "utm", b).await
}

fn report_sections(kind: &str) -> &[&str] {
    match kind {
        "goal" => &["goals"],
        "funnel" => &["funnels"],
        "journey" => &["journeys"],
        "performance" => &["performance"],
        "attribution" => &["attribution"],
        "retention" => &["retention"],
        "breakdown" => &["breakdown"],
        "revenue" => &["revenue"],
        "utm" => &["utm"],
        _ => &[],
    }
}

fn funnel_window(raw: Option<&str>) -> AppResult<i64> {
    raw.unwrap_or("60")
        .trim_matches('"')
        .parse::<i64>()
        .ok()
        .filter(|v| (1..=525600).contains(v))
        .ok_or_else(|| AppError::bad_request("Invalid funnel window"))
}

fn validate_funnel_parameters(parameters: &Value) -> AppResult<()> {
    parse_funnel_steps(&parameters["steps"]).map_err(AppError::bad_request)?;
    funnel_window(Some(&parameters["window"].to_string()))?;
    Ok(())
}
