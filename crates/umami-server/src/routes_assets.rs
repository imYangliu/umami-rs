use axum::Json;
use axum::extract::{OriginalUri, Path, State};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use umami_auth::permissions::{
    can_create_team_website, can_create_website, can_delete_entity, can_delete_website,
    can_transfer_website_to_team, can_transfer_website_to_user, can_update_entity,
    can_update_website, can_view_authenticated_website, can_view_board, can_view_board_entities,
    can_view_entity, can_view_shared_website, can_view_shared_website_filters,
    owner_can_share_entity,
};
use umami_auth::{require_auth, require_user};
use umami_core::constants::{SHARE_TOKEN_TYPE, entity_type};
use umami_core::crypto::{create_token, random_chars};
use umami_core::helpers::{
    get_board_entity_ids, is_recorder_enabled, is_valid_link_url, new_uuid, normalize_board_type,
    normalize_recorder_config,
};
use umami_core::{AppError, AppResult};
use umami_db::assets_repo::WebsiteListScope;
use umami_db::crud_util::{ListQuery, is_unique_violation};
use umami_db::meta_repo::share_to_json;
use uuid::Uuid;

use crate::AppState;
use crate::extract::{AppJson, AppQuery, PagingQuery, require_uuid};

fn is_slug_err(e: &umami_db::DbError) -> bool {
    match e {
        umami_db::DbError::Sqlx(se) => is_unique_violation(se),
        _ => false,
    }
}

/// Custom deserializer to distinguish omitted (`None`), explicit `null` (`Some(None)`),
/// and a provided value (`Some(Some(v))`).
fn de_triple<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

// ---- /api/websites* ----

pub async fn list_websites(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        q.sort_descending.unwrap_or(false),
        &["name", "domain", "createdAt"],
        "name",
    );
    let scope = if q
        .include_teams
        .as_deref()
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        WebsiteListScope::UserInclTeams(user.id)
    } else {
        WebsiteListScope::User(user.id)
    };
    let mut page = state
        .db
        .list_websites_scoped(scope, &lq)
        .await
        .map_err(AppError::internal)?;
    crate::routes_assets::redact_share_slugs(&auth, &state.db, &mut page.data).await?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWebsiteBody {
    pub id: Option<Uuid>,
    pub name: String,
    pub domain: Option<String>,
    pub share_id: Option<String>,
    pub team_id: Option<Uuid>,
}

pub async fn create_website(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<CreateWebsiteBody>,
) -> AppResult<Json<Value>> {
    let (auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if body.name.is_empty() || body.name.len() > 100 {
        return Err(AppError::bad_request("Invalid website name"));
    }
    if let Some(ref d) = body.domain {
        let dt = d.trim();
        let valid_domain = !dt.is_empty()
            && !dt.contains(char::is_whitespace)
            && !dt.contains('/')
            && (dt == "localhost" || dt.contains('.'));
        if !valid_domain {
            return Err(AppError::bad_request("Invalid domain"));
        }
    }
    let can = match body.team_id {
        Some(tid) => can_create_team_website(&auth, &state.db, tid).await?,
        None => can_create_website(&auth),
    };
    if !can {
        return Err(AppError::unauthorized());
    }
    if let Some(id) = body.id
        && state
            .db
            .is_entity_id_in_use(id)
            .await
            .map_err(AppError::internal)?
    {
        return Err(AppError::bad_request("ID already in use."));
    }
    let wid = body.id.unwrap_or_else(|| new_uuid(state.config.use_uuidv7));
    let owner_user = if body.team_id.is_some() {
        None
    } else {
        Some(user.id)
    };
    let ws = state
        .db
        .create_website(
            wid,
            &body.name,
            body.domain.as_deref(),
            owner_user,
            body.team_id,
            user.id,
        )
        .await
        .map_err(AppError::internal)?;
    let share_slug = if let Some(ref sid) = body.share_id {
        let s = state
            .db
            .create_share(
                new_uuid(state.config.use_uuidv7),
                ws.id,
                entity_type::WEBSITE,
                &ws.name,
                sid,
                &json!({ "overview": true, "events": true }),
            )
            .await
            .map_err(|e| {
                if is_slug_err(&e) {
                    AppError::bad_request("That share ID is already taken.")
                } else {
                    AppError::internal(e)
                }
            })?;
        Some(s.slug)
    } else {
        None
    };
    Ok(Json(ws.to_json(share_slug.as_deref())))
}

pub async fn get_website(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(website_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = match Uuid::parse_str(&website_id) {
        Ok(id) => id,
        Err(_) => {
            if auth.user.as_ref().map(|u| u.is_admin).unwrap_or(false) {
                return Ok(Json(Value::Null));
            }
            return Err(AppError::unauthorized());
        }
    };
    if !can_view_shared_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let Some(ws) = state
        .db
        .get_website(wid)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(Json(Value::Null));
    };
    let share_slug = if can_update_website(&auth, &state.db, wid).await? {
        state
            .db
            .get_latest_share_slug(wid)
            .await
            .map_err(AppError::internal)?
    } else {
        None
    };
    Ok(Json(ws.to_json(share_slug.as_deref())))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWebsiteBody {
    pub name: Option<String>,
    pub domain: Option<String>,
    #[serde(default, deserialize_with = "de_triple")]
    pub share_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_triple")]
    pub replay_config: Option<Option<Value>>,
}

pub async fn update_website(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(website_id): Path<String>,
    AppJson(body): AppJson<UpdateWebsiteBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let Some(curr) = state
        .db
        .get_website(wid)
        .await
        .map_err(AppError::internal)?
    else {
        return Err(AppError::bad_request("Website not found."));
    };

    let (next_rc, next_rec_enabled) = match body.replay_config {
        Some(None) => (Some(Some(json!({}))), Some(false)),
        Some(Some(patch)) => {
            let mut merged = curr
                .replay_config
                .as_ref()
                .map(normalize_recorder_config)
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            if let Some(pobj) = patch.as_object() {
                for (k, v) in pobj {
                    merged.insert(k.clone(), v.clone());
                }
            }
            let normalized = normalize_recorder_config(&Value::Object(merged));
            let enabled = is_recorder_enabled(&normalized);
            (Some(Some(normalized)), Some(enabled))
        }
        None => (None, None),
    };

    let updated = state
        .db
        .update_website(
            wid,
            body.name.as_deref(),
            body.domain.as_deref(),
            next_rc,
            next_rec_enabled,
        )
        .await
        .map_err(AppError::internal)?
        .ok_or_else(|| AppError::bad_request("Website not found."))?;

    let share_slug = match body.share_id {
        Some(None) => {
            state
                .db
                .delete_shares_by_entity(wid)
                .await
                .map_err(AppError::internal)?;
            None
        }
        Some(Some(ref sid)) => {
            let s = state
                .db
                .create_share(
                    new_uuid(state.config.use_uuidv7),
                    wid,
                    entity_type::WEBSITE,
                    &updated.name,
                    sid,
                    &json!({ "overview": true, "events": true }),
                )
                .await
                .map_err(|e| {
                    if is_slug_err(&e) {
                        AppError::bad_request("That share ID is already taken.")
                    } else {
                        AppError::internal(e)
                    }
                })?;
            Some(s.slug)
        }
        None => state
            .db
            .get_latest_share_slug(wid)
            .await
            .map_err(AppError::internal)?,
    };

    Ok(Json(updated.to_json(share_slug.as_deref())))
}

pub async fn delete_website(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(website_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    if !can_delete_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    state
        .db
        .delete_website(wid, state.config.cloud_mode)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn reset_website(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(website_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    state
        .db
        .reset_website(wid)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferWebsiteBody {
    pub user_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
}

pub async fn transfer_website(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(website_id): Path<String>,
    AppJson(body): AppJson<TransferWebsiteBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    if let Some(uid) = body.user_id {
        if !can_transfer_website_to_user(&auth, &state.db, wid, uid).await? {
            return Err(AppError::unauthorized());
        }
        let ws = state
            .db
            .transfer_website(wid, Some(uid), None)
            .await
            .map_err(AppError::internal)?
            .ok_or_else(AppError::not_found)?;
        let share = if can_update_website(&auth, &state.db, wid).await? {
            state
                .db
                .get_latest_share_slug(wid)
                .await
                .map_err(AppError::internal)?
        } else {
            None
        };
        return Ok(Json(ws.to_json(share.as_deref())));
    }
    if let Some(tid) = body.team_id {
        if !can_transfer_website_to_team(&auth, &state.db, wid, tid).await? {
            return Err(AppError::unauthorized());
        }
        let ws = state
            .db
            .transfer_website(wid, None, Some(tid))
            .await
            .map_err(AppError::internal)?
            .ok_or_else(AppError::not_found)?;
        let share = if can_update_website(&auth, &state.db, wid).await? {
            state
                .db
                .get_latest_share_slug(wid)
                .await
                .map_err(AppError::internal)?
        } else {
            None
        };
        return Ok(Json(ws.to_json(share.as_deref())));
    }
    Err(AppError::bad_request("userId or teamId is required"))
}

pub async fn recorder_config_options(State(state): State<AppState>) -> Response {
    (
        StatusCode::NO_CONTENT,
        [
            (
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            ),
            (
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, OPTIONS"),
            ),
            (
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("*"),
            ),
            (
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from(state.config.cors_max_age),
            ),
        ],
    )
        .into_response()
}

pub async fn recorder_config_get(
    State(state): State<AppState>,
    Path(website_id): Path<String>,
) -> Response {
    let ws = match Uuid::parse_str(&website_id) {
        Ok(wid) => state.db.get_website(wid).await.ok().flatten(),
        Err(_) => None,
    };
    let headers = [
        (
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        ),
        (
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=60, stale-while-revalidate=300"),
        ),
    ];
    let Some(w) = ws.filter(|w| w.recorder_enabled && w.deleted_at.is_none()) else {
        return (headers, Json(json!({ "enabled": false }))).into_response();
    };
    let cfg = w
        .replay_config
        .as_ref()
        .map(normalize_recorder_config)
        .unwrap_or_else(|| json!({}));
    (
        headers,
        Json(json!({
            "enabled": true,
            "replayEnabled": cfg.get("replayEnabled").and_then(Value::as_bool) == Some(true),
            "heatmapEnabled": cfg.get("heatmapEnabled").and_then(Value::as_bool) == Some(true),
            "sampleRate": cfg.get("sampleRate").and_then(Value::as_f64).unwrap_or(0.15),
            "heatmapSampleRate": cfg.get("heatmapSampleRate").and_then(Value::as_f64).unwrap_or(0.15),
            "maskLevel": cfg.get("maskLevel").and_then(Value::as_str).unwrap_or("moderate"),
            "maxDuration": cfg.get("maxDuration").and_then(Value::as_i64).unwrap_or(300_000),
            "blockSelector": cfg.get("blockSelector").and_then(Value::as_str).unwrap_or(""),
        })),
    )
        .into_response()
}

// ---- /api/links* ----

pub async fn list_links(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        q.sort_descending.unwrap_or(false),
        &["name", "url", "slug", "createdAt"],
        "name",
    );
    let page = state
        .db
        .list_links_scoped(Some(user.id), None, &lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateLinkBody {
    pub id: Option<Uuid>,
    pub name: String,
    pub url: String,
    pub slug: String,
    pub team_id: Option<Uuid>,
}

pub async fn create_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<CreateLinkBody>,
) -> AppResult<Json<Value>> {
    let (auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if body.name.len() > 100
        || body.slug.len() < 8
        || body.slug.len() > 100
        || body.url.trim().len() > 500
        || !is_valid_link_url(&body.url, state.config.cloud_mode)
    {
        return Err(AppError::bad_request("Invalid URL or link fields."));
    }
    let can = match body.team_id {
        Some(tid) => can_create_team_website(&auth, &state.db, tid).await?,
        None => can_create_website(&auth),
    };
    if !can {
        return Err(AppError::unauthorized());
    }
    if let Some(id) = body.id
        && state
            .db
            .is_entity_id_in_use(id)
            .await
            .map_err(AppError::internal)?
    {
        return Err(AppError::bad_request("ID already in use."));
    }
    let lid = body.id.unwrap_or_else(|| new_uuid(state.config.use_uuidv7));
    let owner_user = if body.team_id.is_some() {
        None
    } else {
        Some(user.id)
    };
    let link = state
        .db
        .create_link(
            lid,
            &body.name,
            body.url.trim(),
            &body.slug,
            owner_user,
            body.team_id,
        )
        .await
        .map_err(|e| {
            if is_slug_err(&e) {
                AppError::bad_request("That slug is already taken.")
            } else {
                AppError::internal(e)
            }
        })?;
    Ok(Json(link.to_json()))
}

pub async fn get_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(link_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let lid = require_uuid(&link_id)?;
    if !can_view_shared_website(&auth, &state.db, lid).await? {
        return Err(AppError::unauthorized());
    }
    let val = state
        .db
        .get_link(lid)
        .await
        .map_err(AppError::internal)?
        .map(|l| l.to_json())
        .unwrap_or(Value::Null);
    Ok(Json(val))
}

#[derive(Debug, Deserialize)]
pub struct UpdateLinkBody {
    pub name: Option<String>,
    pub url: Option<String>,
    pub slug: Option<String>,
}

pub async fn update_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(link_id): Path<String>,
    AppJson(body): AppJson<UpdateLinkBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let lid = require_uuid(&link_id)?;
    if !can_update_entity(&auth, &state.db, lid).await? {
        return Err(AppError::unauthorized());
    }
    if let Some(ref u) = body.url
        && (u.trim().len() > 500 || !is_valid_link_url(u, state.config.cloud_mode))
    {
        return Err(AppError::bad_request("Invalid URL."));
    }
    if let Some(ref s) = body.slug
        && (s.len() < 8 || s.len() > 100)
    {
        return Err(AppError::bad_request("Invalid slug."));
    }
    let updated = state
        .db
        .update_link(
            lid,
            body.name.as_deref(),
            body.url.as_deref().map(str::trim),
            body.slug.as_deref(),
        )
        .await
        .map_err(|e| {
            if is_slug_err(&e) {
                AppError::bad_request("That slug is already taken.")
            } else {
                AppError::internal(e)
            }
        })?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated.to_json()))
}

pub async fn delete_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(link_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let lid = require_uuid(&link_id)?;
    if !can_delete_entity(&auth, &state.db, lid).await? {
        return Err(AppError::unauthorized());
    }
    state
        .db
        .delete_link(lid, state.config.cloud_mode)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

// ---- /api/pixels* ----

pub async fn list_pixels(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        q.sort_descending.unwrap_or(false),
        &["name", "slug", "createdAt"],
        "name",
    );
    let page = state
        .db
        .list_pixels_scoped(Some(user.id), None, &lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePixelBody {
    pub id: Option<Uuid>,
    pub name: String,
    pub slug: String,
    pub team_id: Option<Uuid>,
}

pub async fn create_pixel(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<CreatePixelBody>,
) -> AppResult<Json<Value>> {
    let (auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if body.name.len() > 100 || body.slug.len() < 8 || body.slug.len() > 100 {
        return Err(AppError::bad_request("Invalid pixel fields."));
    }
    let can = match body.team_id {
        Some(tid) => can_create_team_website(&auth, &state.db, tid).await?,
        None => can_create_website(&auth),
    };
    if !can {
        return Err(AppError::unauthorized());
    }
    if let Some(id) = body.id
        && state
            .db
            .is_entity_id_in_use(id)
            .await
            .map_err(AppError::internal)?
    {
        return Err(AppError::bad_request("ID already in use."));
    }
    let pid = body.id.unwrap_or_else(|| new_uuid(state.config.use_uuidv7));
    let owner_user = if body.team_id.is_some() {
        None
    } else {
        Some(user.id)
    };
    let pixel = state
        .db
        .create_pixel(pid, &body.name, &body.slug, owner_user, body.team_id)
        .await
        .map_err(|e| {
            if is_slug_err(&e) {
                AppError::bad_request("That slug is already taken.")
            } else {
                AppError::internal(e)
            }
        })?;
    Ok(Json(pixel.to_json()))
}

pub async fn get_pixel(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(pixel_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let pid = require_uuid(&pixel_id)?;
    if !can_view_shared_website(&auth, &state.db, pid).await? {
        return Err(AppError::unauthorized());
    }
    let val = state
        .db
        .get_pixel(pid)
        .await
        .map_err(AppError::internal)?
        .map(|p| p.to_json())
        .unwrap_or(Value::Null);
    Ok(Json(val))
}

#[derive(Debug, Deserialize)]
pub struct UpdatePixelBody {
    pub name: Option<String>,
    pub slug: Option<String>,
}

pub async fn update_pixel(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(pixel_id): Path<String>,
    AppJson(body): AppJson<UpdatePixelBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let pid = require_uuid(&pixel_id)?;
    if !can_update_entity(&auth, &state.db, pid).await? {
        return Err(AppError::unauthorized());
    }
    if let Some(ref s) = body.slug
        && (s.len() < 8 || s.len() > 100)
    {
        return Err(AppError::bad_request("Invalid slug."));
    }
    let updated = state
        .db
        .update_pixel(pid, body.name.as_deref(), body.slug.as_deref())
        .await
        .map_err(|e| {
            if is_slug_err(&e) {
                AppError::bad_request("That slug is already taken.")
            } else {
                AppError::internal(e)
            }
        })?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated.to_json()))
}

pub async fn delete_pixel(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(pixel_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let pid = require_uuid(&pixel_id)?;
    if !can_delete_entity(&auth, &state.db, pid).await? {
        return Err(AppError::unauthorized());
    }
    state
        .db
        .delete_pixel(pid, state.config.cloud_mode)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

// ---- /api/boards* ----

pub async fn list_boards(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        q.sort_descending.unwrap_or(false),
        &["name", "type", "createdAt"],
        "name",
    );
    let page = state
        .db
        .list_boards_scoped(Some(user.id), None, &lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBoardBody {
    #[serde(rename = "type")]
    pub board_type: String,
    pub name: String,
    pub description: Option<String>,
    pub team_id: Option<Uuid>,
    pub parameters: Option<Value>,
}

pub async fn create_board(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<CreateBoardBody>,
) -> AppResult<Json<Value>> {
    let (auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let Some(norm_type) = normalize_board_type(&body.board_type) else {
        return Err(AppError::bad_request("Invalid board type"));
    };
    if norm_type == "dashboard" || body.name.len() > 100 {
        return Err(AppError::bad_request("Invalid board payload"));
    }
    let can = match body.team_id {
        Some(tid) => can_create_team_website(&auth, &state.db, tid).await?,
        None => can_create_website(&auth),
    };
    if !can {
        return Err(AppError::unauthorized());
    }
    let params = body.parameters.unwrap_or_else(|| json!({}));
    if !can_view_board_entities(&auth, &state.db, norm_type, &params).await? {
        return Err(AppError::bad_request(
            "Board contains inaccessible entities.",
        ));
    }
    validate_board_reports(&state.db, norm_type, &params, false).await?;
    let bid = new_uuid(state.config.use_uuidv7);
    let owner_user = if body.team_id.is_some() {
        None
    } else {
        Some(user.id)
    };
    let board = state
        .db
        .create_board(
            bid,
            norm_type,
            &body.name,
            body.description.as_deref().unwrap_or(""),
            &params,
            owner_user,
            body.team_id,
        )
        .await
        .map_err(AppError::internal)?;
    Ok(Json(board.to_json()))
}

pub async fn get_board(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(board_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let bid = require_uuid(&board_id)?;
    if !can_view_board(&auth, &state.db, bid).await? {
        return Err(AppError::unauthorized());
    }
    let val = state
        .db
        .get_board(bid)
        .await
        .map_err(AppError::internal)?
        .map(|b| b.to_json())
        .unwrap_or(Value::Null);
    Ok(Json(val))
}

#[derive(Debug, Deserialize)]
pub struct UpdateBoardBody {
    #[serde(rename = "type")]
    pub board_type: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub parameters: Option<Value>,
}

pub async fn update_board(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(board_id): Path<String>,
    AppJson(body): AppJson<UpdateBoardBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let bid = require_uuid(&board_id)?;
    if !can_update_entity(&auth, &state.db, bid).await? {
        return Err(AppError::unauthorized());
    }
    if let Some(ref n) = body.name
        && (n.trim().is_empty() || n.len() > 200)
    {
        return Err(AppError::bad_request("Invalid board name"));
    }
    let norm_type = body.board_type.as_deref().and_then(normalize_board_type);
    if body.board_type.is_some() && norm_type.is_none() {
        return Err(AppError::bad_request("Invalid board type"));
    }
    if norm_type.is_some() || body.parameters.is_some() {
        let Some(curr) = state.db.get_board(bid).await.map_err(AppError::internal)? else {
            return Err(AppError::unauthorized());
        };
        let next_t = norm_type.unwrap_or(&curr.board_type);
        let next_p = body.parameters.as_ref().unwrap_or(&curr.parameters);
        if !can_view_board_entities(&auth, &state.db, next_t, next_p).await? {
            return Err(AppError::bad_request(
                "Board contains inaccessible entities.",
            ));
        }
        validate_board_reports(&state.db, next_t, next_p, false).await?;
    }
    let updated = state
        .db
        .update_board(
            bid,
            norm_type,
            body.name.as_deref(),
            body.description.as_deref(),
            body.parameters.as_ref(),
        )
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated.to_json()))
}

pub async fn delete_board(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(board_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let bid = require_uuid(&board_id)?;
    if !can_delete_entity(&auth, &state.db, bid).await? {
        return Err(AppError::unauthorized());
    }
    state
        .db
        .delete_board(bid)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
pub struct CloneBoardBody {
    pub name: Option<String>,
    pub description: Option<String>,
    pub parameters: Option<Value>,
}

pub async fn clone_board(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(board_id): Path<String>,
    AppJson(body): AppJson<CloneBoardBody>,
) -> AppResult<Json<Value>> {
    let (auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let bid = require_uuid(&board_id)?;
    if !can_update_entity(&auth, &state.db, bid).await? {
        return Err(AppError::unauthorized());
    }
    let Some(src) = state.db.get_board(bid).await.map_err(AppError::internal)? else {
        return Err(AppError::unauthorized());
    };
    let Some(src_type) = normalize_board_type(&src.board_type) else {
        return Err(AppError::bad_request("Board cannot be cloned."));
    };
    if src_type == "dashboard" {
        return Err(AppError::bad_request("Board cannot be cloned."));
    }
    let params = body.parameters.unwrap_or_else(|| src.parameters.clone());
    if !can_view_board_entities(&auth, &state.db, src_type, &params).await? {
        return Err(AppError::bad_request(
            "Board contains inaccessible entities.",
        ));
    }
    let params = validate_board_reports(&state.db, src_type, &params, true).await?;
    let owner_user = if src.team_id.is_some() {
        None
    } else {
        Some(src.user_id.unwrap_or(user.id))
    };
    let cloned = state
        .db
        .create_board(
            new_uuid(state.config.use_uuidv7),
            src_type,
            body.name.as_deref().unwrap_or(&src.name),
            body.description.as_deref().unwrap_or(&src.description),
            &params,
            owner_user,
            src.team_id,
        )
        .await
        .map_err(AppError::internal)?;
    Ok(Json(cloned.to_json()))
}

// ---- /api/share* & /{entity}/{id}/shares ----

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateShareBody {
    pub entity_id: Uuid,
    pub share_type: i32,
    pub name: String,
    pub slug: Option<String>,
    pub parameters: Option<Value>,
}

pub async fn create_share(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<CreateShareBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !can_update_entity(&auth, &state.db, body.entity_id).await? {
        return Err(AppError::unauthorized());
    }
    let slug = body.slug.unwrap_or_else(|| random_chars(16));
    let params = body.parameters.unwrap_or_else(|| json!({}));
    let share = state
        .db
        .create_share(
            new_uuid(state.config.use_uuidv7),
            body.entity_id,
            body.share_type,
            &body.name,
            &slug,
            &params,
        )
        .await
        .map_err(|e| {
            if is_slug_err(&e) {
                AppError::bad_request("That slug is already taken.")
            } else {
                AppError::internal(e)
            }
        })?;
    Ok(Json(share_to_json(&share)))
}

pub async fn get_share_by_slug(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> AppResult<Json<Value>> {
    let share = state
        .db
        .find_share_by_slug(&slug)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;

    let mut data = Map::new();
    data.insert("shareId".into(), json!(share.id));
    data.insert("shareType".into(), json!(share.share_type));
    data.insert("parameters".into(), share.parameters.clone());

    match share.share_type {
        entity_type::WEBSITE => {
            if state
                .db
                .get_website(share.entity_id)
                .await
                .map_err(AppError::internal)?
                .is_none()
            {
                return Err(AppError::not_found());
            }
            data.insert("websiteId".into(), json!(share.entity_id));
        }
        entity_type::LINK => {
            if state
                .db
                .get_link(share.entity_id)
                .await
                .map_err(AppError::internal)?
                .is_none()
            {
                return Err(AppError::not_found());
            }
            data.insert("websiteId".into(), json!(share.entity_id));
            data.insert("linkId".into(), json!(share.entity_id));
        }
        entity_type::PIXEL => {
            if state
                .db
                .get_pixel(share.entity_id)
                .await
                .map_err(AppError::internal)?
                .is_none()
            {
                return Err(AppError::not_found());
            }
            data.insert("websiteId".into(), json!(share.entity_id));
            data.insert("pixelId".into(), json!(share.entity_id));
        }
        entity_type::BOARD => {
            let board = state
                .db
                .get_board(share.entity_id)
                .await
                .map_err(AppError::internal)?
                .ok_or_else(AppError::not_found)?;
            let ids = get_board_entity_ids(&board.board_type, &board.parameters);
            let mut ws_ok = Vec::new();
            let mut px_ok = Vec::new();
            let mut lk_ok = Vec::new();
            for wid in ids.website_ids {
                if let Some(w) = state
                    .db
                    .get_website(wid)
                    .await
                    .map_err(AppError::internal)?
                    && w.deleted_at.is_none()
                    && owner_can_share_entity(
                        &state.db,
                        board.user_id,
                        board.team_id,
                        w.user_id,
                        w.team_id,
                    )
                    .await?
                {
                    ws_ok.push(wid);
                }
            }
            for pid in ids.pixel_ids {
                if let Some(p) = state.db.get_pixel(pid).await.map_err(AppError::internal)?
                    && owner_can_share_entity(
                        &state.db,
                        board.user_id,
                        board.team_id,
                        p.user_id,
                        p.team_id,
                    )
                    .await?
                {
                    px_ok.push(pid);
                }
            }
            for lid in ids.link_ids {
                if let Some(l) = state.db.get_link(lid).await.map_err(AppError::internal)?
                    && owner_can_share_entity(
                        &state.db,
                        board.user_id,
                        board.team_id,
                        l.user_id,
                        l.team_id,
                    )
                    .await?
                {
                    lk_ok.push(lid);
                }
            }
            data.insert("boardId".into(), json!(share.entity_id));
            data.insert("websiteIds".into(), json!(ws_ok));
            data.insert("pixelIds".into(), json!(px_ok));
            data.insert("linkIds".into(), json!(lk_ok));
        }
        _ => return Err(AppError::not_found()),
    }

    let mut jwt_claims = data.clone();
    jwt_claims.insert("type".into(), json!(SHARE_TOKEN_TYPE));
    let token = create_token(&Value::Object(jwt_claims), &state.config.derived_secret)
        .map_err(AppError::internal)?;
    data.insert("token".into(), json!(token));

    Ok(Json(Value::Object(data)))
}

pub async fn get_share_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(share_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let sid = require_uuid(&share_id)?;
    let share = state
        .db
        .find_share_by_id(sid)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    if !can_view_entity(&auth, &state.db, share.entity_id).await? {
        return Err(AppError::unauthorized());
    }
    Ok(Json(share_to_json(&share)))
}

#[derive(Debug, Deserialize)]
pub struct UpdateShareBody {
    pub name: String,
    pub slug: String,
    pub parameters: Option<Value>,
}

pub async fn update_share_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(share_id): Path<String>,
    AppJson(body): AppJson<UpdateShareBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let sid = require_uuid(&share_id)?;
    let share = state
        .db
        .find_share_by_id(sid)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    if !can_update_entity(&auth, &state.db, share.entity_id).await? {
        return Err(AppError::unauthorized());
    }
    let params = body.parameters.unwrap_or(share.parameters);
    let updated = state
        .db
        .update_share(sid, &body.name, &body.slug, &params)
        .await
        .map_err(|e| {
            if is_slug_err(&e) {
                AppError::bad_request("That slug is already taken.")
            } else {
                AppError::internal(e)
            }
        })?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(share_to_json(&updated)))
}

pub async fn delete_share_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(share_id): Path<String>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let sid = require_uuid(&share_id)?;
    let share = state
        .db
        .find_share_by_id(sid)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    if !can_delete_entity(&auth, &state.db, share.entity_id).await? {
        return Err(AppError::unauthorized());
    }
    state
        .db
        .delete_share(sid)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
pub struct CreateEntityShareBody {
    pub name: String,
    pub parameters: Option<Value>,
}

async fn list_entity_shares_inner(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
    entity_id: &str,
    q: PagingQuery,
) -> AppResult<Json<Value>> {
    let auth = require_auth(headers, path, &state.config, &state.db, false).await?;
    let eid = require_uuid(entity_id)?;
    if !can_view_authenticated_website(&auth, &state.db, eid).await? {
        return Err(AppError::unauthorized());
    }
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        true,
        &["createdAt"],
        "createdAt",
    );
    let page = state
        .db
        .list_shares_by_entity(eid, &lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

async fn create_entity_share_inner(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
    entity_id: &str,
    share_type: i32,
    body: CreateEntityShareBody,
) -> AppResult<Json<Value>> {
    let auth = require_auth(headers, path, &state.config, &state.db, false).await?;
    let eid = require_uuid(entity_id)?;
    if !can_update_entity(&auth, &state.db, eid).await? {
        return Err(AppError::unauthorized());
    }
    let share = state
        .db
        .create_share(
            new_uuid(state.config.use_uuidv7),
            eid,
            share_type,
            &body.name,
            &random_chars(16),
            &body.parameters.unwrap_or_else(|| json!({})),
        )
        .await
        .map_err(AppError::internal)?;
    Ok(Json(share_to_json(&share)))
}

pub async fn website_shares_get(
    State(s): State<AppState>,
    h: HeaderMap,
    OriginalUri(u): OriginalUri,
    Path(id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    list_entity_shares_inner(&s, &h, u.path(), &id, q).await
}
pub async fn website_shares_post(
    State(s): State<AppState>,
    h: HeaderMap,
    OriginalUri(u): OriginalUri,
    Path(id): Path<String>,
    AppJson(b): AppJson<CreateEntityShareBody>,
) -> AppResult<Json<Value>> {
    create_entity_share_inner(&s, &h, u.path(), &id, entity_type::WEBSITE, b).await
}
pub async fn link_shares_get(
    State(s): State<AppState>,
    h: HeaderMap,
    OriginalUri(u): OriginalUri,
    Path(id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    list_entity_shares_inner(&s, &h, u.path(), &id, q).await
}
pub async fn link_shares_post(
    State(s): State<AppState>,
    h: HeaderMap,
    OriginalUri(u): OriginalUri,
    Path(id): Path<String>,
    AppJson(b): AppJson<CreateEntityShareBody>,
) -> AppResult<Json<Value>> {
    create_entity_share_inner(&s, &h, u.path(), &id, entity_type::LINK, b).await
}
pub async fn pixel_shares_get(
    State(s): State<AppState>,
    h: HeaderMap,
    OriginalUri(u): OriginalUri,
    Path(id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    list_entity_shares_inner(&s, &h, u.path(), &id, q).await
}
pub async fn pixel_shares_post(
    State(s): State<AppState>,
    h: HeaderMap,
    OriginalUri(u): OriginalUri,
    Path(id): Path<String>,
    AppJson(b): AppJson<CreateEntityShareBody>,
) -> AppResult<Json<Value>> {
    create_entity_share_inner(&s, &h, u.path(), &id, entity_type::PIXEL, b).await
}
pub async fn board_shares_get(
    State(s): State<AppState>,
    h: HeaderMap,
    OriginalUri(u): OriginalUri,
    Path(id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    list_entity_shares_inner(&s, &h, u.path(), &id, q).await
}
pub async fn board_shares_post(
    State(s): State<AppState>,
    h: HeaderMap,
    OriginalUri(u): OriginalUri,
    Path(id): Path<String>,
    AppJson(b): AppJson<CreateEntityShareBody>,
) -> AppResult<Json<Value>> {
    create_entity_share_inner(&s, &h, u.path(), &id, entity_type::BOARD, b).await
}

// ---- /api/websites/{websiteId}/annotations* ----

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationsQuery {
    pub start_at: Option<String>,
    pub end_at: Option<String>,
    pub search: Option<String>,
    #[serde(default, deserialize_with = "crate::extract::de_opt_u64")]
    pub page: Option<u64>,
    #[serde(default, deserialize_with = "crate::extract::de_opt_u64")]
    pub page_size: Option<u64>,
}

fn parse_dt_param(v: &Value) -> Option<DateTime<Utc>> {
    match v {
        Value::String(s) => {
            if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
                return Some(dt.with_timezone(&Utc));
            }
            if let Ok(ms) = s.parse::<i64>() {
                return DateTime::<Utc>::from_timestamp_millis(ms);
            }
            None
        }
        Value::Number(n) => n.as_i64().and_then(DateTime::<Utc>::from_timestamp_millis),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationBody {
    pub date: Value,
    #[serde(default = "default_true")]
    pub all_day: bool,
    pub note: String,
}
fn default_true() -> bool {
    true
}

pub async fn list_annotations(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(website_id): Path<String>,
    AppQuery(q): AppQuery<AnnotationsQuery>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    if !can_view_shared_website_filters(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let start = q
        .start_at
        .and_then(|s| s.parse::<i64>().ok())
        .and_then(DateTime::<Utc>::from_timestamp_millis);
    let end = q
        .end_at
        .and_then(|s| s.parse::<i64>().ok())
        .and_then(DateTime::<Utc>::from_timestamp_millis);
    let lq = ListQuery::normalized(q.page, q.page_size, q.search, None, true, &["date"], "date");
    let page = state
        .db
        .list_annotations(wid, start, end, &lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

pub async fn create_annotation(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(website_id): Path<String>,
    AppJson(body): AppJson<AnnotationBody>,
) -> AppResult<Json<Value>> {
    let (auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let date = parse_dt_param(&body.date).ok_or_else(|| AppError::bad_request("Invalid date"))?;
    if body.note.trim().is_empty() || body.note.len() > 500 {
        return Err(AppError::bad_request("Invalid annotation note"));
    }
    let res = state
        .db
        .create_annotation(
            new_uuid(state.config.use_uuidv7),
            wid,
            user.id,
            date,
            body.all_day,
            &body.note,
        )
        .await
        .map_err(AppError::internal)?;
    Ok(Json(res))
}

pub async fn get_annotation(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path((website_id, annotation_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    let aid = require_uuid(&annotation_id)?;
    if !can_view_shared_website_filters(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let a = state
        .db
        .get_annotation(wid, aid)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(a))
}

pub async fn update_annotation(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path((website_id, annotation_id)): Path<(String, String)>,
    AppJson(body): AppJson<AnnotationBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    let aid = require_uuid(&annotation_id)?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    if state
        .db
        .get_annotation(wid, aid)
        .await
        .map_err(AppError::internal)?
        .is_none()
    {
        return Err(AppError::not_found());
    }
    let date = parse_dt_param(&body.date).ok_or_else(|| AppError::bad_request("Invalid date"))?;
    let updated = state
        .db
        .update_annotation(wid, aid, date, body.all_day, &body.note)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated))
}

pub async fn delete_annotation(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path((website_id, annotation_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    let aid = require_uuid(&annotation_id)?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    if state
        .db
        .get_annotation(wid, aid)
        .await
        .map_err(AppError::internal)?
        .is_none()
    {
        return Err(AppError::not_found());
    }
    state
        .db
        .delete_annotation(aid)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

// ---- /api/websites/{websiteId}/segments* ----

#[derive(Debug, Deserialize)]
pub struct SegmentsQuery {
    #[serde(rename = "type")]
    pub seg_type: String,
    pub search: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SegmentBody {
    #[serde(rename = "type")]
    pub seg_type: String,
    pub name: String,
    pub parameters: Value,
}

fn validate_segment_body(seg_type: &str, name: &str, params: &Value) -> AppResult<()> {
    const VALID_OPS: &[&str] = &[
        "eq", "neq", "s", "ns", "c", "dnc", "re", "nre", "t", "f", "gt", "lt", "gte", "lte", "bf",
        "af",
    ];
    if !matches!(seg_type, "segment" | "cohort") {
        return Err(AppError::bad_request("Invalid segment type"));
    }
    if name.trim().is_empty() || name.len() > 200 {
        return Err(AppError::bad_request("Invalid segment name"));
    }
    if let Some(filters) = params.get("filters").and_then(Value::as_array) {
        for f in filters {
            if let Some(op) = f.get("operator").and_then(Value::as_str)
                && !VALID_OPS.contains(&op)
            {
                return Err(AppError::bad_request(format!(
                    "Invalid filter operator: {op}"
                )));
            }
        }
    }
    if seg_type == "cohort" {
        if let Some(spf) = params
            .get("sessionPropertyFilters")
            .and_then(Value::as_array)
            && !spf.is_empty()
        {
            return Err(AppError::bad_request(
                "Session property filters are only supported for segments.",
            ));
        }
        let has_action_type = params
            .get("action")
            .and_then(|a| a.get("type"))
            .and_then(Value::as_str)
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        let has_action_val = params
            .get("action")
            .and_then(|a| a.get("value"))
            .and_then(Value::as_str)
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        let has_date_range = params
            .get("dateRange")
            .map(|d| !d.is_null())
            .unwrap_or(false);
        if !has_action_type || !has_action_val || !has_date_range {
            return Err(AppError::bad_request(
                "Cohorts require an action type, action value, and date range.",
            ));
        }
    }
    Ok(())
}

pub async fn list_segments(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(website_id): Path<String>,
    AppQuery(q): AppQuery<SegmentsQuery>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    if !can_view_shared_website_filters(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    if !matches!(q.seg_type.as_str(), "segment" | "cohort") {
        return Err(AppError::bad_request("Invalid segment type"));
    }
    let page = state
        .db
        .list_segments(wid, &q.seg_type, q.search.as_deref())
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

pub async fn create_segment(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(website_id): Path<String>,
    AppJson(body): AppJson<SegmentBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    validate_segment_body(&body.seg_type, &body.name, &body.parameters)?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let res = state
        .db
        .create_segment(
            new_uuid(state.config.use_uuidv7),
            wid,
            &body.seg_type,
            &body.name,
            &body.parameters,
        )
        .await
        .map_err(AppError::internal)?;
    Ok(Json(res))
}

pub async fn get_segment(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path((website_id, segment_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    let sid = require_uuid(&segment_id)?;
    if !can_view_shared_website_filters(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    let seg = state
        .db
        .get_segment(wid, sid)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(seg))
}

pub async fn update_segment(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path((website_id, segment_id)): Path<(String, String)>,
    AppJson(body): AppJson<SegmentBody>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    let sid = require_uuid(&segment_id)?;
    validate_segment_body(&body.seg_type, &body.name, &body.parameters)?;
    if !can_update_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    if state
        .db
        .get_segment(wid, sid)
        .await
        .map_err(AppError::internal)?
        .is_none()
    {
        return Err(AppError::not_found());
    }
    let updated = state
        .db
        .update_segment(wid, sid, &body.seg_type, &body.name, &body.parameters)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated))
}

pub async fn delete_segment(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path((website_id, segment_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let auth = require_auth(&headers, uri.path(), &state.config, &state.db, false).await?;
    let wid = require_uuid(&website_id)?;
    let sid = require_uuid(&segment_id)?;
    if !can_delete_website(&auth, &state.db, wid).await? {
        return Err(AppError::unauthorized());
    }
    if state
        .db
        .get_segment(wid, sid)
        .await
        .map_err(AppError::internal)?
        .is_none()
    {
        return Err(AppError::not_found());
    }
    state
        .db
        .delete_segment(sid)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

pub(crate) async fn validate_board_reports(
    db: &umami_db::DbPools,
    kind: &str,
    parameters: &Value,
    cloning: bool,
) -> AppResult<Value> {
    let mut result = parameters.clone();
    let mut reports = std::collections::HashMap::new();
    let Some(rows) = result.get_mut("rows").and_then(Value::as_array_mut) else {
        return Ok(result);
    };
    for row in rows {
        let Some(columns) = row.get_mut("columns").and_then(Value::as_array_mut) else {
            continue;
        };
        for column in columns {
            let Some(component) = column.get_mut("component") else {
                continue;
            };
            let expected = match component["type"].as_str() {
                Some("Funnel") => "funnel",
                Some("Goal") => "goal",
                _ => continue,
            };
            let id = &component["props"]["reportId"];
            if id.is_null() || id == "" {
                continue;
            }
            let website = match kind {
                "website" => parameters["websiteId"].as_str(),
                "link" | "pixel" => None,
                _ if component["entityType"] == "website" => component["entityId"].as_str(),
                _ if component["entityType"].is_string() => None,
                _ => component["websiteId"].as_str(),
            };
            if let (Some(wid), Some(rid)) =
                (website, id.as_str().and_then(|s| Uuid::parse_str(s).ok()))
            {
                if let std::collections::hash_map::Entry::Vacant(entry) = reports.entry(rid) {
                    entry.insert(db.get_report(rid).await.map_err(AppError::internal)?);
                }
                if reports[&rid]
                    .as_ref()
                    .is_some_and(|r| r["type"] == expected && r["websiteId"] == wid)
                {
                    continue;
                }
            }
            if !cloning {
                return Err(AppError::bad_request(
                    "Board contains invalid saved reports.",
                ));
            }
            if let Some(props) = component["props"].as_object_mut() {
                props.remove("reportId");
                if props.is_empty()
                    && let Some(obj) = component.as_object_mut()
                {
                    obj.remove("props");
                }
            }
        }
    }
    Ok(result)
}

pub(crate) async fn redact_share_slugs(
    auth: &umami_auth::AuthContext,
    db: &umami_db::DbPools,
    rows: &mut [Value],
) -> AppResult<()> {
    for row in rows {
        if !row["shareId"].is_null()
            && !can_update_website(
                auth,
                db,
                require_uuid(row["id"].as_str().unwrap_or_default())?,
            )
            .await?
        {
            row["shareId"] = Value::Null;
        }
    }
    Ok(())
}
