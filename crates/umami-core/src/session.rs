use chrono::{DateTime, Datelike, Duration, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::constants::{CACHE_TOKEN_TYPE, SESSION_VISIT_TTL_SECS};
use crate::crypto::{deterministic_uuid, sha512_hex};

/// Claims inside the `x-umami-cache` JWT header (`CollectionCache` in `src/lib/collection-session.ts`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionCache {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website_id: Option<Uuid>,
    pub session_id: Uuid,
    pub visit_id: Uuid,
    pub iat: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_link_id: Option<String>,
    #[serde(rename = "type")]
    pub token_type: String,
}

impl CollectionCache {
    pub fn new(
        website_id: Option<Uuid>,
        session_id: Uuid,
        visit_id: Uuid,
        iat: i64,
        session_link_id: Option<String>,
    ) -> Self {
        Self {
            website_id,
            session_id,
            visit_id,
            iat,
            session_link_id,
            token_type: CACHE_TOKEN_TYPE.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedSession {
    pub session_id: Uuid,
    pub visit_id: Uuid,
    pub iat: i64,
    pub session_drift: bool,
}

fn to_js_utc_string(dt: DateTime<Utc>) -> String {
    dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

fn start_of_hour_utc(dt: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(dt.year(), dt.month(), dt.day(), dt.hour(), 0, 0)
        .single()
        .unwrap_or(dt)
}

fn start_of_day_utc(dt: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(dt.year(), dt.month(), dt.day(), 0, 0, 0)
        .single()
        .unwrap_or(dt)
}

fn start_of_week_sunday_utc(dt: DateTime<Utc>) -> DateTime<Utc> {
    // `date-fns` `startOfWeek` defaults to `weekStartsOn: 0` (Sunday).
    let days_from_sun = dt.weekday().num_days_from_sunday() as i64;
    start_of_day_utc(dt - Duration::days(days_from_sun))
}

fn start_of_month_utc(dt: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(dt.year(), dt.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(dt)
}

/// Computes rotating or static session salt matching `getSalt` in `src/lib/crypto.ts`.
pub fn get_session_salt(salt_rotation: Option<&str>, created_at: DateTime<Utc>) -> String {
    let trimmed = salt_rotation.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return sha512_hex(&[&to_js_utc_string(start_of_month_utc(created_at))]);
    }

    match trimmed.to_ascii_lowercase().as_str() {
        "day" | "daily" => sha512_hex(&[&to_js_utc_string(start_of_day_utc(created_at))]),
        "week" | "weekly" => sha512_hex(&[&to_js_utc_string(start_of_week_sunday_utc(created_at))]),
        "month" | "monthly" => sha512_hex(&[&to_js_utc_string(start_of_month_utc(created_at))]),
        _ => sha512_hex(&[trimmed]),
    }
}

pub struct SessionResolveInput<'a> {
    pub source_id: Uuid,
    pub ip: &'a str,
    pub user_agent: &'a str,
    pub distinct_id: Option<&'a str>,
    pub client_salt: Option<&'a str>,
    pub salt_rotation: Option<&'a str>,
    pub enable_client_salt: bool,
    pub derived_secret: &'a str,
    pub created_at: DateTime<Utc>,
    pub now_unix: i64,
    pub cache: Option<&'a CollectionCache>,
    pub historical: bool,
}

/// Mirrors `resolveCollectionSession` in `src/lib/collection-session.ts`.
pub fn resolve_collection_session(input: &SessionResolveInput<'_>) -> ResolvedSession {
    let base_salt = get_session_salt(input.salt_rotation, input.created_at);
    let session_salt = match (input.enable_client_salt, input.client_salt) {
        (true, Some(cs)) if !cs.is_empty() => sha512_hex(&[&base_salt, cs]),
        _ => base_salt,
    };
    let visit_salt = sha512_hex(&[&to_js_utc_string(start_of_hour_utc(input.created_at))]);

    let source_str = input.source_id.to_string();
    let distinct = input.distinct_id.unwrap_or("");

    let session_id = deterministic_uuid(
        &[
            &source_str,
            input.ip,
            input.user_agent,
            &session_salt,
            distinct,
        ],
        input.derived_secret,
    );

    let session_str = session_id.to_string();
    let session_drift = input
        .cache
        .map(|c| c.session_id != session_id)
        .unwrap_or(false);

    let mut visit_id = input
        .cache
        .map(|c| c.visit_id)
        .unwrap_or_else(|| deterministic_uuid(&[&session_str, &visit_salt], input.derived_secret));
    let mut iat = input.cache.map(|c| c.iat).unwrap_or(input.now_unix);

    if session_drift || (!input.historical && input.now_unix - iat > SESSION_VISIT_TTL_SECS) {
        visit_id = deterministic_uuid(&[&session_str, &visit_salt], input.derived_secret);
        iat = input.now_unix;
    }

    ResolvedSession {
        session_id,
        visit_id,
        iat,
        session_drift,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_session_reuses_visit_within_30_min_and_rotates_after() {
        let source_id = Uuid::new_v4();
        let secret = sha512_hex(&["secret"]);
        let created_at = Utc.with_ymd_and_hms(2026, 5, 10, 14, 20, 0).unwrap();
        let now = created_at.timestamp();

        let first = resolve_collection_session(&SessionResolveInput {
            source_id,
            ip: "203.0.113.10",
            user_agent: "Mozilla/5.0",
            distinct_id: None,
            client_salt: None,
            salt_rotation: None,
            enable_client_salt: false,
            derived_secret: &secret,
            created_at,
            now_unix: now,
            cache: None,
            historical: false,
        });

        let cache = CollectionCache::new(
            Some(source_id),
            first.session_id,
            first.visit_id,
            first.iat,
            None,
        );

        // 10 minutes later in a new hour: cached visitId should be preserved!
        let later_10m = created_at + Duration::minutes(50);
        let second = resolve_collection_session(&SessionResolveInput {
            source_id,
            ip: "203.0.113.10",
            user_agent: "Mozilla/5.0",
            distinct_id: None,
            client_salt: None,
            salt_rotation: None,
            enable_client_salt: false,
            derived_secret: &secret,
            created_at: later_10m,
            now_unix: now + 600,
            cache: Some(&cache),
            historical: false,
        });
        assert_eq!(second.session_id, first.session_id);
        assert_eq!(second.visit_id, first.visit_id);

        // 31 minutes after iat: visitId rotates to the new hour's visitSalt.
        let expired = resolve_collection_session(&SessionResolveInput {
            source_id,
            ip: "203.0.113.10",
            user_agent: "Mozilla/5.0",
            distinct_id: None,
            client_salt: None,
            salt_rotation: None,
            enable_client_salt: false,
            derived_secret: &secret,
            created_at: later_10m,
            now_unix: now + 1801,
            cache: Some(&cache),
            historical: false,
        });
        assert_eq!(expired.session_id, first.session_id);
        assert_ne!(expired.visit_id, first.visit_id);
    }
}
