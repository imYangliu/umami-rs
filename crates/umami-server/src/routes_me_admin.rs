use axum::Json;
use axum::extract::{OriginalUri, Path, State};
use http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use umami_auth::permissions::{
    can_create_team, can_delete_team, can_delete_team_user, can_update_team, can_update_user,
    can_view_team, can_view_user,
};
use umami_auth::{mint_session_token, require_user};
use umami_core::constants::roles;
use umami_core::crypto::{generate_api_key, get_api_key_prefix, hash_api_key, random_chars};
use umami_core::helpers::new_uuid;
use umami_core::permissions::team_role_rank;
use umami_core::{AppError, AppResult};
use umami_db::assets_repo::WebsiteListScope;
use umami_db::crud_util::ListQuery;
use uuid::Uuid;

use crate::AppState;
use crate::extract::{AppJson, AppQuery, PagingQuery, require_uuid};

fn is_valid_user_role(role: &str) -> bool {
    matches!(role, roles::ADMIN | roles::USER | roles::VIEW_ONLY)
}

// ---- /api/auth/sso ----

pub async fn auth_sso(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> AppResult<Json<Value>> {
    let _ = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    Err(AppError::internal("Redis is disabled"))
}

// ---- /api/me/* ----

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordBody {
    pub current_password: String,
    pub new_password: String,
}

pub async fn change_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<ChangePasswordBody>,
) -> AppResult<Json<Value>> {
    let (_auth, user_pub) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if body.new_password.len() < 8 {
        return Err(AppError::bad_request(
            "Password must be at least 8 characters",
        ));
    }
    let user = state
        .db
        .find_user_by_id(user_pub.id)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    if !umami_auth::check_password(body.current_password, &user.password_hash).await? {
        return Err(AppError::bad_request("Current password is incorrect"));
    }
    let new_hash = umami_auth::hash_password(body.new_password).await?;
    let updated = state
        .db
        .update_user(
            user.id,
            None,
            Some(&new_hash),
            None,
            Some(&user.password_hash),
        )
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;

    let mut updated_user = user;
    updated_user.password_hash = new_hash;
    let token = mint_session_token(&updated_user, false, &state.config.derived_secret).await?;

    let mut out = updated;
    out["token"] = json!(token);
    Ok(Json(out))
}

pub async fn me_websites(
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

pub async fn me_teams(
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
        &["name", "createdAt", "updatedAt"],
        "name",
    );
    let mut page = state
        .db
        .list_user_teams_paged(user.id, &lq)
        .await
        .map_err(AppError::internal)?;
    for team in &mut page.data {
        let id = require_uuid(team["id"].as_str().unwrap_or_default())?;
        if !can_update_team(&auth, &state.db, id).await?
            && let Some(obj) = team.as_object_mut()
        {
            obj.remove("accessCode");
        }
    }
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

pub async fn list_api_keys(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> AppResult<Json<Vec<Value>>> {
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let keys = state
        .db
        .list_user_api_keys(user.id)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(keys))
}

#[derive(Debug, Deserialize)]
pub struct CreateApiKeyBody {
    pub name: String,
}

pub async fn create_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<CreateApiKeyBody>,
) -> AppResult<Json<Value>> {
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let name = body.name.trim();
    if name.is_empty() || name.len() > 255 {
        return Err(AppError::bad_request("Invalid API key name"));
    }
    let raw_key = generate_api_key();
    let mut created = state
        .db
        .create_api_key(
            new_uuid(state.config.use_uuidv7),
            user.id,
            name,
            &hash_api_key(&raw_key),
            &get_api_key_prefix(&raw_key),
        )
        .await
        .map_err(AppError::internal)?;
    created["key"] = json!(raw_key);
    Ok(Json(created))
}

pub async fn delete_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(key_id): Path<String>,
) -> AppResult<Json<Value>> {
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let key_uuid = Uuid::parse_str(&key_id).map_err(|_| AppError::not_found())?;
    let deleted = state
        .db
        .delete_api_key(key_uuid, user.id)
        .await
        .map_err(AppError::internal)?;
    if deleted == 0 {
        return Err(AppError::not_found());
    }
    Ok(Json(json!({ "ok": true })))
}

// ---- /api/dashboard ----

pub async fn get_dashboard(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> AppResult<Json<Value>> {
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let board = state
        .db
        .get_board(user.id)
        .await
        .map_err(AppError::internal)?;
    if let Some(b) = board {
        if b.user_id != Some(user.id) {
            return Err(AppError::unauthorized());
        }
        return Ok(Json(b.to_json()));
    }
    Ok(Json(Value::Null))
}

#[derive(Debug, Deserialize)]
pub struct SaveDashboardBody {
    pub name: Option<String>,
    pub description: Option<String>,
    pub parameters: Option<Value>,
}

pub async fn save_dashboard(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<SaveDashboardBody>,
) -> AppResult<Json<Value>> {
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if let Some(ref n) = body.name
        && n.len() > 200
    {
        return Err(AppError::bad_request("Invalid dashboard name"));
    }
    let existing = state
        .db
        .get_board(user.id)
        .await
        .map_err(AppError::internal)?;
    if let Some(ref b) = existing
        && b.user_id != Some(user.id)
    {
        return Err(AppError::unauthorized());
    }
    let params = body.parameters.unwrap_or_else(|| json!({}));
    if !params.is_object() {
        return Err(AppError::bad_request("parameters must be an object"));
    }
    crate::routes_assets::validate_board_reports(
        &state.db,
        existing
            .as_ref()
            .map_or("dashboard", |b| b.board_type.as_str()),
        &params,
        false,
    )
    .await?;
    let row = if existing.is_some() {
        state
            .db
            .update_board(
                user.id,
                None,
                body.name.as_deref(),
                body.description.as_deref(),
                Some(&params),
            )
            .await
            .map_err(AppError::internal)?
            .ok_or_else(AppError::not_found)?
    } else {
        state
            .db
            .create_board(
                user.id,
                "dashboard",
                body.name.as_deref().unwrap_or(""),
                body.description.as_deref().unwrap_or(""),
                &params,
                Some(user.id),
                None,
            )
            .await
            .map_err(AppError::internal)?
    };
    Ok(Json(row.to_json()))
}

// ---- /api/users/* ----

#[derive(Debug, Deserialize)]
pub struct CreateUserBody {
    pub id: Option<Uuid>,
    pub username: String,
    pub password: String,
    pub role: Option<String>,
}

pub async fn create_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<CreateUserBody>,
) -> AppResult<Json<Value>> {
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    let role = body.role.as_deref().unwrap_or(roles::USER);
    if body.username.trim().is_empty()
        || body.username.len() > 255
        || body.password.len() < 8
        || body.password.len() > 255
        || !is_valid_user_role(role)
    {
        return Err(AppError::bad_request("Invalid user payload"));
    }
    if state
        .db
        .user_exists_any_by_username_ci(&body.username)
        .await
        .map_err(AppError::internal)?
    {
        return Err(AppError::bad_request("User already exists"));
    }
    let id = body.id.unwrap_or_else(|| new_uuid(state.config.use_uuidv7));
    let pw_hash = umami_auth::hash_password(body.password).await?;
    let user = state
        .db
        .create_user(id, &body.username.to_lowercase(), &pw_hash, role)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(user))
}

pub async fn get_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(user_id): Path<String>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let uid = require_uuid(&user_id)?;
    if !can_view_user(&auth, uid) {
        return Err(AppError::unauthorized());
    }
    let val = state
        .db
        .get_user_public_json(uid)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(val))
}

#[derive(Debug, Deserialize)]
pub struct UpdateUserBody {
    pub username: Option<String>,
    pub password: Option<String>,
    pub role: Option<String>,
}

pub async fn update_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(user_id): Path<String>,
    AppJson(body): AppJson<UpdateUserBody>,
) -> AppResult<Json<Value>> {
    let (auth, actor) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let uid = require_uuid(&user_id)?;
    if !can_update_user(&auth, uid) {
        return Err(AppError::unauthorized());
    }
    if let Some(ref p) = body.password
        && (p.len() < 8 || p.len() > 255)
    {
        return Err(AppError::bad_request("Invalid password length"));
    }
    if let Some(ref r) = body.role
        && !is_valid_user_role(r)
    {
        return Err(AppError::bad_request("Invalid role"));
    }
    let existing = state
        .db
        .find_user_by_id(uid)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;

    let next_username = if actor.is_admin {
        body.username.as_deref().map(|s| s.to_lowercase())
    } else {
        None
    };
    if let Some(ref nu) = next_username
        && nu != &existing.username
        && let Some(other) = state
            .db
            .find_user_by_username_ci(nu)
            .await
            .map_err(AppError::internal)?
        && other.id != uid
    {
        return Err(AppError::bad_request("User already exists"));
    }
    let next_pw = match body.password {
        Some(p) if actor.is_admin => Some(umami_auth::hash_password(p).await?),
        _ => None,
    };
    let next_role = if actor.is_admin {
        body.role.as_deref()
    } else {
        None
    };

    let updated = state
        .db
        .update_user(
            uid,
            next_username.as_deref(),
            next_pw.as_deref(),
            next_role,
            None,
        )
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated))
}

pub async fn delete_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(user_id): Path<String>,
) -> AppResult<Json<Value>> {
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    let uid = require_uuid(&user_id)?;
    if uid == actor.id {
        return Err(AppError::bad_request("You cannot delete yourself."));
    }
    state
        .db
        .delete_user(uid, state.config.cloud_mode)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn user_websites(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(user_id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (auth, actor) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let uid = require_uuid(&user_id)?;
    if !actor.is_admin && actor.id != uid {
        return Err(AppError::unauthorized());
    }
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
        WebsiteListScope::UserInclTeams(uid)
    } else {
        WebsiteListScope::User(uid)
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

pub async fn user_teams(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(user_id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (auth, actor) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let uid = require_uuid(&user_id)?;
    if !actor.is_admin && actor.id != uid {
        return Err(AppError::unauthorized());
    }
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        q.sort_descending.unwrap_or(false),
        &["name", "createdAt", "updatedAt"],
        "name",
    );
    let mut page = state
        .db
        .list_user_teams_paged(uid, &lq)
        .await
        .map_err(AppError::internal)?;
    for team in &mut page.data {
        let id = require_uuid(team["id"].as_str().unwrap_or_default())?;
        if !can_update_team(&auth, &state.db, id).await?
            && let Some(obj) = team.as_object_mut()
        {
            obj.remove("accessCode");
        }
    }
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

// ---- /api/teams/* ----

pub async fn list_teams(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    me_teams(State(state), headers, OriginalUri(uri), AppQuery(q)).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTeamBody {
    pub name: String,
    pub owner_id: Option<Uuid>,
}

pub async fn create_team(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<CreateTeamBody>,
) -> AppResult<Json<Value>> {
    let (auth, actor) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !can_create_team(&auth) {
        return Err(AppError::unauthorized());
    }
    if body.name.is_empty() || body.name.len() > 50 {
        return Err(AppError::bad_request("Invalid team name"));
    }
    let owner_id = if actor.is_admin {
        body.owner_id.unwrap_or(actor.id)
    } else {
        actor.id
    };
    let team_id = new_uuid(state.config.use_uuidv7);
    let access_code = format!("team_{}", random_chars(16));
    let created = state
        .db
        .create_team(team_id, &body.name, &access_code, owner_id)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(created))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinTeamBody {
    pub access_code: String,
}

pub async fn join_team(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<JoinTeamBody>,
) -> AppResult<Json<Value>> {
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let team_id = state
        .db
        .find_team_id_by_access_code(&body.access_code)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(|| {
            AppError::new(
                http::StatusCode::NOT_FOUND,
                "team-not-found",
                "Team not found.",
            )
        })?;
    if state
        .db
        .get_team_user(team_id, actor.id)
        .await
        .map_err(AppError::internal)?
        .is_some()
    {
        return Err(AppError::bad_request("User is already a team member."));
    }
    let tu = state
        .db
        .create_team_user(team_id, actor.id, roles::TEAM_MEMBER)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(tu))
}

pub async fn get_team(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    if !can_view_team(&auth, &state.db, tid).await? {
        return Err(AppError::unauthorized());
    }
    let mut team = state
        .db
        .get_team_json(tid)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(|| {
            AppError::new(http::StatusCode::NOT_FOUND, "not-found", "Team not found.")
        })?;
    if !can_update_team(&auth, &state.db, tid).await?
        && let Some(obj) = team.as_object_mut()
    {
        obj.remove("accessCode");
    }
    Ok(Json(team))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTeamBody {
    pub name: Option<String>,
    pub access_code: Option<String>,
}

pub async fn update_team(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
    AppJson(body): AppJson<UpdateTeamBody>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    if !can_update_team(&auth, &state.db, tid).await? {
        return Err(AppError::new(
            http::StatusCode::UNAUTHORIZED,
            "unauthorized",
            "You must be the owner/manager of this team.",
        ));
    }
    let updated = state
        .db
        .update_team(tid, body.name.as_deref(), body.access_code.as_deref())
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated))
}

pub async fn delete_team(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    if !can_delete_team(&auth, &state.db, tid).await? {
        return Err(AppError::new(
            http::StatusCode::UNAUTHORIZED,
            "unauthorized",
            "You must be the owner/manager of this team.",
        ));
    }
    state
        .db
        .delete_team(tid, state.config.cloud_mode)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn list_team_users(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    if !can_view_team(&auth, &state.db, tid).await? {
        return Err(AppError::new(
            http::StatusCode::UNAUTHORIZED,
            "unauthorized",
            "You must be a member of this team.",
        ));
    }
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        false,
        &["createdAt"],
        "createdAt",
    );
    let page = state
        .db
        .list_team_users(tid, &lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddTeamUserBody {
    pub user_id: Uuid,
    pub role: String,
}

pub async fn add_team_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
    AppJson(body): AppJson<AddTeamUserBody>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    if !can_update_team(&auth, &state.db, tid).await? {
        return Err(AppError::new(
            http::StatusCode::UNAUTHORIZED,
            "unauthorized",
            "You must be the owner/manager of this team.",
        ));
    }
    if !matches!(
        body.role.as_str(),
        roles::TEAM_MANAGER | roles::TEAM_MEMBER | roles::TEAM_VIEW_ONLY
    ) {
        return Err(AppError::bad_request("Invalid team role"));
    }
    if state
        .db
        .get_team_user(tid, body.user_id)
        .await
        .map_err(AppError::internal)?
        .is_some()
    {
        return Err(AppError::bad_request(
            "User is already a member of the Team.",
        ));
    }
    let created = state
        .db
        .create_team_user(tid, body.user_id, &body.role)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(created))
}

pub async fn get_team_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path((team_id, user_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    let uid = require_uuid(&user_id)?;
    if !can_update_team(&auth, &state.db, tid).await? {
        return Err(AppError::new(
            http::StatusCode::UNAUTHORIZED,
            "unauthorized",
            "You must be the owner/manager of this team.",
        ));
    }
    let tu = state
        .db
        .get_team_user(tid, uid)
        .await
        .map_err(AppError::internal)?
        .unwrap_or(Value::Null);
    Ok(Json(tu))
}

#[derive(Debug, Deserialize)]
pub struct UpdateTeamUserBody {
    pub role: String,
}

pub async fn update_team_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path((team_id, user_id)): Path<(String, String)>,
    AppJson(body): AppJson<UpdateTeamUserBody>,
) -> AppResult<Json<Value>> {
    let (auth, actor) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    let uid = require_uuid(&user_id)?;
    if !can_update_team(&auth, &state.db, tid).await? {
        return Err(AppError::new(
            http::StatusCode::UNAUTHORIZED,
            "unauthorized",
            "You must be the owner/manager of this team.",
        ));
    }
    if !matches!(
        body.role.as_str(),
        roles::TEAM_MANAGER | roles::TEAM_MEMBER | roles::TEAM_VIEW_ONLY
    ) {
        return Err(AppError::bad_request("Invalid team role"));
    }
    let target = state
        .db
        .get_team_user(tid, uid)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(|| AppError::bad_request("The User does not exists on this team."))?;

    if !actor.is_admin {
        let actor_role = state
            .db
            .get_team_user_role(tid, actor.id)
            .await
            .map_err(AppError::internal)?;
        let actor_rank = actor_role.as_deref().and_then(team_role_rank).unwrap_or(0) as i32;
        let target_rank = target["role"]
            .as_str()
            .and_then(team_role_rank)
            .unwrap_or(0) as i32;
        if actor_rank <= target_rank {
            return Err(AppError::new(
                http::StatusCode::UNAUTHORIZED,
                "unauthorized",
                "You do not have permission to modify this user.",
            ));
        }
    }

    let tu_id = target["id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(AppError::not_found)?;
    let updated = state
        .db
        .update_team_user_role(tu_id, &body.role)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(updated))
}

pub async fn delete_team_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path((team_id, user_id)): Path<(String, String)>,
) -> AppResult<Json<Value>> {
    let (auth, actor) = require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    let uid = require_uuid(&user_id)?;
    if !can_delete_team_user(&auth, &state.db, tid, uid).await? {
        return Err(AppError::new(
            http::StatusCode::UNAUTHORIZED,
            "unauthorized",
            "You must be the owner/manager of this team.",
        ));
    }
    let target = state
        .db
        .get_team_user(tid, uid)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(|| AppError::bad_request("The User does not exists on this team."))?;

    let target_role = target["role"].as_str().unwrap_or("");
    if !actor.is_admin && target_role == roles::TEAM_OWNER {
        return Err(AppError::new(
            http::StatusCode::UNAUTHORIZED,
            "unauthorized",
            "You do not have permission to remove this user.",
        ));
    }
    if !actor.is_admin && uid != actor.id {
        let actor_role = state
            .db
            .get_team_user_role(tid, actor.id)
            .await
            .map_err(AppError::internal)?;
        let actor_rank = actor_role.as_deref().and_then(team_role_rank).unwrap_or(0) as i32;
        let target_rank = team_role_rank(target_role).unwrap_or(0) as i32;
        if actor_rank <= target_rank {
            return Err(AppError::new(
                http::StatusCode::UNAUTHORIZED,
                "unauthorized",
                "You do not have permission to remove this user.",
            ));
        }
    }

    state
        .db
        .delete_team_user(tid, uid)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn team_websites(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    if !can_view_team(&auth, &state.db, tid).await? {
        return Err(AppError::unauthorized());
    }
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        q.sort_descending.unwrap_or(false),
        &["name", "domain", "createdAt"],
        "name",
    );
    let mut page = state
        .db
        .list_websites_scoped(WebsiteListScope::Team(tid), &lq)
        .await
        .map_err(AppError::internal)?;
    crate::routes_assets::redact_share_slugs(&auth, &state.db, &mut page.data).await?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

pub async fn team_links(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    if !can_view_team(&auth, &state.db, tid).await? {
        return Err(AppError::unauthorized());
    }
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
        .list_links_scoped(None, Some(tid), &lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

pub async fn team_pixels(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    if !can_view_team(&auth, &state.db, tid).await? {
        return Err(AppError::unauthorized());
    }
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
        .list_pixels_scoped(None, Some(tid), &lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

pub async fn team_boards(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (auth, _actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    let tid = require_uuid(&team_id)?;
    if !can_view_team(&auth, &state.db, tid).await? {
        return Err(AppError::unauthorized());
    }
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
        .list_boards_scoped(None, Some(tid), &lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

// ---- /api/admin/* ----

pub async fn admin_users(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        q.sort_descending.unwrap_or(true),
        &["username", "role", "createdAt", "updatedAt"],
        "createdAt",
    );
    let page = state
        .db
        .list_admin_users(&lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

pub async fn admin_teams(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        q.sort_descending.unwrap_or(true),
        &["name", "createdAt", "updatedAt"],
        "createdAt",
    );
    let page = state
        .db
        .list_admin_teams(&lq)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

pub async fn admin_websites(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppQuery(q): AppQuery<PagingQuery>,
) -> AppResult<Json<Value>> {
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    let lq = ListQuery::normalized(
        q.page,
        q.page_size,
        q.search,
        q.order_by,
        q.sort_descending.unwrap_or(true),
        &["name", "domain", "createdAt", "updatedAt"],
        "createdAt",
    );
    let mut page = state
        .db
        .list_websites_scoped(WebsiteListScope::AllAdmin, &lq)
        .await
        .map_err(AppError::internal)?;
    for item in &mut page.data {
        if let Some(obj) = item.as_object_mut()
            && let Some(uid_str) = obj.get("userId").and_then(Value::as_str).map(String::from)
            && let Ok(uid) = Uuid::parse_str(&uid_str)
            && let Ok(Some(u)) = state.db.find_user_by_id(uid).await
        {
            obj.insert("user".into(), json!({ "id": u.id, "username": u.username }));
        }
    }
    Ok(Json(
        serde_json::to_value(page).map_err(AppError::internal)?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct TwoFactorRequiredBody {
    pub required: bool,
}

pub async fn admin_global_2fa(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<TwoFactorRequiredBody>,
) -> AppResult<Json<Value>> {
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    if body.required && state.config.two_factor_encryption_key.is_none() {
        return Err(AppError::service_unavailable(
            "two-factor-error-not-configured",
            "TWO_FACTOR_ENCRYPTION_KEY is missing or invalid",
        ));
    }
    state
        .db
        .set_app_setting("twoFactorRequiredGlobal", &body.required.to_string())
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true, "required": body.required })))
}

pub async fn admin_user_2fa_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(user_id): Path<String>,
) -> AppResult<Json<Value>> {
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    let uid = require_uuid(&user_id)?;
    let is_enabled = state
        .db
        .is_two_factor_enabled(uid)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "isEnabled": is_enabled })))
}

pub async fn admin_user_2fa_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(user_id): Path<String>,
    AppJson(body): AppJson<TwoFactorRequiredBody>,
) -> AppResult<Json<Value>> {
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    if body.required && state.config.two_factor_encryption_key.is_none() {
        return Err(AppError::service_unavailable(
            "two-factor-error-not-configured",
            "TWO_FACTOR_ENCRYPTION_KEY is missing or invalid",
        ));
    }
    let uid = require_uuid(&user_id)?;
    let res = state
        .db
        .set_user_two_factor_required(uid, body.required)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;
    Ok(Json(res))
}

pub async fn admin_user_2fa_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(user_id): Path<String>,
) -> AppResult<Json<Value>> {
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    let uid = require_uuid(&user_id)?;
    let counts = state
        .db
        .reset_user_2fa(uid)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({
        "ok": true,
        "userId": uid,
        "reset": {
            "twoFactorAuth": counts.two_factor_auth,
            "backupCodes": counts.backup_codes,
            "otpUsed": counts.otp_used,
            "rateLimit": counts.rate_limit,
        }
    })))
}

pub async fn admin_team_2fa_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(team_id): Path<String>,
    AppJson(body): AppJson<TwoFactorRequiredBody>,
) -> AppResult<Json<Value>> {
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let (_auth, actor) =
        require_user(&headers, uri.path(), &state.config, &state.db, false).await?;
    if !actor.is_admin {
        return Err(AppError::unauthorized());
    }
    if body.required && state.config.two_factor_encryption_key.is_none() {
        return Err(AppError::service_unavailable(
            "two-factor-error-not-configured",
            "TWO_FACTOR_ENCRYPTION_KEY is missing or invalid",
        ));
    }
    let tid = require_uuid(&team_id)?;
    let ok = state
        .db
        .set_team_two_factor_required(tid, body.required)
        .await
        .map_err(AppError::internal)?;
    if !ok {
        return Err(AppError::not_found());
    }
    Ok(Json(json!({
        "ok": true,
        "teamId": tid,
        "twoFactorRequired": body.required,
    })))
}
