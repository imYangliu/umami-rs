use axum::Json;
use axum::extract::{OriginalUri, State};
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use umami_auth::{mint_session_token, require_user};
use umami_core::constants::{PARTIAL_AUTH_TOKEN_TYPE, roles};
use umami_core::crypto::has_default_password;
use umami_core::two_factor::{
    decrypt_totp_secret, encrypt_totp_secret, generate_backup_codes, generate_otpauth_uri,
    generate_qr_png_data_url, generate_totp_secret, verify_backup_code, verify_totp,
};
use umami_core::{AppError, AppResult};

use crate::AppState;
use crate::extract::AppJson;

fn too_many_attempts(locked_until: Option<chrono::DateTime<chrono::Utc>>) -> Response {
    let mut err = json!({
        "code": "two-factor-error-too-many-attempts",
        "message": "Too many failed attempts",
    });
    if let Some(lu) = locked_until {
        err["lockedUntil"] = json!(lu.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    (StatusCode::TOO_MANY_REQUESTS, Json(json!({ "error": err }))).into_response()
}

fn bad_req_with_lock(
    code: &str,
    message: &str,
    locked_until: Option<chrono::DateTime<chrono::Utc>>,
) -> AppError {
    let mut err = AppError::bad_request_code(code, message);
    if let Some(lu) = locked_until {
        err = err.with_extra(
            "lockedUntil",
            lu.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        );
    }
    err
}

fn not_configured() -> AppError {
    AppError::service_unavailable(
        "two-factor-error-not-configured",
        "TWO_FACTOR_ENCRYPTION_KEY is missing or invalid",
    )
}

/// `GET /api/2fa/status`
pub async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> AppResult<Json<Value>> {
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, true).await?;

    if state.config.cloud_mode {
        return Ok(Json(json!({
            "isEnabled": false,
            "isRequired": false,
            "requiredReason": null,
            "isConfigured": false,
            "globalRequired": false,
        })));
    }

    let is_enabled = state
        .db
        .is_two_factor_enabled(user.id)
        .await
        .map_err(AppError::internal)?;
    let required_reason = state
        .db
        .get_two_factor_required_reason(user.id)
        .await
        .map_err(AppError::internal)?;
    let global_required = required_reason == Some("global");

    if state.config.two_factor_encryption_key.is_none() {
        return Ok(Json(json!({
            "isEnabled": is_enabled,
            "isRequired": false,
            "requiredReason": null,
            "isConfigured": false,
            "globalRequired": global_required,
        })));
    }

    Ok(Json(json!({
        "isEnabled": is_enabled,
        "isRequired": required_reason.is_some(),
        "requiredReason": required_reason,
        "isConfigured": true,
        "globalRequired": global_required,
    })))
}

/// `POST /api/2fa/setup/initiate`
pub async fn setup_initiate(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> AppResult<Json<Value>> {
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, true).await?;
    let Some(key) = state.config.two_factor_encryption_key else {
        return Err(not_configured());
    };

    if let Some(existing) = state
        .db
        .get_two_factor_auth(user.id)
        .await
        .map_err(AppError::internal)?
        && existing.is_enabled
    {
        return Err(AppError::bad_request_code(
            "two-factor-error-already-enabled",
            "2FA is already enabled",
        ));
    }

    let secret = generate_totp_secret();
    let encrypted = encrypt_totp_secret(&secret, &key).map_err(AppError::internal)?;
    let otpauth_uri = generate_otpauth_uri(&secret, &user.username);
    let qr_data_url = generate_qr_png_data_url(&otpauth_uri).map_err(AppError::internal)?;

    if !state
        .db
        .upsert_pending_two_factor(user.id, &encrypted)
        .await
        .map_err(AppError::internal)?
    {
        return Err(AppError::bad_request_code(
            "two-factor-error-already-enabled",
            "2FA is already enabled",
        ));
    }

    Ok(Json(json!({
        "qrCodeDataUrl": qr_data_url,
        "manualKey": secret,
    })))
}

/// `POST /api/2fa/setup/cancel`
pub async fn setup_cancel(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> AppResult<Json<Value>> {
    if state.config.cloud_mode {
        return Err(AppError::not_found());
    }
    let (_auth, user) = require_user(&headers, uri.path(), &state.config, &state.db, true).await?;
    state
        .db
        .delete_pending_two_factor(user.id)
        .await
        .map_err(AppError::internal)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
pub struct TokenBody {
    pub token: String,
}

/// `POST /api/2fa/setup/confirm`
pub async fn setup_confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<TokenBody>,
) -> Response {
    if state.config.cloud_mode {
        return AppError::not_found().into_response();
    }
    let (_auth, user) =
        match require_user(&headers, uri.path(), &state.config, &state.db, true).await {
            Ok(v) => v,
            Err(e) => return e.into_response(),
        };
    if body.token.len() != 6 {
        return AppError::bad_request("Invalid verification code format").into_response();
    }
    let Some(key) = state.config.two_factor_encryption_key else {
        return not_configured().into_response();
    };

    let two_factor = match state.db.get_two_factor_auth(user.id).await {
        Ok(v) => v,
        Err(e) => return AppError::internal(e).into_response(),
    };
    let Some(tf) = two_factor.filter(|t| !t.is_enabled) else {
        return AppError::bad_request_code(
            "two-factor-error-no-pending-setup",
            "No pending 2FA setup found",
        )
        .into_response();
    };

    let rate = match state.db.reserve_2fa_attempt(user.id).await {
        Ok(r) => r,
        Err(e) => return AppError::internal(e).into_response(),
    };
    if !rate.allowed {
        return too_many_attempts(rate.locked_until);
    }

    let secret = match decrypt_totp_secret(&tf.secret, &key) {
        Ok(s) => s,
        Err(e) => return AppError::internal(e).into_response(),
    };
    if !verify_totp(&body.token, &secret) {
        return bad_req_with_lock(
            "two-factor-error-invalid-code",
            "Invalid verification code",
            rate.locked_until,
        )
        .into_response();
    }

    match state.db.claim_otp(user.id, &body.token).await {
        Ok(true) => {}
        Ok(false) => {
            return AppError::bad_request_code("two-factor-error-code-used", "Code already used")
                .into_response();
        }
        Err(e) => return AppError::internal(e).into_response(),
    }

    let (plaintext, hashed) = match umami_auth::blocking(generate_backup_codes).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return AppError::internal(e).into_response(),
        Err(e) => return AppError::internal(e).into_response(),
    };
    match state
        .db
        .enable_two_factor_with_backup_codes(user.id, &tf.secret, &hashed)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return AppError::bad_request_code(
                "two-factor-error-no-pending-setup",
                "No pending 2FA setup found",
            )
            .into_response();
        }
        Err(e) => return AppError::internal(e).into_response(),
    }
    let _ = state.db.reset_2fa_rate_limit(user.id).await;

    Json(json!({ "backupCodes": plaintext })).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyTwoFactorBody {
    pub token: Option<String>,
    #[serde(rename = "backupCode")]
    pub backup_code: Option<String>,
}

/// `POST /api/2fa/verify`
pub async fn verify(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    body_bytes: axum::body::Bytes,
) -> Response {
    if state.config.cloud_mode {
        return AppError::not_found().into_response();
    }
    // Extract raw bearer token (block API keys on /api/2fa/*)
    let raw_token = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(' ').nth(1))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(raw_token) = raw_token else {
        return AppError::unauthorized_code("two-factor-error-missing-token").into_response();
    };
    if umami_core::crypto::is_api_key_blocked_path(
        uri.path(),
        &state.config.base_path,
        &state.config.api_url,
    ) && umami_core::crypto::is_api_key(raw_token)
    {
        return AppError::unauthorized_code("two-factor-error-invalid-partial-token")
            .into_response();
    }

    let claims = match umami_auth::decode_session(raw_token, &state.config.derived_secret).await {
        Ok(Some(claims)) => claims,
        Ok(None) => {
            return AppError::unauthorized_code("two-factor-error-invalid-partial-token")
                .into_response();
        }
        Err(e) => return e.into_response(),
    };
    if claims.token_type.as_deref() != Some(PARTIAL_AUTH_TOKEN_TYPE) {
        return AppError::unauthorized_code("two-factor-error-invalid-partial-token")
            .into_response();
    }
    let Some(user_id) = claims.user_id else {
        return AppError::unauthorized_code("two-factor-error-invalid-partial-token")
            .into_response();
    };

    let Some(key) = state.config.two_factor_encryption_key else {
        return not_configured().into_response();
    };

    let Ok(body) = serde_json::from_slice::<VerifyTwoFactorBody>(&body_bytes) else {
        return AppError::bad_request("Invalid verification payload").into_response();
    };
    match (&body.token, &body.backup_code) {
        (Some(t), None) if t.len() == 6 => {}
        (None, Some(b)) if !b.is_empty() => {}
        _ => return AppError::bad_request("Invalid verification payload").into_response(),
    }

    let user = match state.db.find_user_by_id(user_id).await {
        Ok(Some(u)) => u,
        Ok(None) => return AppError::unauthorized().into_response(),
        Err(e) => return AppError::internal(e).into_response(),
    };

    if claims
        .exp
        .is_none_or(|exp| exp <= chrono::Utc::now().timestamp())
        || claims.pwd != Some(umami_core::crypto::sha512_hex(&[&user.password_hash]))
    {
        return AppError::unauthorized_code("two-factor-error-invalid-partial-token")
            .into_response();
    }
    let tf = match state.db.get_two_factor_auth(user_id).await {
        Ok(Some(t)) if t.is_enabled => t,
        Ok(_) => {
            return AppError::bad_request_code(
                "two-factor-error-not-enabled",
                "2FA not enabled for this user",
            )
            .into_response();
        }
        Err(e) => return AppError::internal(e).into_response(),
    };

    let rate = match state.db.reserve_2fa_attempt(user_id).await {
        Ok(r) => r,
        Err(e) => return AppError::internal(e).into_response(),
    };
    if !rate.allowed {
        return too_many_attempts(rate.locked_until);
    }

    if let Some(backup_code) = &body.backup_code {
        let unused = match state.db.get_unused_backup_codes(user_id).await {
            Ok(v) => v,
            Err(e) => return AppError::internal(e).into_response(),
        };
        let hashes: Vec<String> = unused.iter().map(|c| c.code_hash.clone()).collect();
        let code = backup_code.clone();
        let index = match umami_auth::blocking(move || verify_backup_code(&code, &hashes)).await {
            Ok(v) => v,
            Err(e) => return e.into_response(),
        };
        let Some(idx) = index else {
            return bad_req_with_lock(
                "two-factor-error-invalid-backup-code",
                "Invalid backup code",
                rate.locked_until,
            )
            .into_response();
        };
        let consumed = match state.db.mark_backup_code_used(&unused[idx].id).await {
            Ok(v) => v,
            Err(e) => return AppError::internal(e).into_response(),
        };
        if !consumed {
            return bad_req_with_lock(
                "two-factor-error-invalid-backup-code",
                "Invalid backup code",
                rate.locked_until,
            )
            .into_response();
        }
        let _ = state.db.reset_2fa_rate_limit(user_id).await;
    } else if let Some(totp_code) = &body.token {
        let secret = match decrypt_totp_secret(&tf.secret, &key) {
            Ok(s) => s,
            Err(e) => return AppError::internal(e).into_response(),
        };
        if !verify_totp(totp_code, &secret) {
            return bad_req_with_lock(
                "two-factor-error-invalid-code",
                "Invalid verification code",
                rate.locked_until,
            )
            .into_response();
        }
        match state.db.claim_otp(user_id, totp_code).await {
            Ok(true) => {}
            Ok(false) => {
                return AppError::bad_request_code(
                    "two-factor-error-code-used",
                    "Code already used",
                )
                .into_response();
            }
            Err(e) => return AppError::internal(e).into_response(),
        }
        let _ = state.db.reset_2fa_rate_limit(user_id).await;
    }

    let full_token = match mint_session_token(&user, false, &state.config.derived_secret).await {
        Ok(t) => t,
        Err(e) => return e.into_response(),
    };
    let teams = match state.db.find_user_teams(user.id).await {
        Ok(v) => v,
        Err(e) => return AppError::internal(e).into_response(),
    };
    let password_change_required =
        has_default_password(user.id, &user.password_hash, state.config.cloud_mode);
    let is_admin = user.role == roles::ADMIN;

    Json(json!({
        "token": full_token,
        "user": {
            "id": user.id,
            "username": user.username,
            "role": user.role,
            "createdAt": user.created_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "isAdmin": is_admin,
            "passwordChangeRequired": password_change_required,
            "teams": teams,
        }
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct DisableTwoFactorBody {
    pub password: String,
    pub token: String,
}

/// `POST /api/2fa/disable`
pub async fn disable(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AppJson(body): AppJson<DisableTwoFactorBody>,
) -> Response {
    if state.config.cloud_mode {
        return AppError::not_found().into_response();
    }
    let (_auth, user_pub) =
        match require_user(&headers, uri.path(), &state.config, &state.db, false).await {
            Ok(v) => v,
            Err(e) => return e.into_response(),
        };
    if body.token.len() != 6 {
        return AppError::bad_request("Invalid verification code").into_response();
    }
    let Some(key) = state.config.two_factor_encryption_key else {
        return not_configured().into_response();
    };

    let req_reason = match state.db.get_two_factor_required_reason(user_pub.id).await {
        Ok(v) => v,
        Err(e) => return AppError::internal(e).into_response(),
    };
    if req_reason.is_some() {
        return AppError::forbidden_code(
            "two-factor-error-disable-not-allowed",
            "2FA is required and cannot be disabled",
        )
        .into_response();
    }

    let user = match state.db.find_user_by_id(user_pub.id).await {
        Ok(Some(u)) => u,
        Ok(None) => return AppError::unauthorized().into_response(),
        Err(e) => return AppError::internal(e).into_response(),
    };
    if !match umami_auth::check_password(body.password, &user.password_hash).await {
        Ok(valid) => valid,
        Err(e) => return e.into_response(),
    } {
        return AppError::bad_request_code(
            "two-factor-error-incorrect-password",
            "Incorrect password",
        )
        .into_response();
    }

    let tf = match state.db.get_two_factor_auth(user.id).await {
        Ok(Some(t)) if t.is_enabled => t,
        Ok(_) => {
            return AppError::bad_request_code(
                "two-factor-error-not-enabled",
                "2FA is not enabled",
            )
            .into_response();
        }
        Err(e) => return AppError::internal(e).into_response(),
    };

    let rate = match state.db.reserve_2fa_attempt(user.id).await {
        Ok(r) => r,
        Err(e) => return AppError::internal(e).into_response(),
    };
    if !rate.allowed {
        return too_many_attempts(rate.locked_until);
    }

    let secret = match decrypt_totp_secret(&tf.secret, &key) {
        Ok(s) => s,
        Err(e) => return AppError::internal(e).into_response(),
    };
    if !verify_totp(&body.token, &secret) {
        return bad_req_with_lock(
            "two-factor-error-invalid-code",
            "Invalid verification code",
            rate.locked_until,
        )
        .into_response();
    }
    match state.db.claim_otp(user.id, &body.token).await {
        Ok(true) => {}
        Ok(false) => {
            return AppError::bad_request_code("two-factor-error-code-used", "Code already used")
                .into_response();
        }
        Err(e) => return AppError::internal(e).into_response(),
    }

    if let Err(e) = state.db.disable_two_factor(user.id).await {
        return AppError::internal(e).into_response();
    }
    let _ = state.db.reset_2fa_rate_limit(user.id).await;

    Json(json!({ "ok": true })).into_response()
}
