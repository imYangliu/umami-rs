use aes_gcm::aead::consts::U16;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{AesGcm, Nonce, aes::Aes256};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use md5::Md5;
use pbkdf2::pbkdf2_hmac;
use percent_encoding::percent_decode_str;
use rand::RngCore;
use rand::distributions::{Alphanumeric, DistString};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha512};
use uuid::Uuid;

use crate::constants::{
    API_KEY_BLOCKED_PATHS, API_KEY_DISPLAY_LEN, API_KEY_PREFIX, API_KEY_RANDOM_LEN, SYSTEM_USER_ID,
    SYSTEM_USER_PASSWORD_HASH,
};

/// Node.js `aes-256-gcm` in `src/lib/crypto.ts` uses 64-byte salt, 16-byte IV, 16-byte GCM tag.
const SALT_LEN: usize = 64;
const IV_LEN: usize = 16;
const TAG_LEN: usize = 16;
const PBKDF2_ITERS: u32 = 10_000;
const KEY_LEN: usize = 32;

type Aes256GcmIv16 = AesGcm<Aes256, U16>;

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("invalid token encoding")]
    InvalidEncoding,
    #[error("cipher encryption/decryption failed")]
    CipherFailed,
    #[error("jwt error: {0}")]
    Jwt(#[from] jsonwebtoken::errors::Error),
    #[error("bcrypt error: {0}")]
    Bcrypt(#[from] bcrypt::BcryptError),
}

/// Concatenates all parts and returns lowercase hex SHA-512 (`hash(...args)` in `src/lib/crypto.ts`).
pub fn sha512_hex(parts: &[&str]) -> String {
    let mut hasher = Sha512::new();
    for p in parts {
        hasher.update(p.as_bytes());
    }
    hex::encode(hasher.finalize())
}

/// Concatenates all parts and returns lowercase hex MD5 (`md5(...args)` in `src/lib/crypto.ts`).
pub fn md5_hex(parts: &[&str]) -> String {
    let mut hasher = Md5::new();
    for p in parts {
        hasher.update(p.as_bytes());
    }
    hex::encode(hasher.finalize())
}

fn derive_aes_key(secret: &str, salt: &[u8]) -> [u8; KEY_LEN] {
    let mut key = [0u8; KEY_LEN];
    pbkdf2_hmac::<Sha512>(secret.as_bytes(), salt, PBKDF2_ITERS, &mut key);
    key
}

/// Bit-for-bit compatible with `encrypt(value, secret)` in `src/lib/crypto.ts`:
/// `Base64(salt[64] || iv[16] || authTag[16] || ciphertext)`.
pub fn encrypt_aes256_gcm(plaintext: &str, secret: &str) -> Result<String, CryptoError> {
    let mut salt = [0u8; SALT_LEN];
    let mut iv = [0u8; IV_LEN];
    let mut rng = rand::thread_rng();
    rng.fill_bytes(&mut salt);
    rng.fill_bytes(&mut iv);

    let key = derive_aes_key(secret, &salt);
    let cipher = Aes256GcmIv16::new_from_slice(&key).map_err(|_| CryptoError::CipherFailed)?;
    let nonce = Nonce::from_slice(&iv);

    // `aes-gcm` appends the 16-byte authentication tag at the end of `ct_and_tag`.
    // Umami's layout places `tag` BEFORE `ciphertext`: `salt || iv || tag || ciphertext`.
    let ct_and_tag = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|_| CryptoError::CipherFailed)?;

    if ct_and_tag.len() < TAG_LEN {
        return Err(CryptoError::CipherFailed);
    }
    let ct_len = ct_and_tag.len() - TAG_LEN;
    let (ciphertext, tag) = ct_and_tag.split_at(ct_len);

    let mut out = Vec::with_capacity(SALT_LEN + IV_LEN + TAG_LEN + ct_len);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&iv);
    out.extend_from_slice(tag);
    out.extend_from_slice(ciphertext);

    Ok(BASE64_STD.encode(out))
}

/// Bit-for-bit compatible with `decrypt(value, secret)` in `src/lib/crypto.ts`.
pub fn decrypt_aes256_gcm(encoded: &str, secret: &str) -> Result<String, CryptoError> {
    let raw = BASE64_STD
        .decode(encoded.as_bytes())
        .map_err(|_| CryptoError::InvalidEncoding)?;

    if raw.len() < SALT_LEN + IV_LEN + TAG_LEN {
        return Err(CryptoError::InvalidEncoding);
    }

    let salt = &raw[0..SALT_LEN];
    let iv = &raw[SALT_LEN..SALT_LEN + IV_LEN];
    let tag = &raw[SALT_LEN + IV_LEN..SALT_LEN + IV_LEN + TAG_LEN];
    let ciphertext = &raw[SALT_LEN + IV_LEN + TAG_LEN..];

    let key = derive_aes_key(secret, salt);
    let cipher = Aes256GcmIv16::new_from_slice(&key).map_err(|_| CryptoError::CipherFailed)?;
    let nonce = Nonce::from_slice(iv);

    // Reassemble `ciphertext || tag` expected by `aes-gcm`.
    let mut ct_and_tag = Vec::with_capacity(ciphertext.len() + TAG_LEN);
    ct_and_tag.extend_from_slice(ciphertext);
    ct_and_tag.extend_from_slice(tag);

    let plaintext = cipher
        .decrypt(nonce, ct_and_tag.as_ref())
        .map_err(|_| CryptoError::CipherFailed)?;

    String::from_utf8(plaintext).map_err(|_| CryptoError::InvalidEncoding)
}

/// Signs a plain HS256 JWT (`createToken` in `src/lib/jwt.ts`).
pub fn create_token<T: Serialize>(claims: &T, secret: &str) -> Result<String, CryptoError> {
    Ok(jsonwebtoken::encode(
        &Header::new(Algorithm::HS256),
        claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )?)
}

/// Verifies a plain HS256 JWT (`parseToken` in `src/lib/jwt.ts`).
/// Note: Umami mints stateless session, share, and cache tokens WITHOUT an `exp` claim,
/// while short-lived partial 2FA tokens DO carry `exp`.
pub fn parse_token<T: DeserializeOwned>(token: &str, secret: &str) -> Option<T> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.required_spec_claims.clear();
    validation.validate_exp = true;

    jsonwebtoken::decode::<T>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .ok()
    .map(|data| data.claims)
}

/// Signs an HS256 JWT and wraps it in AES-256-GCM (`createSecureToken` in `src/lib/jwt.ts`).
pub fn create_secure_token<T: Serialize>(claims: &T, secret: &str) -> Result<String, CryptoError> {
    let jwt = create_token(claims, secret)?;
    encrypt_aes256_gcm(&jwt, secret)
}

/// Decrypts AES-256-GCM and verifies the inner HS256 JWT (`parseSecureToken` in `src/lib/jwt.ts`).
pub fn parse_secure_token<T: DeserializeOwned>(token: &str, secret: &str) -> Option<T> {
    let jwt = decrypt_aes256_gcm(token, secret).ok()?;
    parse_token(&jwt, secret)
}

/// Deterministic UUIDv5 matching `uuid(...args)` in `src/lib/crypto.ts`:
/// `v5(sha512(args.join('') + secret), v5.DNS)`.
pub fn deterministic_uuid(parts: &[&str], derived_secret: &str) -> Uuid {
    let mut all = Vec::with_capacity(parts.len() + 1);
    all.extend_from_slice(parts);
    all.push(derived_secret);
    let digest_hex = sha512_hex(&all);
    Uuid::new_v5(&Uuid::NAMESPACE_DNS, digest_hex.as_bytes())
}

pub fn hash_password(password: &str) -> Result<String, CryptoError> {
    Ok(bcrypt::hash(password, 10)?)
}

pub fn check_password(password: &str, password_hash: &str) -> bool {
    bcrypt::verify(password, password_hash).unwrap_or(false)
}

pub fn has_default_password(user_id: Uuid, password_hash: &str, cloud_mode: bool) -> bool {
    !cloud_mode && user_id == SYSTEM_USER_ID && password_hash == SYSTEM_USER_PASSWORD_HASH
}

pub fn random_chars(len: usize) -> String {
    Alphanumeric.sample_string(&mut rand::thread_rng(), len)
}

pub fn generate_api_key() -> String {
    format!("{API_KEY_PREFIX}{}", random_chars(API_KEY_RANDOM_LEN))
}

pub fn hash_api_key(key: &str) -> String {
    sha512_hex(&[key])
}

pub fn get_api_key_prefix(key: &str) -> String {
    key.chars().take(API_KEY_DISPLAY_LEN).collect()
}

pub fn is_api_key(token: &str) -> bool {
    token.starts_with(API_KEY_PREFIX)
}

/// Matches `isApiKeyBlockedPath` in `src/lib/api-key.ts`, including percent-decoding,
/// duplicate-slash collapsing, and `/teams/{id}` prefix stripping.
pub fn is_api_key_blocked_path(pathname: &str, base_path: &str, api_url: &str) -> bool {
    let Ok(decoded) = percent_decode_str(pathname).decode_utf8() else {
        return true;
    };

    // Collapse repeated `/` or `\` into single `/` and lowercase.
    let mut normalized = String::with_capacity(decoded.len());
    let mut prev_slash = false;
    for ch in decoded.chars() {
        let c = if ch == '\\' {
            '/'
        } else {
            ch.to_ascii_lowercase()
        };
        if c == '/' {
            if !prev_slash {
                normalized.push('/');
            }
            prev_slash = true;
        } else {
            normalized.push(c);
            prev_slash = false;
        }
    }

    let mut path = normalized.as_str();

    // Always protect canonical routes, even when an alias overlaps /api.
    let blocked = |path: &str| {
        API_KEY_BLOCKED_PATHS
            .iter()
            .any(|p| path == *p || path.starts_with(&format!("{p}/")))
    };
    if blocked(path) {
        return true;
    }
    let clean_base = base_path.trim_matches('/').to_ascii_lowercase();
    if !clean_base.is_empty() {
        let prefix = format!("/{clean_base}/");
        if path.starts_with(&prefix) {
            path = &path[clean_base.len() + 1..];
        }
    }

    // Strip `/teams/{teamId}` prefix when followed by `/`.
    if let Some(rest) = path.strip_prefix("/teams/")
        && let Some(slash_idx) = rest.find('/')
    {
        path = &rest[slash_idx..];
    }

    if blocked(path) {
        return true;
    }
    let rewritten;
    if !api_url.is_empty() && !api_url.starts_with("http://") && !api_url.starts_with("https://") {
        let clean_api = api_url.trim_matches('/').to_ascii_lowercase();
        if !clean_api.is_empty() && clean_api != "api" {
            let api_prefix = format!("/{clean_api}/");
            if let Some(tail) = path.strip_prefix(&api_prefix) {
                rewritten = format!("/api/{tail}");
                path = &rewritten;
            }
        }
    }

    blocked(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct SampleClaims {
        #[serde(rename = "userId")]
        user_id: String,
        role: String,
    }

    #[test]
    fn aes256_gcm_iv16_roundtrip_and_layout() {
        let secret = sha512_hex(&["test-app-secret"]);
        let encrypted = encrypt_aes256_gcm("hello-umami-v3", &secret).unwrap();
        let raw = BASE64_STD.decode(&encrypted).unwrap();
        // 64 salt + 16 iv + 16 tag + 14 ciphertext = 110 bytes
        assert_eq!(raw.len(), 64 + 16 + 16 + "hello-umami-v3".len());

        let decrypted = decrypt_aes256_gcm(&encrypted, &secret).unwrap();
        assert_eq!(decrypted, "hello-umami-v3");
        assert!(decrypt_aes256_gcm(&encrypted, "wrong-secret").is_err());
    }

    #[test]
    fn stateless_secure_jwt_without_exp_roundtrips() {
        let secret = sha512_hex(&["my-secret"]);
        let claims = SampleClaims {
            user_id: SYSTEM_USER_ID.to_string(),
            role: "admin".to_string(),
        };
        let token = create_secure_token(&claims, &secret).unwrap();
        let parsed: SampleClaims = parse_secure_token(&token, &secret).expect("valid token");
        assert_eq!(parsed, claims);
    }

    #[test]
    fn default_admin_bcrypt_hash_matches_umami() {
        assert!(check_password("umami", SYSTEM_USER_PASSWORD_HASH));
        assert!(!check_password("wrong", SYSTEM_USER_PASSWORD_HASH));
        assert!(has_default_password(
            SYSTEM_USER_ID,
            SYSTEM_USER_PASSWORD_HASH,
            false
        ));
    }

    #[test]
    fn api_key_blocked_paths_handle_encoding_and_rewrites() {
        assert!(is_api_key_blocked_path("/api/auth/verify", "", ""));
        assert!(is_api_key_blocked_path("/api/auth/logout", "", ""));
        assert!(is_api_key_blocked_path(
            "/api/auth/logout",
            "/api",
            "/api/auth"
        ));
        assert!(is_api_key_blocked_path(
            "/base/api/auth/logout",
            "/base",
            "/api/auth"
        ));
        assert!(is_api_key_blocked_path(
            "/base/stats/auth/logout",
            "/base",
            "/stats"
        ));
        assert!(is_api_key_blocked_path("//API/%61uth/verify", "", ""));
        assert!(is_api_key_blocked_path(
            "/teams/1234/api/2fa/status",
            "",
            ""
        ));
        assert!(!is_api_key_blocked_path("/api/me", "", ""));
        assert!(!is_api_key_blocked_path("/api/websites", "", ""));
    }
}
