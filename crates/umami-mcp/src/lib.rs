//! Native Streamable HTTP `/mcp` endpoint (`src/app/mcp/route.ts` + `@umami/mcp`).
//!
//! Security model:
//! - Disabled (`404`) unless `MCP_ENABLED=1`.
//! - API-key-only Bearer authentication (`umami_...`). Browser session JWTs, missing, invalid,
//!   or revoked keys all return `401` with `WWW-Authenticate: Bearer realm="Umami MCP"` and NO
//!   `resource_metadata` discovery link.
//! - Every `tools/call` dispatches in-process against the REST API `Router` with the caller's
//!   raw API key, guaranteeing 100% identical user/team authorization.

use axum::Router;
use axum::body::Body;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde_json::{Map, Value, json};
use tower::ServiceExt;
use umami_core::AppConfig;
use umami_core::crypto::{hash_api_key, is_api_key};
use umami_db::DbPools;

const QUERY_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'&')
    .add(b'=')
    .add(b'+');

pub fn mcp_options_response(max_age: u64) -> Response {
    let mut res = StatusCode::NO_CONTENT.into_response();
    let headers = res.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("*"),
    );
    headers.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from(max_age));
    res
}

pub fn mcp_disabled_response() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

pub fn mcp_unauthorized_response(message: &str) -> Response {
    let body = json!({
        "error": {
            "code": "unauthorized",
            "status": 401,
            "message": message,
        }
    });
    let mut res = (StatusCode::UNAUTHORIZED, axum::Json(body)).into_response();
    let headers = res.headers_mut();
    headers.insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"Umami MCP\""),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    res
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let val = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, tok) = val.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") {
        let t = tok.trim();
        if !t.is_empty() {
            return Some(t);
        }
    }
    None
}

/// Validates that the request carries an active `umami_...` API key (never accepts session JWTs).
pub async fn authenticate_mcp_api_key(
    headers: &HeaderMap,
    config: &AppConfig,
    db: &DbPools,
) -> Option<String> {
    if config.cloud_mode {
        return None;
    }
    let token = extract_bearer(headers)?;
    if !is_api_key(token) {
        return None;
    }
    let key_hash = hash_api_key(token);
    let api_key = db.find_api_key_by_hash(&key_hash).await.ok()??;
    let _user = db.find_user_by_id(api_key.user_id).await.ok()??;
    let _ = db.touch_api_key_last_used(api_key.id, Utc::now()).await;
    Some(token.to_string())
}

fn read_only_annotations() -> Value {
    json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false,
    })
}

fn date_range_props() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert(
        "startAt".into(),
        json!({ "type": "string", "description": "Start ISO timestamp or epoch ms." }),
    );
    m.insert(
        "endAt".into(),
        json!({ "type": "string", "description": "End ISO timestamp or epoch ms." }),
    );
    m.insert("period".into(), json!({ "type": "string", "description": "Relative period (24hour, 7day, 30day, 90day, year)." }));
    m
}

fn tool_def(
    name: &str,
    title: &str,
    description: &str,
    mut props: Map<String, Value>,
    required: &[&str],
) -> Value {
    for (k, v) in date_range_props() {
        props.entry(k).or_insert(v);
    }
    let req: Vec<Value> = required.iter().map(|s| json!(s)).collect();
    json!({
        "name": name,
        "title": title,
        "description": description,
        "annotations": read_only_annotations(),
        "inputSchema": {
            "type": "object",
            "properties": props,
            "required": req,
        }
    })
}

fn tool_def_exact(
    name: &str,
    title: &str,
    description: &str,
    props: Value,
    required: &[&str],
) -> Value {
    let req: Vec<Value> = required.iter().map(|s| json!(s)).collect();
    json!({
        "name": name,
        "title": title,
        "description": description,
        "annotations": read_only_annotations(),
        "inputSchema": {
            "type": "object",
            "properties": props,
            "required": req,
        }
    })
}

pub fn list_tools() -> Vec<Value> {
    let wid_prop = || {
        let mut m = Map::new();
        m.insert("websiteId".into(), json!({ "type": "string", "format": "uuid", "description": "Website ID from list_websites." }));
        m
    };
    let mut stats_props = wid_prop();
    stats_props.insert("timezone".into(), json!({ "type": "string" }));
    stats_props.insert(
        "compare".into(),
        json!({ "type": "string", "enum": ["prev", "yoy"] }),
    );

    let mut traffic_props = wid_prop();
    traffic_props.insert("unit".into(), json!({ "type": "string" }));
    traffic_props.insert("timezone".into(), json!({ "type": "string" }));
    traffic_props.insert("compare".into(), json!({ "type": "string" }));

    let mut metrics_props = wid_prop();
    metrics_props.insert("type".into(), json!({ "type": "string" }));
    metrics_props.insert("limit".into(), json!({ "type": "integer" }));
    metrics_props.insert("offset".into(), json!({ "type": "integer" }));
    metrics_props.insert("search".into(), json!({ "type": "string" }));

    let mut paging_props = wid_prop();
    paging_props.insert("page".into(), json!({ "type": "integer" }));
    paging_props.insert("pageSize".into(), json!({ "type": "integer" }));
    paging_props.insert("search".into(), json!({ "type": "string" }));

    let mut session_props = wid_prop();
    session_props.insert(
        "sessionId".into(),
        json!({ "type": "string", "format": "uuid" }),
    );

    let mut funnel_props = wid_prop();
    funnel_props.insert("steps".into(), json!({ "type": "array" }));
    funnel_props.insert("window".into(), json!({ "type": "integer" }));

    let mut journey_props = wid_prop();
    journey_props.insert("steps".into(), json!({ "type": "integer" }));
    journey_props.insert("startStep".into(), json!({ "type": "string" }));
    journey_props.insert("endStep".into(), json!({ "type": "string" }));

    let mut attr_props = wid_prop();
    attr_props.insert(
        "model".into(),
        json!({ "type": "string", "enum": ["first-click", "last-click"] }),
    );
    attr_props.insert(
        "type".into(),
        json!({ "type": "string", "enum": ["path", "event"] }),
    );
    attr_props.insert("step".into(), json!({ "type": "string" }));

    let mut rev_props = wid_prop();
    rev_props.insert("currency".into(), json!({ "type": "string" }));
    rev_props.insert("unit".into(), json!({ "type": "string" }));
    rev_props.insert("timezone".into(), json!({ "type": "string" }));

    let mut perf_props = wid_prop();
    perf_props.insert("metric".into(), json!({ "type": "string" }));
    perf_props.insert("unit".into(), json!({ "type": "string" }));
    perf_props.insert("timezone".into(), json!({ "type": "string" }));

    vec![
        tool_def_exact(
            "list_websites",
            "List websites",
            "Lists the websites the authenticated user can access, including team websites.",
            json!({
                "search": { "type": "string" },
                "page": { "type": "integer" },
                "pageSize": { "type": "integer" }
            }),
            &[],
        ),
        tool_def_exact(
            "get_website_daterange",
            "Get website date range",
            "Returns the earliest and latest event timestamps for a website.",
            json!({ "websiteId": { "type": "string", "format": "uuid" } }),
            &["websiteId"],
        ),
        tool_def(
            "get_website_stats",
            "Get website stats",
            "Returns summary traffic totals and comparison period.",
            stats_props,
            &["websiteId"],
        ),
        tool_def(
            "get_website_traffic",
            "Get website traffic",
            "Returns pageview and session time series.",
            traffic_props.clone(),
            &["websiteId"],
        ),
        tool_def(
            "get_website_metrics",
            "Get website metrics",
            "Returns breakdown metrics by dimension.",
            metrics_props,
            &["websiteId", "type"],
        ),
        tool_def_exact(
            "get_realtime",
            "Get realtime activity",
            "Returns realtime visitors and activity for the last 30 minutes.",
            json!({ "websiteId": { "type": "string", "format": "uuid" } }),
            &["websiteId"],
        ),
        tool_def(
            "get_events",
            "Get events",
            "Lists website events with pagination.",
            paging_props.clone(),
            &["websiteId"],
        ),
        tool_def(
            "get_event_stats",
            "Get event stats",
            "Returns event summary totals.",
            wid_prop(),
            &["websiteId"],
        ),
        tool_def(
            "get_event_series",
            "Get event series",
            "Returns custom event time series.",
            traffic_props.clone(),
            &["websiteId"],
        ),
        tool_def(
            "get_event_properties",
            "Get event properties",
            "Returns event data property counts.",
            wid_prop(),
            &["websiteId"],
        ),
        tool_def(
            "get_sessions",
            "Get sessions",
            "Lists website sessions with pagination.",
            paging_props,
            &["websiteId"],
        ),
        tool_def(
            "get_session_stats",
            "Get session stats",
            "Returns session summary totals.",
            wid_prop(),
            &["websiteId"],
        ),
        tool_def_exact(
            "get_session",
            "Get session",
            "Returns details for a single session.",
            Value::Object(session_props),
            &["websiteId", "sessionId"],
        ),
        tool_def(
            "get_annotations",
            "Get annotations",
            "Lists website annotations.",
            wid_prop(),
            &["websiteId"],
        ),
        tool_def_exact(
            "list_segments",
            "List segments",
            "Lists saved segments or cohorts for a website.",
            json!({ "websiteId": { "type": "string", "format": "uuid" }, "type": { "type": "string" } }),
            &["websiteId"],
        ),
        tool_def_exact(
            "list_funnels",
            "List funnels",
            "Lists saved funnels for a website.",
            json!({ "websiteId": { "type": "string", "format": "uuid" } }),
            &["websiteId"],
        ),
        tool_def(
            "run_funnel",
            "Run funnel",
            "Evaluates a funnel conversion report.",
            funnel_props,
            &["websiteId", "steps"],
        ),
        tool_def_exact(
            "get_goals",
            "Get goals",
            "Lists saved goals for a website.",
            json!({ "websiteId": { "type": "string", "format": "uuid" } }),
            &["websiteId"],
        ),
        tool_def(
            "run_journey",
            "Run journey",
            "Runs a user journey report.",
            journey_props,
            &["websiteId"],
        ),
        tool_def(
            "run_retention",
            "Run retention",
            "Runs a cohort retention report.",
            wid_prop(),
            &["websiteId"],
        ),
        tool_def(
            "run_attribution",
            "Run attribution",
            "Runs a conversion attribution report.",
            attr_props,
            &["websiteId", "model", "type", "step"],
        ),
        tool_def(
            "get_revenue",
            "Get revenue",
            "Returns revenue statistics and chart.",
            rev_props,
            &["websiteId", "currency"],
        ),
        tool_def(
            "get_performance",
            "Get performance",
            "Returns Web Vitals performance summary.",
            perf_props,
            &["websiteId"],
        ),
    ]
}

fn parse_range_ms(args: &Value) -> Option<(i64, i64)> {
    let now = Utc::now();
    let parse_one = |v: Option<&Value>| -> Option<i64> {
        let v = v?;
        if let Some(n) = v.as_f64()
            && n.is_finite()
            && n.fract() == 0.0
        {
            return Some(n as i64);
        }
        if let Some(s) = v.as_str() {
            if let Ok(n) = s.trim().parse::<f64>()
                && n.is_finite()
                && n.fract() == 0.0
            {
                return Some(n as i64);
            }
            if let Ok(dt) = DateTime::parse_from_rfc3339(s.trim()) {
                return Some(dt.timestamp_millis());
            }
        }
        None
    };
    let s = parse_one(args.get("startAt"));
    let e = parse_one(args.get("endAt"));
    match (s, e) {
        (Some(s), Some(e)) => Some((s, e)),
        (None, None) if args.get("startAt").is_none() && args.get("endAt").is_none() => Some((
            (now - Duration::days(7)).timestamp_millis(),
            now.timestamp_millis(),
        )),
        _ => None,
    }
}

fn iso_from_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn enc(s: &str) -> String {
    utf8_percent_encode(s, QUERY_ENCODE_SET).to_string()
}

fn summarize_stats_row(row: &Value) -> Value {
    let pv = row.get("pageviews").and_then(Value::as_f64).unwrap_or(0.0);
    let vis = row.get("visitors").and_then(Value::as_f64).unwrap_or(0.0);
    let vst = row.get("visits").and_then(Value::as_f64).unwrap_or(0.0);
    let bnc = row.get("bounces").and_then(Value::as_f64).unwrap_or(0.0);
    let tt = row.get("totaltime").and_then(Value::as_f64).unwrap_or(0.0);
    let bounce_rate = if vst > 0.0 {
        ((bnc.min(vst) / vst) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let avg_dur = if vst > 0.0 { (tt / vst).round() } else { 0.0 };
    let vpv = if vst > 0.0 {
        ((pv / vst) * 100.0).round() / 100.0
    } else {
        0.0
    };
    json!({
        "pageviews": pv as i64,
        "visitors": vis as i64,
        "visits": vst as i64,
        "bounces": bnc as i64,
        "bounceRate": bounce_rate,
        "averageVisitDurationSeconds": avg_dur as i64,
        "viewsPerVisit": vpv,
    })
}

async fn call_internal(
    router: &Router,
    api_key: &str,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<Value, (u16, String)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {api_key}"));
    let req = if let Some(b) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        builder.body(Body::from(b.to_string()))
    } else {
        builder.body(Body::empty())
    }
    .map_err(|e| (400, e.to_string()))?;
    let res = match router.clone().oneshot(req).await {
        Ok(res) => res,
        Err(never) => match never {},
    };
    let status = res.status().as_u16();
    let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
        .await
        .map_err(|e| (500u16, e.to_string()))?;
    let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if (200..300).contains(&status) {
        Ok(val)
    } else {
        let msg = val
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("Request failed")
            .to_string();
        Err((status, msg))
    }
}

fn describe_api_error(status: u16, message: &str, wid: Option<&str>, sid: Option<&str>) -> Value {
    let label = if let Some(s) = sid {
        format!("session {s}")
    } else if let Some(w) = wid {
        format!("website {w}")
    } else {
        "this resource".to_string()
    };
    let (code, text) = match status {
        400 => (
            "invalid_input",
            format!("Umami rejected the request as invalid: {message}"),
        ),
        401 => {
            if wid.is_some() || sid.is_some() {
                (
                    "access_denied",
                    format!(
                        "You do not have access to {label}, or your Umami authorization has expired."
                    ),
                )
            } else {
                (
                    "auth_expired",
                    "Umami authentication failed or has expired.".to_string(),
                )
            }
        }
        403 => (
            "access_denied",
            format!("You do not have permission to access {label}."),
        ),
        404 => ("not_found", format!("{label} was not found.")),
        429 => (
            "rate_limited",
            "Umami is rate limiting requests.".to_string(),
        ),
        _ => (
            "api_error",
            format!("Umami request failed with status {status}."),
        ),
    };
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": format!("Error ({code}): {text}") }],
        "structuredContent": {
            "error": {
                "code": code,
                "status": status,
                "message": text,
            }
        }
    })
}

fn success_result(data: Value) -> Value {
    let text = serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": data,
    })
}

async fn execute_tool(router: &Router, api_key: &str, name: &str, args: &Value) -> Value {
    let wid = args.get("websiteId").and_then(Value::as_str);
    let sid = args.get("sessionId").and_then(Value::as_str);
    for key in ["websiteId", "sessionId"] {
        if let Some(value) = args.get(key)
            && value
                .as_str()
                .and_then(|v| uuid::Uuid::parse_str(v).ok())
                .is_none()
        {
            return describe_api_error(400, "Invalid UUID", None, None);
        }
    }
    for (key, min, max) in [
        ("page", 1, i64::MAX as u64),
        ("pageSize", 1, 10_000),
        ("limit", 1, 10_000),
        ("offset", 0, i64::MAX as u64),
        ("window", 1, 525600),
    ] {
        if args
            .get(key)
            .is_some_and(|v| v.as_u64().is_none_or(|n| !(min..=max).contains(&n)))
        {
            return describe_api_error(400, "Invalid numeric argument", None, None);
        }
    }
    if name == "run_journey"
        && args
            .get("steps")
            .is_some_and(|v| v.as_u64().is_none_or(|n| !(3..=7).contains(&n)))
    {
        return describe_api_error(400, "Invalid journey length", None, None);
    }
    let Some((start_ms, end_ms)) = parse_range_ms(args) else {
        return describe_api_error(400, "Invalid date range", None, None);
    };
    if start_ms > end_ms
        || [start_ms, end_ms]
            .iter()
            .any(|&ms| DateTime::<Utc>::from_timestamp_millis(ms).is_none())
    {
        return describe_api_error(400, "Invalid date range", None, None);
    }
    let tz = args
        .get("timezone")
        .and_then(Value::as_str)
        .unwrap_or("UTC");
    let unit = args.get("unit").and_then(Value::as_str).unwrap_or("day");
    let page = args.get("page").and_then(Value::as_u64).unwrap_or(1);
    let page_size = args.get("pageSize").and_then(Value::as_u64).unwrap_or(20);

    let Some(page_end) = page
        .checked_mul(page_size)
        .filter(|v| i64::try_from(*v).is_ok())
    else {
        return describe_api_error(400, "Invalid page", None, None);
    };
    let res: Result<Value, (u16, String)> = match name {
        "list_websites" => {
            let mut uri =
                format!("/api/websites?includeTeams=true&page={page}&pageSize={page_size}");
            if let Some(s) = args
                .get("search")
                .and_then(Value::as_str)
                .filter(|x| !x.is_empty())
            {
                uri.push_str(&format!("&search={}", enc(s)));
            }
            call_internal(router, api_key, Method::GET, &uri, None)
                .await
                .map(|r| {
                    let websites: Vec<Value> = r["data"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|w| {
                            json!({
                                "id": w["id"],
                                "name": w["name"],
                                "domain": w["domain"],
                                "teamId": w.get("teamId").cloned().unwrap_or(Value::Null),
                                "createdAt": w.get("createdAt").cloned().unwrap_or(Value::Null),
                            })
                        })
                        .collect();
                    let count = r["count"].as_u64().unwrap_or(websites.len() as u64);
                    json!({
                        "websites": websites,
                        "page": page,
                        "pageSize": page_size,
                        "count": count,
                        "hasMore": page_end < count,
                    })
                })
        }
        "get_website_daterange" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            call_internal(
                router,
                api_key,
                Method::GET,
                &format!("/api/websites/{w}/daterange"),
                None,
            )
            .await
        }
        "get_website_stats" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let cmp = args
                .get("compare")
                .and_then(Value::as_str)
                .unwrap_or("prev");
            let uri = format!(
                "/api/websites/{w}/stats?startAt={start_ms}&endAt={end_ms}&timezone={}&compare={}",
                enc(tz),
                enc(cmp)
            );
            call_internal(router, api_key, Method::GET, &uri, None)
                .await
                .map(|r| {
                    json!({
                        "websiteId": w,
                        "range": { "startAt": iso_from_ms(start_ms), "endAt": iso_from_ms(end_ms) },
                        "current": summarize_stats_row(&r),
                        "previous": summarize_stats_row(&r["comparison"]),
                        "compare": cmp,
                    })
                })
        }
        "get_website_traffic" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let uri = format!(
                "/api/websites/{w}/pageviews?startAt={start_ms}&endAt={end_ms}&unit={}&timezone={}",
                enc(unit),
                enc(tz)
            );
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        "get_website_metrics" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let mtype = args.get("type").and_then(Value::as_str).unwrap_or("path");
            let lim = args.get("limit").and_then(Value::as_u64).unwrap_or(20);
            let uri = format!(
                "/api/websites/{w}/metrics?startAt={start_ms}&endAt={end_ms}&type={}&limit={lim}",
                enc(mtype)
            );
            call_internal(router, api_key, Method::GET, &uri, None)
                .await
                .map(|v| json!({ "data": v }))
        }
        "get_realtime" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            call_internal(
                router,
                api_key,
                Method::GET,
                &format!("/api/realtime/{w}"),
                None,
            )
            .await
        }
        "get_events" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let uri = format!(
                "/api/websites/{w}/events?startAt={start_ms}&endAt={end_ms}&page={page}&pageSize={page_size}"
            );
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        "get_event_stats" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let uri = format!("/api/websites/{w}/events/stats?startAt={start_ms}&endAt={end_ms}");
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        "get_event_series" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let uri = format!(
                "/api/websites/{w}/events/series?startAt={start_ms}&endAt={end_ms}&unit={}&timezone={}",
                enc(unit),
                enc(tz)
            );
            call_internal(router, api_key, Method::GET, &uri, None)
                .await
                .map(|v| json!({ "data": v }))
        }
        "get_event_properties" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let uri = format!(
                "/api/websites/{w}/event-data/properties?startAt={start_ms}&endAt={end_ms}"
            );
            call_internal(router, api_key, Method::GET, &uri, None)
                .await
                .map(|v| json!({ "data": v }))
        }
        "get_sessions" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let uri = format!(
                "/api/websites/{w}/sessions?startAt={start_ms}&endAt={end_ms}&page={page}&pageSize={page_size}"
            );
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        "get_session_stats" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let uri = format!("/api/websites/{w}/sessions/stats?startAt={start_ms}&endAt={end_ms}");
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        "get_session" => {
            let (Some(w), Some(s)) = (wid, sid) else {
                return describe_api_error(400, "websiteId and sessionId are required", wid, sid);
            };
            call_internal(
                router,
                api_key,
                Method::GET,
                &format!("/api/websites/{w}/sessions/{s}"),
                None,
            )
            .await
        }
        "get_annotations" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let uri = format!("/api/websites/{w}/annotations?startAt={start_ms}&endAt={end_ms}");
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        "list_segments" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let t = args
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("segment");
            let uri = format!("/api/websites/{w}/segments?type={}", enc(t));
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        "list_funnels" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            call_internal(
                router,
                api_key,
                Method::GET,
                &format!("/api/websites/{w}/funnels"),
                None,
            )
            .await
        }
        "run_funnel" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let body = json!({
                "websiteId": w,
                "type": "funnel",
                "filters": { "startAt": start_ms, "endAt": end_ms, "timezone": tz },
                "parameters": {
                    "startDate": iso_from_ms(start_ms),
                    "endDate": iso_from_ms(end_ms),
                    "window": args.get("window").and_then(Value::as_i64).unwrap_or(60),
                    "steps": args.get("steps").cloned().unwrap_or(json!([])),
                }
            });
            call_internal(
                router,
                api_key,
                Method::POST,
                "/api/reports/funnel",
                Some(body),
            )
            .await
            .map(|v| json!({ "data": v }))
        }
        "get_goals" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            call_internal(
                router,
                api_key,
                Method::GET,
                &format!("/api/websites/{w}/goals"),
                None,
            )
            .await
        }
        "run_journey" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let steps = args.get("steps").and_then(Value::as_i64).unwrap_or(3);
            let mut uri = format!(
                "/api/websites/{w}/journeys?startAt={start_ms}&endAt={end_ms}&steps={steps}"
            );
            if let Some(ss) = args.get("startStep").and_then(Value::as_str) {
                uri.push_str(&format!("&startStep={}", enc(ss)));
            }
            if let Some(es) = args.get("endStep").and_then(Value::as_str) {
                uri.push_str(&format!("&endStep={}", enc(es)));
            }
            call_internal(router, api_key, Method::GET, &uri, None)
                .await
                .map(|v| json!({ "data": v }))
        }
        "run_retention" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let uri = format!(
                "/api/websites/{w}/retention?startAt={start_ms}&endAt={end_ms}&timezone={}",
                enc(tz)
            );
            call_internal(router, api_key, Method::GET, &uri, None)
                .await
                .map(|v| json!({ "data": v }))
        }
        "run_attribution" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let model = args
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("first-click");
            let t = args.get("type").and_then(Value::as_str).unwrap_or("path");
            let step = args.get("step").and_then(Value::as_str).unwrap_or("/");
            let uri = format!(
                "/api/websites/{w}/attribution?startAt={start_ms}&endAt={end_ms}&model={}&type={}&step={}",
                enc(model),
                enc(t),
                enc(step)
            );
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        "get_revenue" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let cur = args
                .get("currency")
                .and_then(Value::as_str)
                .unwrap_or("USD");
            let uri = format!(
                "/api/websites/{w}/revenue/stats?startAt={start_ms}&endAt={end_ms}&currency={}",
                enc(cur)
            );
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        "get_performance" => {
            let Some(w) = wid else {
                return describe_api_error(400, "websiteId is required", None, None);
            };
            let m = args.get("metric").and_then(Value::as_str).unwrap_or("lcp");
            let uri = format!(
                "/api/websites/{w}/performance/stats?startAt={start_ms}&endAt={end_ms}&metric={}",
                enc(m)
            );
            call_internal(router, api_key, Method::GET, &uri, None).await
        }
        _ => return describe_api_error(400, &format!("Unknown tool: {name}"), wid, sid),
    };

    match res {
        Ok(data) => success_result(data),
        Err((status, msg)) => describe_api_error(status, &msg, wid, sid),
    }
}

async fn handle_one_rpc(router: &Router, api_key: &str, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").unwrap_or(&Value::Null);

    // Notifications carry no `id`
    let id_val = id?;

    let result = match method {
        "initialize" => {
            let pv = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2025-11-25");
            Ok(json!({
                "protocolVersion": pv,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "umami-mcp",
                    "version": umami_core::constants::CURRENT_VERSION,
                }
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": list_tools() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").unwrap_or(&Value::Null);
            Ok(execute_tool(router, api_key, name, args).await)
        }
        _ => Err((-32601, format!("Method not found: {method}"))),
    };

    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id_val, "result": r }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id_val, "error": { "code": code, "message": message } })
        }
    })
}

pub async fn handle_mcp_request(
    config: &AppConfig,
    db: &DbPools,
    router: Router,
    req: axum::extract::Request,
) -> Response {
    if req.method() == Method::OPTIONS {
        return mcp_options_response(config.cors_max_age);
    }
    if !config.mcp_enabled {
        return mcp_disabled_response();
    }
    let Some(api_key) = authenticate_mcp_api_key(req.headers(), config, db).await else {
        return mcp_unauthorized_response("Valid API key required");
    };
    if req.method() == Method::GET || req.method() == Method::DELETE {
        let mut res = (StatusCode::METHOD_NOT_ALLOWED, "").into_response();
        res.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        return res;
    }

    let bytes = match axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::BAD_REQUEST, "Failed to read body").into_response(),
    };
    let payload: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            let err = json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } });
            return (StatusCode::BAD_REQUEST, axum::Json(err)).into_response();
        }
    };

    let response_body = if let Some(arr) = payload.as_array() {
        if arr.len() > 32 {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        }
        let mut remaining = 8 * 1024 * 1024usize - 2;
        let mut out = Vec::new();
        for item in arr {
            if let Some(r) = handle_one_rpc(&router, &api_key, item).await {
                let Some(left) = remaining.checked_sub(r.to_string().len() + 1) else {
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                };
                remaining = left;
                out.push(r);
            }
        }
        if out.is_empty() {
            return StatusCode::ACCEPTED.into_response();
        }
        Value::Array(out)
    } else {
        match handle_one_rpc(&router, &api_key, &payload).await {
            Some(r) => r,
            None => return StatusCode::ACCEPTED.into_response(),
        }
    };

    let mut res = (StatusCode::OK, axum::Json(response_body)).into_response();
    res.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    res
}
