use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use http::{HeaderValue, StatusCode, header};
use serde_json::json;
use umami_core::FrontendRuntimeConfig;
use umami_core::constants::{CURRENT_VERSION, TELEMETRY_PIXEL};

use crate::AppState;

pub async fn heartbeat() -> Json<serde_json::Value> {
    Json(json!({ "ok": true }))
}

pub async fn frontend_config(State(state): State<AppState>) -> Json<FrontendRuntimeConfig> {
    Json(state.config.frontend_config())
}

pub async fn telemetry_script(State(state): State<AppState>) -> Response {
    let body = if state.config.disable_telemetry || state.config.private_mode {
        "/* telemetry disabled */".to_string()
    } else {
        format!(
            "(()=>{{const i=document.createElement('img');i.setAttribute('src','{TELEMETRY_PIXEL}?v={CURRENT_VERSION}');i.setAttribute('style','width:0;height:0;position:absolute;pointer-events:none;');document.body.appendChild(i);}})();"
        )
    };

    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/javascript; charset=utf-8"),
        )],
        body,
    )
        .into_response()
}

pub async fn openapi_spec(State(state): State<AppState>) -> Response {
    if let Some(path) = &state.config.openapi_path
        && let Ok(contents) = tokio::fs::read_to_string(path).await
    {
        return (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            contents,
        )
            .into_response();
    }

    Json(json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Umami API (Rust)",
            "version": CURRENT_VERSION
        },
        "paths": {}
    }))
    .into_response()
}

pub async fn mcp_handler(State(state): State<AppState>, req: axum::extract::Request) -> Response {
    let api_router = crate::build_api_router().with_state(state.clone());
    umami_mcp::handle_mcp_request(&state.config, &state.db, api_router, req).await
}

const DEFAULT_TRACKER_SCRIPT: &str = include_str!("../assets/script.js");
const DEFAULT_RECORDER_SCRIPT: &str = include_str!("../assets/recorder.js");

pub async fn tracker_script(State(state): State<AppState>) -> Response {
    serve_script_file(
        state.config.tracker_script_path.as_deref(),
        state.config.static_dir.as_deref(),
        "script.js",
        DEFAULT_TRACKER_SCRIPT,
        state.config.collect_api_endpoint.as_deref(),
    )
    .await
}

pub async fn recorder_script(State(state): State<AppState>) -> Response {
    serve_script_file(
        state.config.recorder_script_path.as_deref(),
        state.config.static_dir.as_deref(),
        "recorder.js",
        DEFAULT_RECORDER_SCRIPT,
        None,
    )
    .await
}

async fn serve_script_file(
    explicit_path: Option<&std::path::Path>,
    static_dir: Option<&std::path::Path>,
    static_filename: &str,
    embedded_default: &'static str,
    collect_api_endpoint: Option<&str>,
) -> Response {
    let mut contents = match explicit_path {
        Some(p) => match tokio::fs::read_to_string(p).await {
            Ok(contents) => contents,
            Err(_) => {
                return (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")])
                    .into_response();
            }
        },
        None => {
            if let Some(dir) = static_dir
                && let Ok(c) = tokio::fs::read_to_string(dir.join(static_filename)).await
            {
                c
            } else {
                embedded_default.to_string()
            }
        }
    };
    if let Some(ep) = collect_api_endpoint
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let normalized = format!("/{}", ep.trim_matches('/'));
        if normalized != "/" && normalized != "/api/send" {
            contents = contents.replace("/api/send", &normalized);
        }
    }
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/javascript; charset=utf-8"),
            ),
            (
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=86400, must-revalidate"),
            ),
        ],
        contents,
    )
        .into_response()
}
