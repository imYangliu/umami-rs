pub mod permissions;

use chrono::Utc;
use http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use umami_core::constants::{
    API_KEY_LAST_USED_INTERVAL_SECS, ENTITY_TYPE_BOARD, PARTIAL_AUTH_TOKEN_TYPE,
    SHARE_CONTEXT_HEADER, SHARE_TOKEN_HEADER, SHARE_TOKEN_TYPE,
};
use umami_core::crypto::{
    create_secure_token, has_default_password, hash_api_key, is_api_key, is_api_key_blocked_path,
    parse_secure_token, parse_token, sha512_hex,
};
use umami_core::{AppConfig, AppError, AppResult};
use umami_db::DbPools;
use umami_db::models::{PublicUser, UserRecord};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTokenClaims {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub two_factor_setup: Option<bool>,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exp: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareTokenClaims {
    #[serde(rename = "type")]
    pub token_type: String,
    pub share_id: Uuid,
    pub share_type: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixel_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub website_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pixel_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_ids: Vec<Uuid>,
    #[serde(default)]
    pub parameters: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthType {
    Session,
    ApiKey,
    Share,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeySummary {
    pub id: Uuid,
    pub name: String,
}

/// Authenticated caller context matching `checkAuth` in `src/lib/auth.ts`
/// and serialized verbatim by `GET /api/me`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_token: Option<ShareTokenClaims>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<PublicUser>,
    pub auth_type: AuthType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<ApiKeySummary>,
    pub two_factor_setup_pending: bool,
    pub password_change_required: bool,
}

pub async fn mint_session_token(
    user: &UserRecord,
    two_factor_setup: bool,
    derived_secret: &str,
) -> AppResult<String> {
    let claims = SessionTokenClaims {
        user_id: Some(user.id),
        role: Some(user.role.clone()),
        pwd: Some(sha512_hex(&[&user.password_hash])),
        two_factor_setup: two_factor_setup.then_some(true),
        token_type: None,
        exp: None,
    };
    let key = derived_secret.to_owned();
    blocking(move || create_secure_token(&claims, &key))
        .await?
        .map_err(AppError::internal)
}

pub async fn mint_partial_2fa_token(user: &UserRecord, derived_secret: &str) -> AppResult<String> {
    let claims = SessionTokenClaims {
        user_id: Some(user.id),
        role: None,
        pwd: Some(sha512_hex(&[&user.password_hash])),
        two_factor_setup: None,
        token_type: Some(PARTIAL_AUTH_TOKEN_TYPE.to_string()),
        exp: Some(Utc::now().timestamp() + 300),
    };
    let key = derived_secret.to_owned();
    blocking(move || create_secure_token(&claims, &key))
        .await?
        .map_err(AppError::internal)
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(http::header::AUTHORIZATION)?.to_str().ok()?;
    let mut parts = raw.splitn(2, ' ');
    let scheme = parts.next()?;
    let token = parts.next()?.trim();
    if scheme.eq_ignore_ascii_case("Bearer") && !token.is_empty() {
        Some(token)
    } else {
        None
    }
}

async fn parse_share_token(
    headers: &HeaderMap,
    config: &AppConfig,
    db: &DbPools,
) -> AppResult<Option<ShareTokenClaims>> {
    let Some(raw) = headers
        .get(SHARE_TOKEN_HEADER)
        .and_then(|h| h.to_str().ok())
    else {
        return Ok(None);
    };

    let Some(mut claims) = parse_token::<ShareTokenClaims>(raw, &config.derived_secret) else {
        return Ok(None);
    };

    if claims.token_type != SHARE_TOKEN_TYPE {
        return Ok(None);
    }

    let Some(share) = db
        .find_share_by_id(claims.share_id)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(None);
    };

    let token_entity = claims
        .board_id
        .or(claims.website_id)
        .or(claims.link_id)
        .or(claims.pixel_id);

    if share.share_type != claims.share_type || Some(share.entity_id) != token_entity {
        return Ok(None);
    }

    claims.parameters = share.parameters;

    if share.share_type == ENTITY_TYPE_BOARD {
        let mut ws_out = Vec::new();
        let mut px_out = Vec::new();
        let mut lk_out = Vec::new();
        if let Some(board) = db
            .get_board(share.entity_id)
            .await
            .map_err(AppError::internal)?
        {
            let on_board =
                umami_core::helpers::get_board_entity_ids(&board.board_type, &board.parameters);
            for wid in claims.website_ids.iter().copied() {
                if on_board.website_ids.contains(&wid)
                    && let Some(w) = db.get_website(wid).await.map_err(AppError::internal)?
                    && w.deleted_at.is_none()
                    && permissions::owner_can_share_entity(
                        db,
                        board.user_id,
                        board.team_id,
                        w.user_id,
                        w.team_id,
                    )
                    .await?
                {
                    ws_out.push(wid);
                }
            }
            for pid in claims.pixel_ids.iter().copied() {
                if on_board.pixel_ids.contains(&pid)
                    && let Some(p) = db.get_pixel(pid).await.map_err(AppError::internal)?
                    && permissions::owner_can_share_entity(
                        db,
                        board.user_id,
                        board.team_id,
                        p.user_id,
                        p.team_id,
                    )
                    .await?
                {
                    px_out.push(pid);
                }
            }
            for lid in claims.link_ids.iter().copied() {
                if on_board.link_ids.contains(&lid)
                    && let Some(l) = db.get_link(lid).await.map_err(AppError::internal)?
                    && permissions::owner_can_share_entity(
                        db,
                        board.user_id,
                        board.team_id,
                        l.user_id,
                        l.team_id,
                    )
                    .await?
                {
                    lk_out.push(lid);
                }
            }
        }
        claims.website_ids = ws_out;
        claims.pixel_ids = px_out;
        claims.link_ids = lk_out;
    }

    Ok(Some(claims))
}

/// Evaluates bearer session token, API key, or share token (`checkAuth` in `src/lib/auth.ts`).
pub async fn check_auth(
    headers: &HeaderMap,
    request_path: &str,
    config: &AppConfig,
    db: &DbPools,
) -> AppResult<Option<AuthContext>> {
    let bearer = extract_bearer_token(headers);

    // 1. API Key authentication (`umami_...`)
    if let Some(token) = bearer
        && !config.cloud_mode
        && is_api_key(token)
    {
        if is_api_key_blocked_path(request_path, &config.base_path, &config.api_url) {
            return Ok(None);
        }
        let Some(api_key) = db
            .find_api_key_by_hash(&hash_api_key(token))
            .await
            .map_err(AppError::internal)?
        else {
            return Ok(None);
        };
        let Some(user) = db
            .find_user_by_id(api_key.user_id)
            .await
            .map_err(AppError::internal)?
        else {
            return Ok(None);
        };

        let now = Utc::now();
        let elapsed_secs = api_key
            .last_used_at
            .map(|t| (now - t).num_seconds())
            .unwrap_or(i64::MAX);
        if elapsed_secs > API_KEY_LAST_USED_INTERVAL_SECS {
            let _ = db.touch_api_key_last_used(api_key.id, now).await;
        }

        let password_change_required =
            has_default_password(user.id, &user.password_hash, config.cloud_mode);

        return Ok(Some(AuthContext {
            token: Some(token.to_string()),
            share_token: None,
            user: Some(user.into_public()),
            auth_type: AuthType::ApiKey,
            api_key: Some(ApiKeySummary {
                id: api_key.id,
                name: api_key.name,
            }),
            two_factor_setup_pending: false,
            password_change_required,
        }));
    }

    // 2. Encrypted JWT session token
    if let Some(token) = bearer
        && let Some(claims) = decode_session(token, &config.derived_secret).await?
    {
        if claims.token_type.as_deref() == Some(PARTIAL_AUTH_TOKEN_TYPE) {
            return Ok(None);
        }

        if let Some(user_id) = claims.user_id
            && let Some(user) = db
                .find_user_by_id(user_id)
                .await
                .map_err(AppError::internal)?
        {
            let pwd_matches = match &claims.pwd {
                Some(pwd) => sha512_hex(&[&user.password_hash]) == *pwd,
                None => true,
            };

            if pwd_matches {
                let two_factor_setup_pending = if claims.two_factor_setup.unwrap_or(false) {
                    !db.is_two_factor_enabled(user.id)
                        .await
                        .map_err(AppError::internal)?
                } else {
                    false
                };
                let password_change_required =
                    has_default_password(user.id, &user.password_hash, config.cloud_mode);
                let share_token = parse_share_token(headers, config, db).await?;

                return Ok(Some(AuthContext {
                    token: Some(token.to_string()),
                    share_token,
                    user: Some(user.into_public()),
                    auth_type: AuthType::Session,
                    api_key: None,
                    two_factor_setup_pending,
                    password_change_required,
                }));
            }
        }
    }

    // 3. Stateless public Share Token (requires `x-umami-share-context` header)
    if let Some(share_token) = parse_share_token(headers, config, db).await?
        && headers.contains_key(SHARE_CONTEXT_HEADER)
    {
        return Ok(Some(AuthContext {
            token: bearer.map(ToString::to_string),
            share_token: Some(share_token),
            user: None,
            auth_type: AuthType::Share,
            api_key: None,
            two_factor_setup_pending: false,
            password_change_required: false,
        }));
    }

    Ok(None)
}

pub async fn require_auth(
    headers: &HeaderMap,
    request_path: &str,
    config: &AppConfig,
    db: &DbPools,
    allow_two_factor_setup: bool,
) -> AppResult<AuthContext> {
    let Some(auth) = check_auth(headers, request_path, config, db).await? else {
        return Err(AppError::unauthorized());
    };

    if auth.two_factor_setup_pending && !allow_two_factor_setup {
        return Err(AppError::forbidden_code(
            "two-factor-error-setup-required",
            "Two-factor authentication setup is required",
        ));
    }

    Ok(auth)
}

pub async fn require_user(
    headers: &HeaderMap,
    request_path: &str,
    config: &AppConfig,
    db: &DbPools,
    allow_two_factor_setup: bool,
) -> AppResult<(AuthContext, PublicUser)> {
    let auth = require_auth(headers, request_path, config, db, allow_two_factor_setup).await?;
    let Some(user) = auth.user.clone() else {
        return Err(AppError::unauthorized());
    };
    Ok((auth, user))
}

pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> AppResult<T> {
    static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    let permit = LIMIT.acquire().await.map_err(AppError::internal)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(AppError::internal)
}

pub async fn decode_session(token: &str, secret: &str) -> AppResult<Option<SessionTokenClaims>> {
    let token = token.to_owned();
    let key = secret.to_owned();
    blocking(move || parse_secure_token(&token, &key)).await
}

pub async fn check_password(password: String, hash: &str) -> AppResult<bool> {
    let hash = hash.to_owned();
    blocking(move || umami_core::crypto::check_password(&password, &hash)).await
}

pub async fn hash_password(password: String) -> AppResult<String> {
    blocking(move || umami_core::crypto::hash_password(&password))
        .await?
        .map_err(AppError::internal)
}
