use std::env;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::crypto::sha512_hex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseBackendKind {
    Sqlite,
    Postgres,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub database_url: String,
    pub db_kind: DatabaseBackendKind,
    /// Derived 128-char hex SHA-512 secret (`secret()` in Umami `src/lib/crypto.ts`).
    pub derived_secret: String,
    pub base_path: String,
    pub api_url: String,
    pub collect_api_endpoint: Option<String>,
    pub tracker_script_names: Vec<String>,
    pub salt_rotation: Option<String>,
    pub enable_client_salt: bool,
    pub disable_bot_check: bool,
    pub remove_trailing_slash: bool,
    pub cloud_mode: bool,
    pub private_mode: bool,
    pub disable_telemetry: bool,
    pub disable_updates: bool,
    pub favicon_url: Option<String>,
    pub links_url: Option<String>,
    pub pixels_url: Option<String>,
    pub static_dir: Option<PathBuf>,
    pub openapi_path: Option<PathBuf>,
    pub tracker_script_path: Option<PathBuf>,
    pub recorder_script_path: Option<PathBuf>,
    pub two_factor_encryption_key: Option<[u8; 32]>,
    pub ignore_ip: Vec<String>,
    pub ignore_asn: Vec<u32>,
    pub skip_location_headers: bool,
    pub client_ip_header: Option<String>,
    pub geolite_db_path: Option<PathBuf>,
    pub geolite_asn_db_path: Option<PathBuf>,
    pub cors_max_age: u64,
    pub use_uuidv7: bool,
    pub mcp_enabled: bool,
    pub ingest_batch_size: usize,
    pub ingest_flush_ms: u64,
    pub ingest_sync: bool,
}

/// Runtime config exposed via `GET /api/config` for the decoupled static SPA frontend,
/// matching `Config` in `src/lib/config.ts`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrontendRuntimeConfig {
    pub cloud_mode: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favicon_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixels_url: Option<String>,
    pub private_mode: bool,
    pub session_deletion_enabled: bool,
    pub telemetry_disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracker_script_name: Option<String>,
    pub updates_disabled: bool,
}

fn env_bool(key: &str) -> bool {
    env::var(key)
        .ok()
        .map(|v| {
            let v = v.trim();
            !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")
        })
        .unwrap_or(false)
}

fn env_opt(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

impl AppConfig {
    pub fn from_env() -> Result<Self, String> {
        Self::from_env_with_secret(&env::var("APP_SECRET").unwrap_or_default())
    }

    pub fn from_env_with_secret(raw_secret: &str) -> Result<Self, String> {
        if matches!(raw_secret.trim(), "" | "replace-me-with-a-random-string") {
            return Err("APP_SECRET must be set to a non-empty, non-placeholder secret".into());
        }
        let host = env_opt("HOST")
            .or_else(|| env_opt("HOSTNAME"))
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let port = env_opt("PORT")
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(3000);

        let database_url =
            env_opt("DATABASE_URL").unwrap_or_else(|| "sqlite://umami.db?mode=rwc".to_string());

        let db_kind = if database_url.starts_with("postgres://")
            || database_url.starts_with("postgresql://")
        {
            DatabaseBackendKind::Postgres
        } else if database_url.starts_with("sqlite:") {
            DatabaseBackendKind::Sqlite
        } else {
            return Err(format!(
                "Unsupported DATABASE_URL scheme (expected sqlite:// or postgresql://): {database_url}"
            ));
        };

        let tracker_raw = env_opt("TRACKER_SCRIPT_NAME");
        let tracker_script_names = tracker_raw
            .as_deref()
            .map(|s| {
                s.split(',')
                    .map(|n| n.trim().trim_start_matches('/').to_string())
                    .filter(|n| !n.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        Ok(Self {
            host,
            port,
            database_url,
            db_kind,
            derived_secret: sha512_hex(&[raw_secret]),
            base_path: env_opt("BASE_PATH").unwrap_or_default(),
            api_url: env_opt("API_URL").unwrap_or_default(),
            collect_api_endpoint: env_opt("COLLECT_API_ENDPOINT"),
            tracker_script_names,
            salt_rotation: env_opt("SALT_ROTATION"),
            enable_client_salt: env_bool("ENABLE_CLIENT_SALT"),
            disable_bot_check: env_bool("DISABLE_BOT_CHECK"),
            remove_trailing_slash: env_bool("REMOVE_TRAILING_SLASH"),
            cloud_mode: env_bool("CLOUD_MODE"),
            private_mode: env_bool("PRIVATE_MODE"),
            disable_telemetry: env_bool("DISABLE_TELEMETRY"),
            disable_updates: env_bool("DISABLE_UPDATES"),
            favicon_url: env_opt("FAVICON_URL"),
            links_url: env_opt("LINKS_URL"),
            pixels_url: env_opt("PIXELS_URL"),
            static_dir: env_opt("STATIC_DIR").map(PathBuf::from),
            openapi_path: env_opt("OPENAPI_PATH").map(PathBuf::from),
            tracker_script_path: env_opt("TRACKER_SCRIPT_PATH").map(PathBuf::from),
            recorder_script_path: env_opt("RECORDER_SCRIPT_PATH").map(PathBuf::from),
            two_factor_encryption_key: env_opt("TWO_FACTOR_ENCRYPTION_KEY").and_then(|k| {
                if k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()) {
                    let bytes = hex::decode(k).ok()?;
                    let arr: [u8; 32] = bytes.try_into().ok()?;
                    Some(arr)
                } else {
                    None
                }
            }),
            ignore_ip: env_opt("IGNORE_IP")
                .map(|s| {
                    s.split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            ignore_asn: env_opt("IGNORE_ASN")
                .map(|s| {
                    s.split(',')
                        .filter_map(|x| {
                            let t = x.trim();
                            let t = t
                                .strip_prefix("AS")
                                .or_else(|| t.strip_prefix("as"))
                                .unwrap_or(t);
                            t.parse::<u32>().ok()
                        })
                        .collect()
                })
                .unwrap_or_default(),
            skip_location_headers: env_bool("SKIP_LOCATION_HEADERS"),
            client_ip_header: env_opt("CLIENT_IP_HEADER").map(|s| s.to_ascii_lowercase()),
            geolite_db_path: env_opt("GEOLITE_DB_PATH").map(PathBuf::from),
            geolite_asn_db_path: env_opt("GEOLITE_ASN_DB_PATH").map(PathBuf::from),
            cors_max_age: env_opt("CORS_MAX_AGE")
                .and_then(|v| v.parse().ok())
                .unwrap_or(86_400),
            use_uuidv7: env_bool("USE_UUIDV7"),
            mcp_enabled: env::var("MCP_ENABLED").ok().as_deref() == Some("1"),
            ingest_batch_size: env_opt("INGEST_BATCH_SIZE")
                .and_then(|v| v.parse().ok())
                .unwrap_or(500),
            ingest_flush_ms: env_opt("INGEST_FLUSH_MS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(100),
            ingest_sync: env_bool("INGEST_SYNC"),
        })
    }

    pub fn frontend_config(&self) -> FrontendRuntimeConfig {
        let tracker_script_name = if self.tracker_script_names.is_empty() {
            None
        } else {
            Some(self.tracker_script_names.join(","))
        };
        FrontendRuntimeConfig {
            cloud_mode: self.cloud_mode,
            favicon_url: self.favicon_url.clone(),
            links_url: self.links_url.clone(),
            pixels_url: self.pixels_url.clone(),
            private_mode: self.private_mode,
            session_deletion_enabled: true,
            telemetry_disabled: self.disable_telemetry,
            tracker_script_name,
            updates_disabled: self.disable_updates,
        }
    }
}

#[test]
fn rejects_missing_and_placeholder_secrets() {
    for secret in ["", "  ", " replace-me-with-a-random-string "] {
        assert!(AppConfig::from_env_with_secret(secret).is_err());
    }
}
