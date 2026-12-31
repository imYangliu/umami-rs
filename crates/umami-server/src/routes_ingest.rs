use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Redirect, Response};
use chrono::{DateTime, Utc};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use umami_core::constants::{
    CACHE_HEADER, CACHE_TOKEN_TYPE, MAX_RECORD_REQUEST_BYTES, TRANSPARENT_GIF_1X1, event_type,
    heatmap_event_type,
};
use umami_core::crypto::{create_token, parse_token, sha512_hex};
use umami_core::helpers::{new_uuid, normalize_recorder_config};
use umami_core::session::{CollectionCache, SessionResolveInput, resolve_collection_session};
use umami_core::{AppError, AppResult};
use umami_db::ingest_repo::{
    EventSource, EventWriteBundle, NewDataRow, NewErrorWrite, NewHeatmapRow, NewReplayRow,
    NewRevenueRow, NewSessionRow, NewWebsiteEventRow,
};
use umami_ingest::data_flatten::{
    extract_revenue, flatten_json, has_formula_trigger, is_revenue_out_of_range, truncate,
    validate_data_payload,
};
use umami_ingest::detect::{extract_client_info, is_blocked_ip, is_bot};
use umami_ingest::error_norm::normalize_error;
use umami_ingest::replay::{
    compress_replay_events, get_replay_viewport, has_full_snapshot, replay_event_count,
};
use uuid::Uuid;

use crate::AppState;

fn decode_uri_safe(s: &str) -> String {
    percent_decode_str(s)
        .decode_utf8()
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| s.to_string())
}

fn opt_trunc(s: Option<String>, max_len: usize) -> Option<String> {
    s.map(|v| truncate(&v, max_len).to_string())
}

fn parse_unix_ts(v: &Value) -> AppResult<i64> {
    let n = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    n.filter(|f| f.fract() == 0.0 && (0.0..=i32::MAX as f64).contains(f))
        .map(|f| f as i64)
        .ok_or_else(|| AppError::bad_request("Invalid timestamp"))
}

fn property_cost(data: &Map<String, Value>, prefix: usize) -> (usize, usize) {
    let (mut count, mut bytes) = (0, 0);
    for (key, value) in data {
        let key_bytes = (prefix + key.len()).min(2000);
        if let Some(child) = value.as_object() {
            let (fields, size) = property_cost(child, key_bytes + 1);
            count += fields;
            bytes += size;
        } else {
            count += 1;
            // The original payload already accounts for values. Also charge repeated
            // flattened keys, the row allocation, formatted numbers and distinct IDs.
            bytes += key_bytes + std::mem::size_of::<NewDataRow>() + 256;
        }
    }
    (count, bytes)
}

fn parse_opt_f64_bounded(obj: &Map<String, Value>, key: &str, max: f64) -> AppResult<Option<f64>> {
    let Some(v) = obj.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(f) = v.as_f64() else {
        return Err(AppError::bad_request(format!("Invalid {key}")));
    };
    if !f.is_finite() || f < 0.0 || f > max {
        return Err(AppError::bad_request(format!("{key} out of range")));
    }
    Ok(Some(f))
}

fn validate_url_or_path(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    if raw.starts_with('/') {
        return true;
    }
    url::Url::parse(raw)
        .map(|u| matches!(u.scheme(), "http" | "https"))
        .unwrap_or(false)
}

async fn process_single_send(
    state: &AppState,
    headers: &HeaderMap,
    raw_body: &Value,
    trust_error_size: bool,
) -> AppResult<Value> {
    let Some(root) = raw_body.as_object() else {
        return Err(AppError::bad_request("Bad request"));
    };
    let Some(msg_type) = root.get("type").and_then(Value::as_str) else {
        return Err(AppError::bad_request("Missing type"));
    };
    let Some(payload) = root.get("payload").and_then(Value::as_object) else {
        return Err(AppError::bad_request("Missing payload"));
    };

    if msg_type == "error" {
        if !trust_error_size && raw_body.to_string().len() > 48_000 {
            return Err(AppError::payload_too_large(
                48_000,
                raw_body.to_string().len(),
            ));
        }
        return process_error_collect(state, headers, payload).await;
    }

    if !matches!(msg_type, "event" | "identify" | "performance") {
        return Err(AppError::bad_request("Invalid type"));
    }

    const MAX_BUNDLE: usize = 256 * 1024;
    let payload_size = raw_body.to_string().len();
    if payload_size > MAX_BUNDLE {
        return Err(AppError::payload_too_large(MAX_BUNDLE, payload_size));
    }
    let website_id = payload
        .get("website")
        .and_then(Value::as_str)
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| AppError::bad_request("Invalid website UUID"))?;
    let link_id = payload
        .get("link")
        .and_then(Value::as_str)
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| AppError::bad_request("Invalid link UUID"))?;
    let pixel_id = payload
        .get("pixel")
        .and_then(Value::as_str)
        .map(Uuid::parse_str)
        .transpose()
        .map_err(|_| AppError::bad_request("Invalid pixel UUID"))?;

    let src_count = website_id.is_some() as u8 + link_id.is_some() as u8 + pixel_id.is_some() as u8;
    if src_count != 1 {
        return Err(AppError::bad_request(
            "Exactly one of website, link, or pixel must be provided",
        ));
    }
    let source_id = website_id.or(link_id).or(pixel_id).unwrap();

    // Validate name/tag formula triggers
    let name_opt = payload.get("name").and_then(Value::as_str);
    if let Some(n) = name_opt
        && has_formula_trigger(n)
    {
        return Err(AppError::bad_request("Invalid event name"));
    }
    let tag_opt = payload.get("tag").and_then(Value::as_str);
    if let Some(t) = tag_opt
        && has_formula_trigger(t)
    {
        return Err(AppError::bad_request("Invalid tag"));
    }

    // Validate hostname
    let hostname_opt = payload.get("hostname").and_then(Value::as_str);
    if let Some(h) = hostname_opt
        && !h.is_empty()
        && url::Url::parse(&format!("https://{h}")).is_err()
    {
        return Err(AppError::bad_request("Invalid hostname."));
    }

    // Validate url / referrer
    let url_opt = payload.get("url").and_then(Value::as_str);
    if let Some(u) = url_opt
        && !validate_url_or_path(u)
    {
        return Err(AppError::bad_request("Invalid url"));
    }
    let ref_opt = payload.get("referrer").and_then(Value::as_str);
    if let Some(r) = ref_opt
        && !r.is_empty()
        && !validate_url_or_path(r)
    {
        return Err(AppError::bad_request("Invalid referrer"));
    }

    // Validate custom data object
    let data_map = match payload.get("data") {
        None | Some(Value::Null) => None,
        Some(v) => {
            validate_data_payload(v, 1, false).map_err(AppError::bad_request)?;
            let Some(m) = v.as_object() else {
                return Err(AppError::bad_request("data must be an object"));
            };
            let (count, cost) = property_cost(m, 0);
            let materialized = payload_size + cost + std::mem::size_of::<EventWriteBundle>();
            if count > 256 || materialized > MAX_BUNDLE {
                return Err(AppError::payload_too_large(MAX_BUNDLE, materialized));
            }
            if msg_type == "event" && is_revenue_out_of_range(m) {
                return Err(AppError::bad_request("Revenue is out of range."));
            }
            Some(m)
        }
    };

    // Performance bounds
    let lcp = parse_opt_f64_bounded(payload, "lcp", 60_000.0)?;
    let inp = parse_opt_f64_bounded(payload, "inp", 60_000.0)?;
    let cls = parse_opt_f64_bounded(payload, "cls", 100.0)?;
    let fcp = parse_opt_f64_bounded(payload, "fcp", 60_000.0)?;
    let ttfb = parse_opt_f64_bounded(payload, "ttfb", 60_000.0)?;

    // Timestamp (unix seconds)
    let ts_sec_opt = payload.get("timestamp").map(parse_unix_ts).transpose()?;
    let historical = ts_sec_opt.is_some();
    let created_at = match ts_sec_opt {
        Some(sec) => DateTime::<Utc>::from_timestamp(sec, 0).unwrap_or_else(Utc::now),
        None => Utc::now(),
    };

    // Cache header check (websites only)
    let mut cache: Option<CollectionCache> = None;
    let source = if let Some(wid) = website_id {
        if let Some(raw_cache) = headers.get(CACHE_HEADER).and_then(|h| h.to_str().ok())
            && let Some(c) = parse_token::<CollectionCache>(raw_cache, &state.config.derived_secret)
            && c.token_type == CACHE_TOKEN_TYPE
            && c.website_id == Some(wid)
        {
            cache = Some(c);
        }
        let ws = state
            .db
            .get_website(wid)
            .await
            .map_err(AppError::internal)?
            .filter(|w| w.deleted_at.is_none())
            .ok_or_else(|| AppError::bad_request("Website not found."))?;
        if let (Some(reset), Some(c)) = (ws.reset_at, &cache)
            && c.iat <= reset.timestamp()
        {
            cache = None;
        }
        EventSource::Website(ws.created_at, ws.reset_at)
    } else if link_id.is_some() {
        EventSource::Link
    } else {
        EventSource::Pixel
    };

    let mut session_link_id = cache.as_ref().and_then(|c| c.session_link_id.clone());

    let client = extract_client_info(
        headers,
        payload.get("ip").and_then(Value::as_str),
        payload.get("userAgent").and_then(Value::as_str),
        payload.get("browser").and_then(Value::as_str),
        payload.get("os").and_then(Value::as_str),
        payload.get("device").and_then(Value::as_str),
        payload.get("screen").and_then(Value::as_str),
        &state.config,
        state.ingest.geo_reader(),
    );

    if !state.config.disable_bot_check && is_bot(&client.user_agent) {
        return Ok(json!({ "beep": "boop" }));
    }
    if is_blocked_ip(&client.ip, &state.config) {
        return Err(AppError::forbidden());
    }

    let distinct_id = payload
        .get("id")
        .and_then(Value::as_str)
        .map(|s| truncate(s, 50).to_string());
    let client_salt = payload.get("salt").and_then(Value::as_str);
    let now_unix = Utc::now().timestamp();

    let mut resolved = resolve_collection_session(&SessionResolveInput {
        source_id,
        ip: &client.ip,
        user_agent: &client.user_agent,
        distinct_id: distinct_id.as_deref(),
        client_salt,
        salt_rotation: state.config.salt_rotation.as_deref(),
        enable_client_salt: state.config.enable_client_salt,
        derived_secret: &state.config.derived_secret,
        created_at,
        now_unix,
        cache: cache.as_ref(),
        historical,
    });

    // Anonymous -> identified session claim continuity
    if let (Some(wid), Some(did), Some(c)) = (website_id, distinct_id.as_deref(), cache.as_ref())
        && resolved.session_drift
    {
        let fp = resolve_collection_session(&SessionResolveInput {
            source_id,
            ip: &client.ip,
            user_agent: &client.user_agent,
            distinct_id: None,
            client_salt,
            salt_rotation: state.config.salt_rotation.as_deref(),
            enable_client_salt: state.config.enable_client_salt,
            derived_secret: &state.config.derived_secret,
            created_at,
            now_unix,
            cache: Some(c),
            historical,
        });
        if fp.session_id == c.session_id {
            let claim_hash = sha512_hex(&[&c.session_id.to_string(), did]);
            if c.session_link_id.as_deref() == Some(claim_hash.as_str()) {
                resolved = fp;
            } else if state
                .db
                .try_claim_anonymous_session(wid, c.session_id, did, created_at)
                .await
                .unwrap_or(false)
            {
                resolved = fp;
                session_link_id = Some(claim_hash);
            }
        }
    }

    let screen = payload
        .get("screen")
        .and_then(Value::as_str)
        .map(|s| truncate(s, 11).to_string());
    let language = payload
        .get("language")
        .and_then(Value::as_str)
        .map(|s| truncate(s, 35).to_string());
    let page_title = payload
        .get("title")
        .and_then(Value::as_str)
        .map(|s| truncate(&decode_uri_safe(s), 500).to_string());

    // A cache token can be issued before the first batch commits. Each event must
    // be independently persistable when the worker splits a failed batch.
    let new_session = if msg_type != "identify" || cache.is_none() || resolved.session_drift {
        Some(NewSessionRow {
            id: resolved.session_id,
            website_id: source_id,
            browser: opt_trunc(client.browser.clone(), 20),
            os: opt_trunc(client.os.clone(), 20),
            device: opt_trunc(client.device.clone(), 20),
            screen,
            language,
            country: opt_trunc(client.country.clone(), 2),
            region: opt_trunc(client.region.clone(), 20),
            city: opt_trunc(client.city.clone(), 50),
            distinct_id: distinct_id.clone(),
            created_at,
        })
    } else {
        None
    };

    if msg_type == "identify" {
        if let Some(ref s) = new_session {
            state
                .db
                .ensure_session(s)
                .await
                .map_err(AppError::internal)?;
        }
        if let (Some(wid), Some(did)) = (website_id, distinct_id.as_deref()) {
            let link_hash = sha512_hex(&[&resolved.session_id.to_string(), did]);
            if session_link_id.as_deref() != Some(link_hash.as_str()) {
                let _ = state
                    .db
                    .save_session_link_and_update(wid, resolved.session_id, did, created_at)
                    .await;
                session_link_id = Some(link_hash);
            }
        }
        if let Some(dm) = data_map {
            let kvs = flatten_json(dm);
            let rows: Vec<NewDataRow> = kvs
                .into_iter()
                .map(|kv| NewDataRow {
                    id: new_uuid(state.config.use_uuidv7),
                    website_id: source_id,
                    target_id: resolved.session_id,
                    data_key: kv.data_key,
                    string_value: kv.string_value,
                    number_value: kv.number_value,
                    date_value: kv.date_value,
                    data_type: kv.data_type,
                    distinct_id: distinct_id.clone(),
                    created_at,
                })
                .collect();
            state
                .db
                .upsert_session_data(&rows)
                .await
                .map_err(AppError::internal)?;
        }
    } else if msg_type == "event" {
        let base_str = match hostname_opt {
            Some(h) if !h.is_empty() => format!("https://{h}"),
            _ => "https://localhost".to_string(),
        };
        let base = url::Url::parse(&base_str)
            .unwrap_or_else(|_| url::Url::parse("https://localhost").unwrap());
        let raw_url = url_opt.unwrap_or("/");
        let current_url = base.join(raw_url).unwrap_or_else(|_| base.clone());

        let mut url_path = if current_url.path() == "/undefined" {
            String::new()
        } else {
            match current_url.fragment() {
                Some(frag) => format!("{}#{frag}", current_url.path()),
                None => current_url.path().to_string(),
            }
        };
        if state.config.remove_trailing_slash && url_path.len() > 1 {
            if let Some(hash_pos) = url_path.find('#') {
                if hash_pos > 1 && url_path.as_bytes()[hash_pos - 1] == b'/' {
                    url_path.remove(hash_pos - 1);
                }
            } else if url_path.ends_with('/') {
                url_path.pop();
            }
        }
        let url_query = current_url.query().map(|s| truncate(s, 500).to_string());
        let url_domain = current_url
            .host_str()
            .map(|h| h.strip_prefix("www.").unwrap_or(h).to_string())
            .unwrap_or_default();

        let query_param = |k: &str| -> Option<String> {
            current_url
                .query_pairs()
                .find(|(pk, _)| pk == k)
                .map(|(_, pv)| truncate(pv.as_ref(), 255).to_string())
        };

        let mut referrer_path = None;
        let mut referrer_query = None;
        let mut referrer_domain = None;
        if let Some(r_raw) = ref_opt.filter(|s| !s.is_empty()) {
            let event_domain = hostname_opt
                .filter(|h| !h.is_empty())
                .map(|h| {
                    url::Url::parse(&format!("https://{h}"))
                        .ok()
                        .and_then(|u| u.host_str().map(ToString::to_string))
                        .unwrap_or_else(|| h.to_string())
                })
                .map(|h| h.strip_prefix("www.").unwrap_or(&h).to_string())
                .unwrap_or_else(|| url_domain.clone());
            let ref_base = if !event_domain.is_empty() {
                url::Url::parse(&format!("https://{event_domain}")).unwrap_or_else(|_| base.clone())
            } else {
                base.clone()
            };
            if let Ok(ref_url) = ref_base.join(r_raw) {
                referrer_path = Some(truncate(&decode_uri_safe(ref_url.path()), 500).to_string());
                referrer_query = ref_url.query().map(|s| truncate(s, 500).to_string());
                let rd = ref_url
                    .host_str()
                    .map(|h| h.strip_prefix("www.").unwrap_or(h).to_string());
                if rd.as_deref() != Some(event_domain.as_str()) {
                    referrer_domain = rd.map(|s| truncate(s.as_str(), 500).to_string());
                }
            }
        }

        let ev_type = if link_id.is_some() {
            event_type::LINK_EVENT
        } else if pixel_id.is_some() {
            event_type::PIXEL_EVENT
        } else if name_opt.is_some() {
            event_type::CUSTOM_EVENT
        } else {
            event_type::PAGE_VIEW
        };

        let event_id = new_uuid(state.config.use_uuidv7);
        let event_row = NewWebsiteEventRow {
            id: event_id,
            website_id: source_id,
            session_id: resolved.session_id,
            visit_id: resolved.visit_id,
            created_at,
            url_path: truncate(&decode_uri_safe(&url_path), 500).to_string(),
            url_query,
            utm_source: query_param("utm_source"),
            utm_medium: query_param("utm_medium"),
            utm_campaign: query_param("utm_campaign"),
            utm_content: query_param("utm_content"),
            utm_term: query_param("utm_term"),
            referrer_path,
            referrer_query,
            referrer_domain,
            page_title,
            gclid: query_param("gclid"),
            fbclid: query_param("fbclid"),
            msclkid: query_param("msclkid"),
            ttclid: query_param("ttclid"),
            li_fat_id: query_param("li_fat_id"),
            twclid: query_param("twclid"),
            event_type: ev_type,
            event_name: name_opt.map(|s| truncate(s, 50).to_string()),
            tag: tag_opt.map(|s| truncate(s, 50).to_string()),
            hostname: Some(
                truncate(
                    hostname_opt
                        .filter(|h| !h.is_empty())
                        .unwrap_or(&url_domain),
                    100,
                )
                .to_string(),
            ),
            lcp: None,
            inp: None,
            cls: None,
            fcp: None,
            ttfb: None,
        };

        let mut event_data = Vec::new();
        let mut revenue = None;
        if let Some(dm) = data_map {
            for kv in flatten_json(dm) {
                event_data.push(NewDataRow {
                    id: new_uuid(state.config.use_uuidv7),
                    website_id: source_id,
                    target_id: event_id,
                    data_key: kv.data_key,
                    string_value: kv.string_value,
                    number_value: kv.number_value,
                    date_value: kv.date_value,
                    data_type: kv.data_type,
                    distinct_id: None,
                    created_at,
                });
            }
            if let Some((currency, rev_amount)) = extract_revenue(dm) {
                revenue = Some(NewRevenueRow {
                    id: new_uuid(state.config.use_uuidv7),
                    website_id: source_id,
                    session_id: resolved.session_id,
                    event_id,
                    event_name: name_opt
                        .map(|s| truncate(s, 50).to_string())
                        .unwrap_or_default(),
                    currency,
                    revenue: rev_amount,
                    created_at,
                });
            }
        }

        state
            .ingest
            .enqueue_event(EventWriteBundle {
                source,
                session: new_session,
                event: event_row,
                event_data,
                revenue,
            })
            .await?;
    } else {
        // performance
        let base_str = match hostname_opt {
            Some(h) if !h.is_empty() => format!("https://{h}"),
            _ => "https://localhost".to_string(),
        };
        let base = url::Url::parse(&base_str)
            .unwrap_or_else(|_| url::Url::parse("https://localhost").unwrap());
        let current_url = base
            .join(url_opt.unwrap_or("/"))
            .unwrap_or_else(|_| base.clone());
        let url_path = if current_url.path() == "/undefined" {
            String::new()
        } else {
            current_url.path().to_string()
        };

        let event_row = NewWebsiteEventRow {
            id: new_uuid(state.config.use_uuidv7),
            website_id: source_id,
            session_id: resolved.session_id,
            visit_id: resolved.visit_id,
            created_at,
            url_path: truncate(&url_path, 500).to_string(),
            url_query: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            utm_content: None,
            utm_term: None,
            referrer_path: None,
            referrer_query: None,
            referrer_domain: None,
            page_title,
            gclid: None,
            fbclid: None,
            msclkid: None,
            ttclid: None,
            li_fat_id: None,
            twclid: None,
            event_type: event_type::PERFORMANCE,
            event_name: None,
            tag: None,
            hostname: hostname_opt.map(|s| truncate(s, 100).to_string()),
            lcp,
            inp,
            cls,
            fcp,
            ttfb,
        };
        state
            .ingest
            .enqueue_event(EventWriteBundle {
                source,
                session: new_session,
                event: event_row,
                event_data: Vec::new(),
                revenue: None,
            })
            .await?;
    }

    let cache_claims = CollectionCache::new(
        website_id,
        resolved.session_id,
        resolved.visit_id,
        resolved.iat,
        session_link_id,
    );
    let token =
        create_token(&cache_claims, &state.config.derived_secret).map_err(AppError::internal)?;

    Ok(json!({
        "cache": token,
        "sessionId": resolved.session_id,
        "visitId": resolved.visit_id,
    }))
}

async fn process_error_collect(
    state: &AppState,
    headers: &HeaderMap,
    payload: &Map<String, Value>,
) -> AppResult<Value> {
    if payload.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(AppError::bad_request("Unsupported error payload version."));
    }
    let website_id = payload
        .get("website")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| AppError::bad_request("Invalid website UUID."))?;
    let event_id = payload
        .get("eventId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| AppError::bad_request("Invalid eventId UUID."))?;
    let ts_ms = payload
        .get("timestamp")
        .and_then(Value::as_i64)
        .filter(|t| *t > 0)
        .ok_or_else(|| AppError::bad_request("Invalid timestamp."))?;
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 200)
        .ok_or_else(|| AppError::bad_request("Invalid error name."))?;
    let message = payload
        .get("message")
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 2000)
        .ok_or_else(|| AppError::bad_request("Invalid error message."))?;
    let url_raw = payload
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 2000)
        .ok_or_else(|| AppError::bad_request("Invalid error url."))?;

    let ws = state
        .db
        .get_website(website_id)
        .await
        .map_err(AppError::internal)?
        .filter(|w| w.deleted_at.is_none())
        .ok_or_else(|| AppError::bad_request("Website not found."))?;

    let now_ms = Utc::now().timestamp_millis();
    if ts_ms > now_ms + 300_000
        || ws
            .reset_at
            .map(|r| ts_ms <= r.timestamp_millis())
            .unwrap_or(false)
    {
        return Err(AppError::bad_request("Error timestamp is out of range."));
    }

    let mut cache: Option<CollectionCache> = None;
    if let Some(raw_cache) = headers.get(CACHE_HEADER).and_then(|h| h.to_str().ok()) {
        let Some(c) = parse_token::<CollectionCache>(raw_cache, &state.config.derived_secret)
        else {
            return Err(AppError::bad_request("Invalid session token."));
        };
        if c.token_type != CACHE_TOKEN_TYPE || c.website_id != Some(website_id) {
            return Err(AppError::bad_request("Invalid session token."));
        }
        cache = Some(c);
    }

    // Never accept caller-supplied IP/UA overrides on error route.
    let info = extract_client_info(
        headers,
        None,
        None,
        None,
        None,
        None,
        payload.get("screen").and_then(Value::as_str),
        &state.config,
        state.ingest.geo_reader(),
    );
    if !state.config.disable_bot_check && is_bot(&info.user_agent) {
        return Ok(json!({ "ok": false, "reason": "bot" }));
    }
    if is_blocked_ip(&info.ip, &state.config) {
        return Err(AppError::forbidden());
    }

    let limit = std::env::var("ERRORS_PER_MINUTE")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|v| *v > 0)
        .map(|v| v.min(100_000))
        .unwrap_or(120);
    if !state
        .db
        .consume_error_quota(website_id, limit)
        .await
        .map_err(AppError::internal)?
    {
        return Err(AppError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate-limited",
            "Error quota exceeded.",
        ));
    }

    let created_at = DateTime::<Utc>::from_timestamp_millis(ts_ms).unwrap_or_else(Utc::now);
    let distinct_id = payload
        .get("id")
        .and_then(Value::as_str)
        .map(|s| truncate(s, 50).to_string());
    let resolved = resolve_collection_session(&SessionResolveInput {
        source_id: website_id,
        ip: &info.ip,
        user_agent: &info.user_agent,
        distinct_id: distinct_id.as_deref(),
        client_salt: payload.get("salt").and_then(Value::as_str),
        salt_rotation: state.config.salt_rotation.as_deref(),
        enable_client_salt: state.config.enable_client_salt,
        derived_secret: &state.config.derived_secret,
        created_at,
        now_unix: Utc::now().timestamp(),
        cache: cache.as_ref(),
        historical: false,
    });

    state
        .db
        .ensure_session(&NewSessionRow {
            id: resolved.session_id,
            website_id,
            browser: opt_trunc(info.browser.clone(), 20),
            os: opt_trunc(info.os.clone(), 20),
            device: opt_trunc(info.device.clone(), 20),
            screen: payload
                .get("screen")
                .and_then(Value::as_str)
                .map(|s| truncate(s, 11).to_string()),
            language: payload
                .get("language")
                .and_then(Value::as_str)
                .map(|s| truncate(s, 35).to_string()),
            country: None,
            region: None,
            city: None,
            distinct_id,
            created_at,
        })
        .await
        .map_err(AppError::internal)?;

    let empty_tags = Map::new();
    let tags = payload
        .get("tags")
        .and_then(Value::as_object)
        .unwrap_or(&empty_tags);
    if tags.len() > 20 {
        return Err(AppError::bad_request("Too many error tags."));
    }
    let custom_fp: Option<Vec<String>> =
        payload
            .get("fingerprint")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            });
    let norm = normalize_error(
        website_id,
        name,
        message,
        payload.get("stack").and_then(Value::as_str).unwrap_or(""),
        url_raw,
        payload.get("release").and_then(Value::as_str).unwrap_or(""),
        payload
            .get("environment")
            .and_then(Value::as_str)
            .unwrap_or("production"),
        tags,
        custom_fp.as_deref(),
    );

    let title = truncate(&format!("{}: {}", norm.name, norm.message), 2200).to_string();
    state
        .db
        .save_error_event(&NewErrorWrite {
            issue_id: norm.issue_id,
            website_id,
            fingerprint: norm.fingerprint,
            title,
            event_id,
            session_id: resolved.session_id,
            visit_id: resolved.visit_id,
            created_at,
            received_at: Utc::now(),
            name: norm.name,
            message: norm.message,
            stack: norm.stack,
            frames: serde_json::to_value(&norm.frames).unwrap_or_else(|_| json!([])),
            tags: Value::Object(norm.tags),
            handled: payload
                .get("handled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            url_path: norm.url_path,
            release: norm.release,
            environment: norm.environment,
            browser: info
                .browser
                .as_deref()
                .map(|s| truncate(s, 50))
                .unwrap_or("")
                .to_string(),
            os: info
                .os
                .as_deref()
                .map(|s| truncate(s, 50))
                .unwrap_or("")
                .to_string(),
            device: info
                .device
                .as_deref()
                .map(|s| truncate(s, 50))
                .unwrap_or("")
                .to_string(),
        })
        .await
        .map_err(AppError::internal)?;

    let cache_claims = CollectionCache::new(
        Some(website_id),
        resolved.session_id,
        resolved.visit_id,
        resolved.iat,
        cache.and_then(|c| c.session_link_id),
    );
    let token =
        create_token(&cache_claims, &state.config.derived_secret).map_err(AppError::internal)?;

    Ok(json!({
        "ok": true,
        "eventId": event_id,
        "issueId": norm.issue_id,
        "cache": token,
    }))
}

/// `POST /api/send`
pub async fn send_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Response {
    let val: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return AppError::bad_request("Invalid JSON").into_response(),
    };
    let is_error_type = val.get("type").and_then(Value::as_str) == Some("error");
    if is_error_type && bytes.len() > 48_000 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            [(
                header::ACCESS_CONTROL_EXPOSE_HEADERS,
                HeaderValue::from_static("Retry-After"),
            )],
            Json(json!({
                "error": {
                    "message": "Payload too large",
                    "code": "payload-too-large",
                    "status": 413,
                    "maxBytes": 48000
                }
            })),
        )
            .into_response();
    }

    match process_single_send(&state, &headers, &val, is_error_type).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => {
            if e.status == StatusCode::TOO_MANY_REQUESTS {
                let mut r = e.into_response();
                r.headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("60"));
                r.headers_mut().insert(
                    header::ACCESS_CONTROL_EXPOSE_HEADERS,
                    HeaderValue::from_static("Retry-After"),
                );
                return r;
            }
            e.into_response()
        }
    }
}

/// `POST /api/batch`
pub async fn batch_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    bytes: Bytes,
) -> AppResult<Json<Value>> {
    let items: Vec<Value> =
        serde_json::from_slice(&bytes).map_err(|_| AppError::bad_request("Expected JSON array"))?;
    if items.len() > 500 {
        return Err(AppError::bad_request("Batch size exceeds 500"));
    }

    let mut errors = Vec::new();
    let mut cache: Option<Value> = None;
    for (idx, item) in items.iter().enumerate() {
        match process_single_send(&state, &headers, item, false).await {
            Ok(v) => {
                if cache.is_none()
                    && let Some(c) = v.get("cache")
                {
                    cache = Some(c.clone());
                }
            }
            Err(e) => {
                errors.push(json!({
                    "index": idx,
                    "response": {
                        "error": {
                            "message": e.message,
                            "code": e.code,
                            "status": e.status.as_u16(),
                        }
                    }
                }));
            }
        }
    }

    let processed = items.len() - errors.len();
    let err_count = errors.len();
    Ok(Json(json!({
        "size": items.len(),
        "processed": processed,
        "errors": err_count,
        "details": errors,
        "cache": cache,
    })))
}

#[derive(Debug, Deserialize)]
struct RecordEnvelope {
    #[serde(rename = "type")]
    record_type: String,
    payload: RecordPayload,
}

#[derive(Debug, Deserialize)]
struct RecordPayload {
    website: Uuid,
    events: Vec<Value>,
    timestamp: Option<Value>,
}

fn get_url_path_simple(raw: &str) -> String {
    if let Ok(u) = url::Url::parse(raw) {
        let p = u.path();
        if p.is_empty() {
            "/".into()
        } else {
            p.to_string()
        }
    } else if raw.starts_with('/') {
        let s = raw.split(['?', '#']).next().unwrap_or("/");
        if s.is_empty() {
            "/".into()
        } else {
            s.to_string()
        }
    } else {
        "/".into()
    }
}

pub async fn record_options(State(state): State<AppState>) -> Response {
    (
        StatusCode::NO_CONTENT,
        [
            (
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            ),
            (
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("POST, OPTIONS"),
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

/// `POST /api/record`
pub async fn record_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    bytes: Bytes,
) -> AppResult<Json<Value>> {
    if bytes.len() > MAX_RECORD_REQUEST_BYTES {
        return Err(AppError::payload_too_large(
            MAX_RECORD_REQUEST_BYTES,
            bytes.len(),
        ));
    }
    let env: RecordEnvelope =
        serde_json::from_slice(&bytes).map_err(|_| AppError::bad_request("Bad request"))?;
    if !matches!(env.record_type.as_str(), "record" | "heatmap") || env.payload.events.len() > 200 {
        return Err(AppError::bad_request("Invalid record payload"));
    }
    let fallback_sec = env
        .payload
        .timestamp
        .as_ref()
        .map(parse_unix_ts)
        .transpose()?
        .unwrap_or_else(|| Utc::now().timestamp());
    let chunk_index = i32::try_from(fallback_sec)
        .ok()
        .filter(|i| *i >= 0)
        .ok_or_else(|| AppError::bad_request("Invalid timestamp"))?;
    let fallback_ms = fallback_sec
        .checked_mul(1000)
        .ok_or_else(|| AppError::bad_request("Invalid timestamp"))?;

    if env.payload.events.is_empty() {
        return Ok(Json(json!({ "ok": true })));
    }

    let raw_cache = headers
        .get(CACHE_HEADER)
        .and_then(|h| h.to_str().ok())
        .ok_or_else(|| AppError::bad_request("Missing session token."))?;
    let cache = parse_token::<CollectionCache>(raw_cache, &state.config.derived_secret)
        .filter(|c| c.token_type == CACHE_TOKEN_TYPE && c.website_id == Some(env.payload.website))
        .ok_or_else(|| AppError::bad_request("Invalid session token."))?;

    let ws = state
        .db
        .get_website(env.payload.website)
        .await
        .map_err(AppError::internal)?
        .filter(|w| w.deleted_at.is_none())
        .ok_or_else(|| AppError::bad_request("Website not found."))?;

    if !ws.recorder_enabled {
        return Ok(Json(json!({ "ok": false, "reason": "recorder_disabled" })));
    }
    let rec_cfg = ws
        .replay_config
        .as_ref()
        .map(normalize_recorder_config)
        .unwrap_or_else(|| json!({}));

    let info = extract_client_info(
        &headers,
        None,
        None,
        None,
        None,
        None,
        None,
        &state.config,
        state.ingest.geo_reader(),
    );
    if !state.config.disable_bot_check && is_bot(&info.user_agent) {
        return Ok(Json(json!({ "beep": "boop" })));
    }
    if is_blocked_ip(&info.ip, &state.config) {
        return Err(AppError::forbidden());
    }

    if env.record_type == "record" {
        if rec_cfg.get("replayEnabled").and_then(Value::as_bool) != Some(true) {
            return Ok(Json(json!({ "ok": false, "reason": "replay_disabled" })));
        }
        let mut min_ts = i64::MAX;
        let mut max_ts = i64::MIN;
        for ev in &env.payload.events {
            if let Some(t) = ev.get("timestamp").and_then(Value::as_f64)
                && t.is_finite()
                && t > 0.0
            {
                let ti = t as i64;
                min_ts = min_ts.min(ti);
                max_ts = max_ts.max(ti);
            }
        }
        if min_ts == i64::MAX {
            min_ts = fallback_ms;
            max_ts = fallback_ms;
        }
        let viewport = get_replay_viewport(&env.payload.events);
        let compressed = compress_replay_events(&env.payload.events).map_err(AppError::internal)?;
        state
            .db
            .save_replay_chunk(&NewReplayRow {
                id: new_uuid(state.config.use_uuidv7),
                website_id: env.payload.website,
                session_id: cache.session_id,
                visit_id: cache.visit_id,
                chunk_index,
                events_compressed: compressed,
                event_count: replay_event_count(&env.payload.events),
                has_full_snapshot: has_full_snapshot(&env.payload.events),
                viewport_w: viewport.map(|v| v.0),
                viewport_h: viewport.map(|v| v.1),
                started_at: DateTime::<Utc>::from_timestamp_millis(min_ts).unwrap_or_else(Utc::now),
                ended_at: DateTime::<Utc>::from_timestamp_millis(max_ts).unwrap_or_else(Utc::now),
                created_at: Utc::now(),
            })
            .await
            .map_err(AppError::internal)?;
        return Ok(Json(json!({ "ok": true })));
    }

    // heatmap
    if rec_cfg.get("heatmapEnabled").and_then(Value::as_bool) != Some(true) {
        return Ok(Json(json!({ "ok": false, "reason": "heatmap_disabled" })));
    }
    let mut rows = Vec::with_capacity(env.payload.events.len());
    for ev in &env.payload.events {
        let Some(obj) = ev.as_object() else { continue };
        let Some(etype) = obj.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(u) = obj.get("url").and_then(Value::as_str) else {
            continue;
        };
        let gi = |k: &str| obj.get(k).and_then(Value::as_f64).map(|f| f as i32);
        let ts_ms = obj
            .get("timestamp")
            .and_then(Value::as_f64)
            .map(|f| f as i64)
            .unwrap_or(fallback_ms);
        let (ht, x, y, px, py, sp) = match etype {
            "click" => (
                heatmap_event_type::CLICK,
                gi("x"),
                gi("y"),
                gi("pageX"),
                gi("pageY"),
                None,
            ),
            "scroll" => (
                heatmap_event_type::SCROLL,
                None,
                None,
                None,
                None,
                gi("scrollPct"),
            ),
            _ => continue,
        };
        rows.push(NewHeatmapRow {
            id: new_uuid(state.config.use_uuidv7),
            website_id: env.payload.website,
            session_id: cache.session_id,
            visit_id: cache.visit_id,
            url_path: truncate(&get_url_path_simple(u), 500).to_string(),
            event_type: ht,
            x,
            y,
            page_x: px,
            page_y: py,
            page_w: gi("pageW"),
            page_h: gi("pageH"),
            viewport_w: gi("viewportW"),
            viewport_h: gi("viewportH"),
            scroll_pct: sp,
            created_at: DateTime::<Utc>::from_timestamp_millis(ts_ms).unwrap_or_else(Utc::now),
        });
    }
    let _ = state.db.save_heatmap_events(&rows).await;
    Ok(Json(json!({ "ok": true })))
}

/// `GET /q/{slug}` — tracked short link redirect
pub async fn redirect_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Response {
    let Some(link) = state.db.get_link_by_slug(&slug).await.ok().flatten() else {
        return AppError::not_found().into_response();
    };
    let Some(destination) =
        umami_core::helpers::validated_link_url(&link.url, state.config.cloud_mode)
    else {
        return AppError::not_found().into_response();
    };
    let payload = json!({
        "type": "event",
        "payload": {
            "link": link.id,
            "url": format!("/q/{slug}"),
            "referrer": headers.get(header::REFERER).and_then(|h| h.to_str().ok()),
        }
    });
    let _ = process_single_send(&state, &headers, &payload, false).await;
    Redirect::temporary(destination.as_str()).into_response()
}

/// `GET /p/{slug}` — tracked 1x1 transparent GIF pixel
pub async fn pixel_gif(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Response {
    let Some(pixel) = state.db.get_pixel_by_slug(&slug).await.ok().flatten() else {
        return AppError::not_found().into_response();
    };
    let payload = json!({
        "type": "event",
        "payload": {
            "pixel": pixel.id,
            "url": format!("/p/{slug}"),
            "referrer": headers.get(header::REFERER).and_then(|h| h.to_str().ok()),
        }
    });
    let _ = process_single_send(&state, &headers, &payload, false).await;
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/gif")),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-cache, no-store, must-revalidate"),
            ),
            (header::PRAGMA, HeaderValue::from_static("no-cache")),
            (header::EXPIRES, HeaderValue::from_static("0")),
        ],
        TRANSPARENT_GIF_1X1,
    )
        .into_response()
}
