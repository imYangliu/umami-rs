pub mod extract;
pub mod routes_2fa;
pub mod routes_analytics;
pub mod routes_assets;
pub mod routes_auth;
pub mod routes_ingest;
pub mod routes_me_admin;
pub mod routes_replays_errors;
pub mod routes_reports;
pub mod routes_system;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::{any, get, post};
use http::{HeaderValue, Method, header};
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;
use umami_core::{AppConfig, AppError};
use umami_db::DbPools;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub db: DbPools,
    pub ingest: umami_ingest::IngestHandle,
}

pub fn build_api_router() -> Router<AppState> {
    let api_router = Router::new()
        // System & Config
        .route("/heartbeat", get(routes_system::heartbeat))
        .route("/config", get(routes_system::frontend_config))
        .route("/scripts/telemetry", get(routes_system::telemetry_script))
        // Collection & Ingestion
        .route("/send", post(routes_ingest::send_event))
        .route("/batch", post(routes_ingest::batch_events))
        .route(
            "/record",
            post(routes_ingest::record_post).options(routes_ingest::record_options),
        )
        // Auth & Current Session
        .route("/auth/login", post(routes_auth::login))
        .route("/auth/verify", post(routes_auth::verify))
        .route("/auth/logout", post(routes_auth::logout))
        .route("/auth/sso", post(routes_me_admin::auth_sso))
        .route("/auth/subscription", get(routes_auth::subscription))
        .route("/me", get(routes_auth::get_me))
        .route("/me/password", post(routes_me_admin::change_password))
        .route("/me/websites", get(routes_me_admin::me_websites))
        .route("/me/teams", get(routes_me_admin::me_teams))
        .route(
            "/me/api-keys",
            get(routes_me_admin::list_api_keys).post(routes_me_admin::create_api_key),
        )
        .route(
            "/me/api-keys/{keyId}",
            axum::routing::delete(routes_me_admin::delete_api_key),
        )
        .route(
            "/dashboard",
            get(routes_me_admin::get_dashboard).post(routes_me_admin::save_dashboard),
        )
        // Two-Factor Auth
        .route("/2fa/status", get(routes_2fa::status))
        .route("/2fa/setup/initiate", post(routes_2fa::setup_initiate))
        .route("/2fa/setup/confirm", post(routes_2fa::setup_confirm))
        .route("/2fa/setup/cancel", post(routes_2fa::setup_cancel))
        .route("/2fa/verify", post(routes_2fa::verify))
        .route("/2fa/disable", post(routes_2fa::disable))
        // Users
        .route("/users", post(routes_me_admin::create_user))
        .route(
            "/users/{userId}",
            get(routes_me_admin::get_user)
                .post(routes_me_admin::update_user)
                .delete(routes_me_admin::delete_user),
        )
        .route(
            "/users/{userId}/websites",
            get(routes_me_admin::user_websites),
        )
        .route("/users/{userId}/teams", get(routes_me_admin::user_teams))
        // Teams
        .route(
            "/teams",
            get(routes_me_admin::list_teams).post(routes_me_admin::create_team),
        )
        .route("/teams/join", post(routes_me_admin::join_team))
        .route(
            "/teams/{teamId}",
            get(routes_me_admin::get_team)
                .post(routes_me_admin::update_team)
                .delete(routes_me_admin::delete_team),
        )
        .route(
            "/teams/{teamId}/users",
            get(routes_me_admin::list_team_users).post(routes_me_admin::add_team_user),
        )
        .route(
            "/teams/{teamId}/users/{userId}",
            get(routes_me_admin::get_team_user)
                .post(routes_me_admin::update_team_user)
                .delete(routes_me_admin::delete_team_user),
        )
        .route(
            "/teams/{teamId}/websites",
            get(routes_me_admin::team_websites),
        )
        .route("/teams/{teamId}/links", get(routes_me_admin::team_links))
        .route("/teams/{teamId}/pixels", get(routes_me_admin::team_pixels))
        .route("/teams/{teamId}/boards", get(routes_me_admin::team_boards))
        // Admin
        .route("/admin/users", get(routes_me_admin::admin_users))
        .route(
            "/admin/users/{userId}/2fa",
            get(routes_me_admin::admin_user_2fa_get)
                .post(routes_me_admin::admin_user_2fa_post)
                .delete(routes_me_admin::admin_user_2fa_delete),
        )
        .route("/admin/teams", get(routes_me_admin::admin_teams))
        .route(
            "/admin/teams/{teamId}/2fa",
            post(routes_me_admin::admin_team_2fa_post),
        )
        .route("/admin/websites", get(routes_me_admin::admin_websites))
        .route("/admin/2fa/global", post(routes_me_admin::admin_global_2fa))
        // Websites
        .route(
            "/websites",
            get(routes_assets::list_websites).post(routes_assets::create_website),
        )
        .route("/websites/charts", get(routes_analytics::websites_charts))
        .route("/links/charts", get(routes_analytics::links_charts))
        .route("/pixels/charts", get(routes_analytics::pixels_charts))
        .route("/realtime/{websiteId}", get(routes_analytics::realtime))
        .route(
            "/websites/{websiteId}",
            get(routes_assets::get_website)
                .post(routes_assets::update_website)
                .delete(routes_assets::delete_website),
        )
        .route(
            "/websites/{websiteId}/active",
            get(routes_analytics::website_active),
        )
        .route(
            "/websites/{websiteId}/daterange",
            get(routes_analytics::website_daterange),
        )
        .route(
            "/websites/{websiteId}/stats",
            get(routes_analytics::website_stats),
        )
        .route(
            "/websites/{websiteId}/pageviews",
            get(routes_analytics::website_pageviews),
        )
        .route(
            "/websites/{websiteId}/metrics",
            get(routes_analytics::website_metrics),
        )
        .route(
            "/websites/{websiteId}/metrics/expanded",
            get(routes_analytics::website_metrics_expanded),
        )
        .route(
            "/websites/{websiteId}/values",
            get(routes_analytics::website_values),
        )
        .route(
            "/websites/{websiteId}/breakdown",
            get(routes_analytics::website_breakdown),
        )
        .route(
            "/websites/{websiteId}/export",
            get(routes_analytics::website_export),
        )
        .route(
            "/websites/{websiteId}/events",
            get(routes_analytics::website_events),
        )
        .route(
            "/websites/{websiteId}/events/stats",
            get(routes_analytics::website_events_stats),
        )
        .route(
            "/websites/{websiteId}/events/series",
            get(routes_analytics::website_events_series),
        )
        .route(
            "/websites/{websiteId}/event-data",
            get(routes_analytics::website_event_data),
        )
        .route(
            "/websites/{websiteId}/event-data/events",
            get(routes_analytics::website_event_data_events),
        )
        .route(
            "/websites/{websiteId}/event-data/fields",
            get(routes_analytics::website_event_data_fields),
        )
        .route(
            "/websites/{websiteId}/event-data/properties",
            get(routes_analytics::website_event_data_properties),
        )
        .route(
            "/websites/{websiteId}/event-data/stats",
            get(routes_analytics::website_event_data_stats),
        )
        .route(
            "/websites/{websiteId}/event-data/values",
            get(routes_analytics::website_event_data_values),
        )
        .route(
            "/websites/{websiteId}/event-data/{eventId}",
            get(routes_analytics::website_event_data_by_id),
        )
        .route(
            "/websites/{websiteId}/event-data-pivot",
            get(routes_analytics::website_event_data_pivot),
        )
        .route(
            "/websites/{websiteId}/event-data-pivot/array-series",
            get(routes_analytics::edp_array_series),
        )
        .route(
            "/websites/{websiteId}/event-data-pivot/date-series",
            get(routes_analytics::edp_date_series),
        )
        .route(
            "/websites/{websiteId}/event-data-pivot/numeric-series",
            get(routes_analytics::edp_numeric_series),
        )
        .route(
            "/websites/{websiteId}/event-data-pivot/numeric-stats",
            get(routes_analytics::edp_numeric_stats),
        )
        .route(
            "/websites/{websiteId}/event-data-pivot/property-series",
            get(routes_analytics::edp_property_series),
        )
        .route(
            "/websites/{websiteId}/session-data-pivot",
            get(routes_analytics::website_session_data_pivot),
        )
        .route(
            "/websites/{websiteId}/session-data/array-series",
            get(routes_analytics::sd_array_series),
        )
        .route(
            "/websites/{websiteId}/session-data/date-series",
            get(routes_analytics::sd_date_series),
        )
        .route(
            "/websites/{websiteId}/session-data/numeric-series",
            get(routes_analytics::sd_numeric_series),
        )
        .route(
            "/websites/{websiteId}/session-data/numeric-stats",
            get(routes_analytics::sd_numeric_stats),
        )
        .route(
            "/websites/{websiteId}/session-data/properties",
            get(routes_analytics::website_session_data_properties),
        )
        .route(
            "/websites/{websiteId}/session-data/property-series",
            get(routes_analytics::sd_property_series),
        )
        .route(
            "/websites/{websiteId}/session-data/stats",
            get(routes_analytics::website_session_data_stats),
        )
        .route(
            "/websites/{websiteId}/session-data/values",
            get(routes_analytics::website_session_data_values),
        )
        .route(
            "/websites/{websiteId}/sessions",
            get(routes_analytics::website_sessions),
        )
        .route(
            "/websites/{websiteId}/sessions/stats",
            get(routes_analytics::website_sessions_stats),
        )
        .route(
            "/websites/{websiteId}/sessions/weekly",
            get(routes_analytics::website_sessions_weekly),
        )
        .route(
            "/websites/{websiteId}/sessions/{sessionId}",
            get(routes_analytics::website_session_detail)
                .delete(routes_analytics::website_session_delete),
        )
        .route(
            "/websites/{websiteId}/sessions/{sessionId}/activity",
            get(routes_analytics::website_session_activity),
        )
        .route(
            "/websites/{websiteId}/sessions/{sessionId}/properties",
            get(routes_analytics::website_session_properties),
        )
        .route(
            "/websites/{websiteId}/sessions/{sessionId}/replays",
            get(routes_replays_errors::session_replays_list),
        )
        // Replays
        .route(
            "/websites/{websiteId}/replays",
            get(routes_replays_errors::replays_list),
        )
        .route(
            "/websites/{websiteId}/replays/saved",
            get(routes_replays_errors::replays_saved_list),
        )
        .route(
            "/websites/{websiteId}/replays/saved/{replayId}",
            get(routes_replays_errors::replay_saved_get)
                .post(routes_replays_errors::replay_saved_post),
        )
        .route(
            "/websites/{websiteId}/replays/{replayId}",
            get(routes_replays_errors::replay_detail),
        )
        // Error Tracking
        .route(
            "/websites/{websiteId}/errors",
            get(routes_replays_errors::errors_list),
        )
        .route(
            "/websites/{websiteId}/errors/stats",
            get(routes_replays_errors::errors_stats),
        )
        .route(
            "/websites/{websiteId}/errors/values",
            get(routes_replays_errors::errors_values),
        )
        .route(
            "/websites/{websiteId}/errors/{issueId}",
            get(routes_replays_errors::error_issue_get)
                .patch(routes_replays_errors::error_issue_patch),
        )
        .route(
            "/websites/{websiteId}/errors/{issueId}/events",
            get(routes_replays_errors::error_issue_events),
        )
        .route(
            "/websites/{websiteId}/errors/{issueId}/events/{eventId}",
            get(routes_replays_errors::error_issue_event_detail),
        )
        .route(
            "/websites/{websiteId}/errors/{issueId}/values",
            get(routes_replays_errors::error_issue_values),
        )
        // Reports, Funnels, Goals, Retention, Journeys, Attribution, UTM, Revenue, Performance, Heatmaps
        .route(
            "/websites/{websiteId}/reports",
            get(routes_reports::website_list_reports),
        )
        .route(
            "/websites/{websiteId}/funnels",
            get(routes_reports::funnels_list).post(routes_reports::funnels_create),
        )
        .route(
            "/websites/{websiteId}/funnels/stats",
            get(routes_reports::funnel_stats_preview),
        )
        .route(
            "/websites/{websiteId}/funnels/{funnelId}",
            get(routes_reports::funnel_get)
                .post(routes_reports::funnel_update)
                .delete(routes_reports::funnel_delete),
        )
        .route(
            "/websites/{websiteId}/funnels/{funnelId}/stats",
            get(routes_reports::funnel_saved_stats),
        )
        .route(
            "/websites/{websiteId}/funnels/{funnelId}/chart",
            get(routes_reports::funnel_saved_chart),
        )
        .route(
            "/websites/{websiteId}/funnels/{funnelId}/times",
            get(routes_reports::funnel_saved_times),
        )
        .route(
            "/websites/{websiteId}/funnels/{funnelId}/breakdown",
            get(routes_reports::funnel_saved_breakdown),
        )
        .route(
            "/websites/{websiteId}/goals",
            get(routes_reports::goals_list).post(routes_reports::goals_create),
        )
        .route(
            "/websites/{websiteId}/goals/stats",
            get(routes_reports::goal_stats_preview),
        )
        .route(
            "/websites/{websiteId}/goals/{goalId}",
            get(routes_reports::goal_get)
                .post(routes_reports::goal_update)
                .delete(routes_reports::goal_delete),
        )
        .route(
            "/websites/{websiteId}/goals/{goalId}/stats",
            get(routes_reports::goal_saved_stats),
        )
        .route(
            "/websites/{websiteId}/goals/{goalId}/chart",
            get(routes_reports::goal_saved_chart),
        )
        .route(
            "/websites/{websiteId}/goals/{goalId}/summary",
            get(routes_reports::goal_saved_summary),
        )
        .route(
            "/websites/{websiteId}/goals/{goalId}/breakdown",
            get(routes_reports::goal_saved_breakdown),
        )
        .route(
            "/websites/{websiteId}/retention",
            get(routes_reports::website_retention),
        )
        .route(
            "/websites/{websiteId}/journeys",
            get(routes_reports::website_journeys),
        )
        .route(
            "/websites/{websiteId}/attribution",
            get(routes_reports::website_attribution),
        )
        .route(
            "/websites/{websiteId}/utm/metrics",
            get(routes_reports::website_utm_metrics),
        )
        .route(
            "/websites/{websiteId}/revenue/chart",
            get(routes_reports::website_revenue_chart),
        )
        .route(
            "/websites/{websiteId}/revenue/metrics",
            get(routes_reports::website_revenue_metrics),
        )
        .route(
            "/websites/{websiteId}/revenue/sessions",
            get(routes_reports::website_revenue_sessions),
        )
        .route(
            "/websites/{websiteId}/revenue/stats",
            get(routes_reports::website_revenue_stats),
        )
        .route(
            "/websites/{websiteId}/performance/stats",
            get(routes_reports::website_performance_stats),
        )
        .route(
            "/websites/{websiteId}/performance/chart",
            get(routes_reports::website_performance_chart),
        )
        .route(
            "/websites/{websiteId}/performance/metrics",
            get(routes_reports::website_performance_metrics),
        )
        .route(
            "/websites/{websiteId}/heatmaps",
            get(routes_reports::website_heatmaps),
        )
        .route(
            "/reports",
            get(routes_reports::list_reports).post(routes_reports::create_report),
        )
        .route(
            "/reports/attribution",
            post(routes_reports::report_run_attribution),
        )
        .route(
            "/reports/breakdown",
            post(routes_reports::report_run_breakdown),
        )
        .route("/reports/funnel", post(routes_reports::report_run_funnel))
        .route("/reports/goal", post(routes_reports::report_run_goal))
        .route("/reports/heatmap", post(routes_reports::report_run_heatmap))
        .route("/reports/journey", post(routes_reports::report_run_journey))
        .route(
            "/reports/performance",
            post(routes_reports::report_run_performance),
        )
        .route(
            "/reports/retention",
            post(routes_reports::report_run_retention),
        )
        .route("/reports/revenue", post(routes_reports::report_run_revenue))
        .route("/reports/utm", post(routes_reports::report_run_utm))
        .route(
            "/reports/{reportId}",
            get(routes_reports::get_report_by_id)
                .post(routes_reports::update_report_by_id)
                .delete(routes_reports::delete_report_by_id),
        )
        .route(
            "/websites/{websiteId}/reset",
            post(routes_assets::reset_website),
        )
        .route(
            "/websites/{websiteId}/transfer",
            post(routes_assets::transfer_website),
        )
        .route(
            "/websites/{websiteId}/recorder",
            get(routes_assets::recorder_config_get).options(routes_assets::recorder_config_options),
        )
        .route(
            "/websites/{websiteId}/shares",
            get(routes_assets::website_shares_get).post(routes_assets::website_shares_post),
        )
        .route(
            "/websites/{websiteId}/annotations",
            get(routes_assets::list_annotations).post(routes_assets::create_annotation),
        )
        .route(
            "/websites/{websiteId}/annotations/{annotationId}",
            get(routes_assets::get_annotation)
                .post(routes_assets::update_annotation)
                .delete(routes_assets::delete_annotation),
        )
        .route(
            "/websites/{websiteId}/segments",
            get(routes_assets::list_segments).post(routes_assets::create_segment),
        )
        .route(
            "/websites/{websiteId}/segments/{segmentId}",
            get(routes_assets::get_segment)
                .post(routes_assets::update_segment)
                .delete(routes_assets::delete_segment),
        )
        // Links
        .route(
            "/links",
            get(routes_assets::list_links).post(routes_assets::create_link),
        )
        .route(
            "/links/{linkId}",
            get(routes_assets::get_link)
                .post(routes_assets::update_link)
                .delete(routes_assets::delete_link),
        )
        .route(
            "/links/{linkId}/shares",
            get(routes_assets::link_shares_get).post(routes_assets::link_shares_post),
        )
        // Pixels
        .route(
            "/pixels",
            get(routes_assets::list_pixels).post(routes_assets::create_pixel),
        )
        .route(
            "/pixels/{pixelId}",
            get(routes_assets::get_pixel)
                .post(routes_assets::update_pixel)
                .delete(routes_assets::delete_pixel),
        )
        .route(
            "/pixels/{pixelId}/shares",
            get(routes_assets::pixel_shares_get).post(routes_assets::pixel_shares_post),
        )
        // Boards
        .route(
            "/boards",
            get(routes_assets::list_boards).post(routes_assets::create_board),
        )
        .route(
            "/boards/{boardId}",
            get(routes_assets::get_board)
                .post(routes_assets::update_board)
                .delete(routes_assets::delete_board),
        )
        .route("/boards/{boardId}/clone", post(routes_assets::clone_board))
        .route(
            "/boards/{boardId}/shares",
            get(routes_assets::board_shares_get).post(routes_assets::board_shares_post),
        )
        // Shares
        .route("/share", post(routes_assets::create_share))
        .route("/share/{slug}", get(routes_assets::get_share_by_slug))
        .route(
            "/share/id/{shareId}",
            get(routes_assets::get_share_by_id)
                .post(routes_assets::update_share_by_id)
                .delete(routes_assets::delete_share_by_id),
        )
        .fallback(|| async { AppError::not_found() })
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        ));

    Router::new().nest("/api", api_router)
}

pub fn build_router(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any)
        .max_age(Duration::from_secs(state.config.cors_max_age));

    let compat_api_router = Router::new()
        .route(
            "/websites/{websiteId}/reports",
            get(routes_reports::website_list_reports),
        )
        .route(
            "/reports",
            get(routes_reports::list_reports).post(routes_reports::create_report),
        )
        .route(
            "/reports/attribution",
            post(routes_reports::report_run_attribution),
        )
        .route(
            "/reports/breakdown",
            post(routes_reports::report_run_breakdown),
        )
        .route("/reports/funnel", post(routes_reports::report_run_funnel))
        .route("/reports/goal", post(routes_reports::report_run_goal))
        .route("/reports/heatmap", post(routes_reports::report_run_heatmap))
        .route("/reports/journey", post(routes_reports::report_run_journey))
        .route(
            "/reports/performance",
            post(routes_reports::report_run_performance),
        )
        .route(
            "/reports/retention",
            post(routes_reports::report_run_retention),
        )
        .route("/reports/revenue", post(routes_reports::report_run_revenue))
        .route("/reports/utm", post(routes_reports::report_run_utm))
        .route(
            "/reports/{reportId}",
            get(routes_reports::get_report_by_id)
                .post(routes_reports::update_report_by_id)
                .delete(routes_reports::delete_report_by_id),
        );

    let mut app = build_api_router()
        .nest("/compat/api", compat_api_router)
        .route("/q/{slug}", get(routes_ingest::redirect_link))
        .route("/p/{slug}", get(routes_ingest::pixel_gif))
        .route("/script.js", get(routes_system::tracker_script))
        .route("/recorder.js", get(routes_system::recorder_script))
        .route("/telemetry.js", get(routes_system::telemetry_script))
        .route("/openapi.json", get(routes_system::openapi_spec))
        .route("/mcp", any(routes_system::mcp_handler));

    if let Some(ep) = &state.config.collect_api_endpoint {
        let p = format!("/{}", ep.trim_matches('/'));
        if p != "/api/send" && p != "/" {
            app = app.route(&p, post(routes_ingest::send_event));
        }
    }

    for alias in &state.config.tracker_script_names {
        let p = format!("/{alias}");
        if p != "/script.js" && p != "/recorder.js" {
            app = app.route(&p, get(routes_system::tracker_script));
        }
    }

    // Optional STATIC_DIR hosting with SPA `index.html` fallback for standalone/single-binary deployment
    if let Some(static_dir) = &state.config.static_dir {
        let index_file = static_dir.join("index.html");
        let serve_dir = ServeDir::new(static_dir).fallback(tower::service_fn(
            move |req: axum::extract::Request| {
                use axum::response::IntoResponse;
                use tower::ServiceExt;
                let index = ServeFile::new(index_file.clone());
                async move {
                    let html = req
                        .headers()
                        .get(header::ACCEPT)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.contains("text/html"));
                    let response = if html && matches!(*req.method(), Method::GET | Method::HEAD) {
                        index.oneshot(req).await?.into_response()
                    } else {
                        AppError::not_found().into_response()
                    };
                    Ok::<_, std::convert::Infallible>(response)
                }
            },
        ));
        app = app.fallback_service(serve_dir);
    } else {
        app = app.fallback(|| async { AppError::not_found() });
    }

    app.layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http::{Request, StatusCode};
    use serde_json::{Value, json};
    use tower::ServiceExt;
    use umami_core::constants::{SYSTEM_USER_ID, SYSTEM_USER_USERNAME};
    use umami_core::crypto::{generate_api_key, get_api_key_prefix, hash_api_key};
    use uuid::Uuid;

    async fn setup_test_app() -> (Router, DbPools) {
        let db = DbPools::connect_and_migrate("sqlite::memory:")
            .await
            .unwrap();
        let mut cfg = AppConfig::from_env_with_secret("local-test-secret").unwrap();
        cfg.database_url = "sqlite::memory:".to_string();
        cfg.ingest_sync = true;
        cfg.disable_bot_check = true;
        let ingest = umami_ingest::IngestHandle::start(db.clone(), &cfg);
        let app = build_router(AppState {
            config: Arc::new(cfg),
            db: db.clone(),
            ingest,
        });
        (app, db)
    }

    async fn send_json(
        app: &Router,
        method: Method,
        uri: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value, http::HeaderMap) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(tok) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
        }
        let req = if let Some(b) = body {
            builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string()))
                .unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        };

        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, val, headers)
    }

    #[tokio::test]
    async fn system_routes_match_umami_v3_contract() {
        let (app, _) = setup_test_app().await;

        let (status, body, _) = send_json(&app, Method::GET, "/api/heartbeat", None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({ "ok": true }));

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/scripts/telemetry")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(
            res.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .contains("javascript")
        );

        // /mcp returns 404 when MCP_ENABLED != 1
        let mcp_res = app
            .clone()
            .oneshot(Request::builder().uri("/mcp").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(mcp_res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn auth_login_verify_me_logout_and_apikey_blocking_match_umami_v3() {
        let (app, db) = setup_test_app().await;

        // 1. Missing field validation returns 400 (NOT 422!) with error envelope
        let (st, err_body, _) = send_json(
            &app,
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({ "username": "admin" })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(err_body["error"]["status"], 400);

        // 2. Wrong password returns 401 incorrect-username-password
        let (st, err_body, _) = send_json(
            &app,
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({ "username": "admin", "password": "wrong" })),
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        assert_eq!(err_body["error"]["code"], "incorrect-username-password");

        // 3. Case-insensitive login echoes submitted username, while /api/me & /api/auth/verify return stored lowercase
        let (st, login_body, _) = send_json(
            &app,
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({ "username": "ADMIN", "password": "umami" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let token = login_body["token"].as_str().unwrap();
        assert_eq!(login_body["user"]["id"], SYSTEM_USER_ID.to_string());
        assert_eq!(login_body["user"]["username"], "ADMIN");
        assert_eq!(login_body["user"]["isAdmin"], true);
        assert_eq!(login_body["user"]["passwordChangeRequired"], true);
        assert!(login_body.get("requiresTwoFactor").is_none());

        // 4. POST /api/auth/verify returns flat user + teams
        let (st, verify_body, _) =
            send_json(&app, Method::POST, "/api/auth/verify", Some(token), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(verify_body["id"], SYSTEM_USER_ID.to_string());
        assert_eq!(verify_body["username"], SYSTEM_USER_USERNAME);
        assert_eq!(verify_body["isAdmin"], true);
        assert!(verify_body["teams"].is_array());

        // 5. GET /api/me returns AuthContext wrapper
        let (st, me_body, _) = send_json(&app, Method::GET, "/api/me", Some(token), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(me_body["authType"], "session");
        assert_eq!(me_body["user"]["username"], "admin");

        // 6. Seed an API key: works on /api/me, blocked (401) on /api/auth/verify & /api/auth/logout
        let raw_key = generate_api_key();
        let DbPools::Sqlite { write_pool, .. } = &db else {
            unreachable!()
        };
        sqlx::query(
            "INSERT INTO api_key (api_key_id, user_id, name, key_hash, key_prefix, created_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(SYSTEM_USER_ID.to_string())
        .bind("ci-key")
        .bind(hash_api_key(&raw_key))
        .bind(get_api_key_prefix(&raw_key))
        .bind(1_704_067_200_000_i64)
        .execute(write_pool)
        .await
        .unwrap();

        let (st, me_ak, _) = send_json(&app, Method::GET, "/api/me", Some(&raw_key), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(me_ak["authType"], "api-key");

        let (st, _, _) =
            send_json(&app, Method::POST, "/api/auth/verify", Some(&raw_key), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        let (st, _, _) =
            send_json(&app, Method::POST, "/api/auth/logout", Some(&raw_key), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // 7. POST /api/auth/logout succeeds with session token
        let (st, logout_body, _) =
            send_json(&app, Method::POST, "/api/auth/logout", Some(token), None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(logout_body, json!({ "ok": true }));
    }

    #[tokio::test]
    async fn saved_funnel_and_goal_subendpoints_match_openapi_contracts() {
        let (app, _) = setup_test_app().await;

        let (st, login_body, _) = send_json(
            &app,
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({ "username": "admin", "password": "umami" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let token = login_body["token"].as_str().unwrap().to_string();

        let (st, ws, _) = send_json(
            &app,
            Method::POST,
            "/api/websites",
            Some(&token),
            Some(json!({ "name": "FG Test", "domain": "fg.example.test" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let wid = ws["id"].as_str().unwrap();

        let now = chrono::Utc::now().timestamp_millis();
        let now_sec = now / 1000;
        for (url, ts_offset) in [("/", -5_i64), ("/pricing", -1_i64)] {
            let (st, _, _) = send_json(
                &app,
                Method::POST,
                "/api/send",
                None,
                Some(json!({
                    "type": "event",
                    "payload": {
                        "website": wid,
                        "hostname": "fg.example.test",
                        "url": url,
                        "timestamp": now_sec + ts_offset,
                        "ip": "10.0.1.1",
                        "userAgent": "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36"
                    }
                })),
            )
            .await;
            assert_eq!(st, StatusCode::OK);
        }

        let start_at = now - 3_600_000;
        let end_at = now + 3_600_000;
        let q = format!("startAt={start_at}&endAt={end_at}&unit=day&timezone=UTC");

        // Create saved funnel
        let (st, funnel, _) = send_json(
            &app,
            Method::POST,
            &format!("/api/websites/{wid}/funnels"),
            Some(&token),
            Some(json!({
                "name": "Signup Funnel",
                "parameters": {
                    "window": 60,
                    "steps": [
                        { "type": "path", "value": "/" },
                        { "type": "path", "value": "/pricing" }
                    ]
                }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let fid = funnel["id"].as_str().unwrap();

        // Create saved goal
        let (st, goal, _) = send_json(
            &app,
            Method::POST,
            &format!("/api/websites/{wid}/goals"),
            Some(&token),
            Some(json!({
                "name": "Pricing Goal",
                "parameters": { "type": "path", "value": "/pricing" }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let gid = goal["id"].as_str().unwrap();

        // Funnel sub-endpoints: stats, chart, times, breakdown
        let (st, f_stats, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/funnels/{fid}/stats?{q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(f_stats.as_array().unwrap().len(), 2);
        assert_eq!(f_stats[0]["visitors"], 1);
        assert_eq!(f_stats[1]["visitors"], 1);

        let (st, f_chart, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/funnels/{fid}/chart?{q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(!f_chart.as_array().unwrap().is_empty());
        assert!(
            f_chart[0].get("t").is_some()
                && f_chart[0].get("entered").is_some()
                && f_chart[0].get("converted").is_some()
        );

        let (st, f_times, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/funnels/{fid}/times?{q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(f_times.get("total").is_some() && f_times["steps"].is_array());

        let (st, f_bd, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/funnels/{fid}/breakdown?{q}&field=browser"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(!f_bd.as_array().unwrap().is_empty());
        assert!(f_bd[0].get("name").is_some() && f_bd[0]["visitors"].is_array());

        let (st, _, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/funnels/{fid}/breakdown?{q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/funnels/{}/chart?{q}", Uuid::new_v4()),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Goal sub-endpoints: stats, chart, summary, breakdown
        let (st, g_stats, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/goals/{gid}/stats?{q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(g_stats["num"], 1);
        assert_eq!(g_stats["total"], 1);

        let (st, g_chart, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/goals/{gid}/chart?{q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(!g_chart.as_array().unwrap().is_empty());
        assert!(
            g_chart[0].get("t").is_some()
                && g_chart[0].get("entered").is_some()
                && g_chart[0].get("converted").is_some()
        );

        let (st, g_sum, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/goals/{gid}/summary?{q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(g_sum["completions"], 1);
        assert!(g_sum.get("median").is_some());

        let (st, g_bd, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/goals/{gid}/breakdown?{q}&field=country"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(!g_bd.as_array().unwrap().is_empty());
        assert!(
            g_bd[0].get("name").is_some()
                && g_bd[0].get("visitors").is_some()
                && g_bd[0].get("converted").is_some()
        );

        let (st, _, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/goals/{gid}/breakdown?{q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = send_json(
            &app,
            Method::GET,
            &format!("/api/websites/{wid}/goals/{}/summary?{q}", Uuid::new_v4()),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }

    fn scratch() -> std::path::PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(Uuid::new_v4().to_string());
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn deleted_seed_admin_stays_deleted_after_reconnect() {
        let dir = scratch();
        let url = format!("sqlite://{}/db?mode=rwc", dir.display());
        for first in [true, false] {
            let db = DbPools::connect_and_migrate(&url).await.unwrap();
            assert_eq!(
                db.find_user_by_id(SYSTEM_USER_ID).await.unwrap().is_some(),
                first
            );
            if first {
                db.delete_user(SYSTEM_USER_ID, false).await.unwrap();
            }
            if let DbPools::Sqlite {
                write_pool,
                read_pool,
            } = db
            {
                read_pool.close().await;
                write_pool.close().await;
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn stale_password_and_failed_account_cleanup_leave_state_intact() {
        let (_, db) = setup_test_app().await;
        let id = SYSTEM_USER_ID;
        let site = Uuid::new_v4();
        db.create_website(site, "owned", None, Some(id), None, id)
            .await
            .unwrap();
        let before = db.find_user_by_id(id).await.unwrap().unwrap();
        assert!(
            db.update_user(id, None, Some("replacement"), None, Some("stale"))
                .await
                .unwrap()
                .is_none()
        );
        let DbPools::Sqlite { write_pool, .. } = &db else {
            unreachable!()
        };
        sqlx::query("CREATE TRIGGER reject_role_update BEFORE UPDATE OF role ON users BEGIN SELECT RAISE(ABORT,'test'); END")
            .execute(write_pool).await.unwrap();
        assert!(
            db.update_user(id, Some("new-name"), None, None, None)
                .await
                .unwrap()
                .is_some()
        );
        sqlx::query("CREATE TRIGGER fail_delete BEFORE DELETE ON users BEGIN SELECT RAISE(ABORT,'test'); END")
            .execute(write_pool).await.unwrap();
        assert!(db.delete_user(id, false).await.is_err());
        assert!(db.get_website(site).await.unwrap().is_some());
        assert_eq!(
            db.find_user_by_id(id).await.unwrap().unwrap().password_hash,
            before.password_hash
        );
        db.delete_user(id, true).await.unwrap();
        assert!(db.find_user_by_id(id).await.unwrap().is_none());
        let deleted: bool =
            sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM website WHERE website_id=?")
                .bind(site.to_string())
                .fetch_one(write_pool)
                .await
                .unwrap();
        assert!(deleted);
    }

    #[tokio::test]
    async fn enrollment_restricts_every_handler_family() {
        let (app, db) = setup_test_app().await;
        let cfg = AppConfig::from_env_with_secret("local-test-secret").unwrap();
        let admin = db.find_user_by_id(SYSTEM_USER_ID).await.unwrap().unwrap();
        let token = umami_auth::mint_session_token(&admin, true, &cfg.derived_secret)
            .await
            .unwrap();
        for path in ["stats", "replays", "goals", "errors"] {
            let uri = format!("/api/websites/{SYSTEM_USER_ID}/{path}");
            let (status, body, _) = send_json(&app, Method::GET, &uri, Some(&token), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri} {body}");
            assert_eq!(body["error"]["code"], "two-factor-error-setup-required");
        }
        assert!(
            db.upsert_pending_two_factor(admin.id, "first")
                .await
                .unwrap()
        );
        assert!(
            db.upsert_pending_two_factor(admin.id, "second")
                .await
                .unwrap()
        );
        assert!(
            !db.enable_two_factor_with_backup_codes(admin.id, "first", &[])
                .await
                .unwrap()
        );
        assert!(
            db.enable_two_factor_with_backup_codes(admin.id, "second", &[])
                .await
                .unwrap()
        );
        assert!(
            !db.upsert_pending_two_factor(admin.id, "third")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn share_sections_and_board_rows_are_independent() {
        use umami_auth::permissions::{can_view_website_section, can_view_website_section_rows};
        let (_, db) = setup_test_app().await;
        let site = Uuid::new_v4();
        let mut auth: umami_auth::AuthContext = umami_auth::AuthContext {
            user: None,
            token: None,
            auth_type: umami_auth::AuthType::Share,
            api_key: None,
            two_factor_setup_pending: false,
            password_change_required: false,
            share_token: Some(
                serde_json::from_value(json!({
                    "type":"share", "shareType":1, "shareId":Uuid::new_v4(), "websiteId":site,
                    "parameters":{"overview":true}
                }))
                .unwrap(),
            ),
        };
        assert!(
            can_view_website_section(&auth, &db, site, &["overview"])
                .await
                .unwrap()
        );
        assert!(
            !can_view_website_section(&auth, &db, site, &["events"])
                .await
                .unwrap()
        );
        auth.share_token.as_mut().unwrap().parameters = json!({"allowFilter":false});
        assert!(
            can_view_website_section_rows(&auth, &db, site, &["events"])
                .await
                .unwrap()
        );
        let st = auth.share_token.as_mut().unwrap();
        st.share_type = umami_core::constants::ENTITY_TYPE_BOARD;
        st.board_id = Some(Uuid::new_v4());
        st.parameters = json!({"sessions":true, "events":true});
        assert!(
            !can_view_website_section(&auth, &db, site, &["sessions"])
                .await
                .unwrap()
        );
        assert!(
            can_view_website_section(&auth, &db, site, &["events"])
                .await
                .unwrap()
        );
        assert!(
            !can_view_website_section_rows(&auth, &db, site, &["events"])
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn team_members_never_receive_invitation_code() {
        let (app, db) = setup_test_app().await;
        let uid = Uuid::new_v4();
        let tid = Uuid::new_v4();
        db.create_user(
            uid,
            "member",
            umami_core::constants::SYSTEM_USER_PASSWORD_HASH,
            "user",
        )
        .await
        .unwrap();
        db.create_team(tid, "team", "private-code", SYSTEM_USER_ID)
            .await
            .unwrap();
        db.create_team_user(tid, uid, "team-view-only")
            .await
            .unwrap();
        let (_, body, _) = send_json(
            &app,
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({"username":"member","password":"umami"})),
        )
        .await;
        let token = body["token"].as_str().unwrap();
        assert_eq!(
            body["user"]["teams"][0],
            json!({"id":tid, "name":"team", "logoUrl":null})
        );
        let (status, list, _) = send_json(&app, Method::GET, "/api/teams", Some(token), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["data"][0]["id"], tid.to_string());
        assert!(list["data"][0].get("accessCode").is_none());
    }

    #[tokio::test]
    async fn rejects_oversized_property_sets_and_invalid_collection_times() {
        let (app, _) = setup_test_app().await;
        let site = Uuid::new_v4();
        let data: serde_json::Map<String, Value> =
            (0..257).map(|i| (i.to_string(), json!(true))).collect();
        let body =
            json!({"type":"event","payload":{"website":site,"url":"/","data":{"nested":data}}});
        let (status, _, _) = send_json(&app, Method::POST, "/api/send", None, Some(body)).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        for timestamp in [-1, i64::from(i32::MAX) + 1, i64::MAX] {
            let body = json!({"type":"record","payload":{"website":site,"timestamp":timestamp,"events":[]}});
            let (status, _, _) =
                send_json(&app, Method::POST, "/api/record", None, Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn board_reports_must_match_site_and_type() {
        let (_, db) = setup_test_app().await;
        let site = Uuid::new_v4();
        let report = Uuid::new_v4();
        db.create_website(
            site,
            "site",
            None,
            Some(SYSTEM_USER_ID),
            None,
            SYSTEM_USER_ID,
        )
        .await
        .unwrap();
        db.create_report(report, SYSTEM_USER_ID, site, "goal", "name", "", &json!({}))
            .await
            .unwrap();
        for (wid, kind, rid, valid) in [
            (site, "Goal", report, true),
            (site, "Funnel", report, false),
            (Uuid::new_v4(), "Goal", report, false),
            (site, "Goal", Uuid::new_v4(), false),
        ] {
            let component = json!({"type":kind,"props":{"reportId":rid}});
            let board = json!({"websiteId":wid,"rows":[{"columns":[{"component":component}]}]});
            assert_eq!(
                routes_assets::validate_board_reports(&db, "website", &board, false)
                    .await
                    .is_ok(),
                valid
            );
            let cloned = routes_assets::validate_board_reports(&db, "website", &board, true)
                .await
                .unwrap();
            assert_eq!(
                cloned
                    .pointer("/rows/0/columns/0/component/props/reportId")
                    .is_some(),
                valid
            );
        }
    }

    #[tokio::test]
    async fn shutdown_drains_and_isolates_invalid_events() {
        for reset in [false, true] {
            let db = DbPools::connect_and_migrate("sqlite::memory:")
                .await
                .unwrap();
            let mut cfg = AppConfig::from_env_with_secret("test").unwrap();
            cfg.ingest_sync = false;
            cfg.ingest_batch_size = 100;
            cfg.ingest_flush_ms = 60_000;
            cfg.disable_bot_check = true;
            let ingest = umami_ingest::IngestHandle::start(db.clone(), &cfg);
            let app = build_router(AppState {
                config: Arc::new(cfg),
                db: db.clone(),
                ingest: ingest.clone(),
            });
            let site = Uuid::new_v4();
            db.create_website(
                site,
                "site",
                None,
                Some(SYSTEM_USER_ID),
                None,
                SYSTEM_USER_ID,
            )
            .await
            .unwrap();
            for index in 0..3 {
                let (status, _, _) = send_json(&app, Method::POST, "/api/send", None,
                    Some(json!({"type":"event", "payload":{"website":site, "url":"/","hostname":"test.example"}}))).await;
                assert_eq!(status, StatusCode::OK);
                if reset && index == 0 {
                    db.reset_website(site).await.unwrap();
                }
            }
            assert_eq!(ingest.shutdown().await.is_err(), reset);
            let DbPools::Sqlite { read_pool, .. } = db else {
                unreachable!()
            };
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM website_event")
                .fetch_one(&read_pool)
                .await
                .unwrap();
            assert_eq!(count, if reset { 2 } else { 3 });
        }
    }

    #[tokio::test]
    async fn static_fallback_cors_and_script_errors() {
        let dir = scratch();
        std::fs::write(dir.join("index.html"), "<html>app</html>").unwrap();
        let db = DbPools::connect_and_migrate("sqlite::memory:")
            .await
            .unwrap();
        let mut cfg = AppConfig::from_env_with_secret("test").unwrap();
        cfg.static_dir = Some(dir.clone());
        cfg.tracker_script_path = Some(dir.join("missing"));
        cfg.recorder_script_path = cfg.tracker_script_path.clone();
        cfg.cors_max_age = 42;
        cfg.ingest_sync = true;
        let ingest = umami_ingest::IngestHandle::start(db.clone(), &cfg);
        let app = build_router(AppState {
            config: Arc::new(cfg),
            db,
            ingest,
        });
        for (path, status) in [
            ("/dashboard/site", 200),
            ("/api/nonexistent", 404),
            ("/script.js", 404),
            ("/recorder.js", 404),
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header(header::ACCEPT, "text/html")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), status, "{path}");
            if path.ends_with(".js") {
                assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
            }
            if path.starts_with("/api/") {
                assert!(
                    res.headers()[header::CONTENT_TYPE]
                        .to_str()
                        .unwrap()
                        .contains("json")
                );
            }
        }
        let (_, _, headers) = send_json(&app, Method::OPTIONS, "/api/record", None, None).await;
        assert_eq!(headers[header::ACCESS_CONTROL_MAX_AGE], "42");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn embedded_tracker_script_alias_rewrites_collect_endpoint() {
        let db = DbPools::connect_and_migrate("sqlite::memory:")
            .await
            .unwrap();
        let mut cfg = AppConfig::from_env_with_secret("test").unwrap();
        cfg.tracker_script_names = vec!["p.js".to_string()];
        cfg.collect_api_endpoint = Some("/api/c".to_string());
        cfg.ingest_sync = true;
        let ingest = umami_ingest::IngestHandle::start(db.clone(), &cfg);
        let app = build_router(AppState {
            config: Arc::new(cfg),
            db,
            ingest,
        });
        let res = app
            .oneshot(Request::builder().uri("/p.js").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let js = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(js.contains("/api/c"));
        assert!(!js.contains("/api/send"));
    }
}
