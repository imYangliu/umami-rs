use axum::Json;
use axum::extract::{OriginalUri, State};
use chrono::{DateTime, Utc};
use http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use umami_auth::{
    AuthContext, mint_partial_2fa_token, mint_session_token, require_auth, require_user,
};
use umami_core::constants::roles;
use umami_core::crypto::has_default_password;
use umami_core::{AppError, AppResult};
use umami_db::models::{PublicUser, UserTeamMembership};
use uuid::Uuid;

use crate::AppState;
use crate::extract::AppJson;

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginUserPayload {
    pub id: Uuid,
    pub username: String,
    pub role: String,
    pub created_at: DateTime<Utc>,
    pub is_admin: bool,
    pub password_change_required: bool,
    pub teams: Vec<UserTeamMembership>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyResponse {
    #[serde(flatten)]
    pub user: PublicUser,
    pub password_change_required: bool,
    pub teams: Vec<UserTeamMembership>,
}

/// `POST /api/auth/login` (`src/app/api/auth/login/route.ts`)
pub async fn login(
    State(state): State<AppState>,
    AppJson(body): AppJson<LoginRequest>,
) -> AppResult<Json<Value>> {
    if body.username.trim().is_empty() || body.password.is_empty() {
        return Err(AppError::bad_request("Username and password are required"));
    }

    let Some(user) = state
        .db
        .find_user_by_username_ci(&body.username)
        .await
        .map_err(AppError::internal)?
    else {
        return Err(AppError::unauthorized_code("incorrect-username-password"));
    };

    if !umami_auth::check_password(body.password, &user.password_hash).await? {
        return Err(AppError::unauthorized_code("incorrect-username-password"));
    }

    if !state.config.cloud_mode
        && state
            .db
            .is_two_factor_enabled(user.id)
            .await
            .map_err(AppError::internal)?
    {
        if state.config.two_factor_encryption_key.is_none() {
            return Err(AppError::service_unavailable(
                "two-factor-error-not-configured",
                "TWO_FACTOR_ENCRYPTION_KEY is missing or invalid",
            ));
        }
        let partial_token = mint_partial_2fa_token(&user, &state.config.derived_secret).await?;
        return Ok(Json(json!({
            "requiresTwoFactor": true,
            "partialToken": partial_token,
        })));
    }

    let two_factor_setup = !state.config.cloud_mode
        && state.config.two_factor_encryption_key.is_some()
        && state
            .db
            .is_two_factor_required_for_user(&user)
            .await
            .map_err(AppError::internal)?;

    let token = mint_session_token(&user, two_factor_setup, &state.config.derived_secret).await?;
    let teams = state
        .db
        .find_user_teams(user.id)
        .await
        .map_err(AppError::internal)?;

    let password_change_required =
        has_default_password(user.id, &user.password_hash, state.config.cloud_mode);
    let is_admin = user.role == roles::ADMIN;

    // Note: Per `tests/api/auth.spec.ts`, login response echoes submitted `body.username` verbatim,
    // whereas `/api/me` and `/api/auth/verify` return the canonical stored lowercase username.
    let login_user = LoginUserPayload {
        id: user.id,
        username: body.username,
        role: user.role,
        created_at: user.created_at,
        is_admin,
        password_change_required,
        teams,
    };

    Ok(Json(json!({
        "token": token,
        "user": login_user,
    })))
}

/// `POST /api/auth/verify` (`src/app/api/auth/verify/route.ts`)
pub async fn verify(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(orig_uri): OriginalUri,
) -> AppResult<Json<VerifyResponse>> {
    let (auth, user) =
        require_user(&headers, orig_uri.path(), &state.config, &state.db, true).await?;

    let teams = state
        .db
        .find_user_teams(user.id)
        .await
        .map_err(AppError::internal)?;

    Ok(Json(VerifyResponse {
        user,
        password_change_required: auth.password_change_required,
        teams,
    }))
}

/// `POST /api/auth/logout` (`src/app/api/auth/logout/route.ts`)
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(orig_uri): OriginalUri,
) -> AppResult<Json<Value>> {
    let _ = require_user(&headers, orig_uri.path(), &state.config, &state.db, true).await?;
    Ok(Json(json!({ "ok": true })))
}

/// `GET /api/auth/subscription`
pub async fn subscription(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(orig_uri): OriginalUri,
) -> AppResult<Json<Value>> {
    let _ = require_user(&headers, orig_uri.path(), &state.config, &state.db, false).await?;
    Ok(Json(json!({
        "hasSubscription": false,
        "isBusiness": false,
        "isNoBilling": true,
    })))
}

/// `GET /api/me` (`src/app/api/me/route.ts`)
pub async fn get_me(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(orig_uri): OriginalUri,
) -> AppResult<Json<AuthContext>> {
    let auth = require_auth(&headers, orig_uri.path(), &state.config, &state.db, false).await?;
    Ok(Json(auth))
}
