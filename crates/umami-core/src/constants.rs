use uuid::{Uuid, uuid};

pub const CURRENT_VERSION: &str = "3.5.1";

/// Default admin user seeded on first migration (`prisma/migrations/01_init`).
pub const SYSTEM_USER_ID: Uuid = uuid!("41e2b680-648e-4b09-bcd7-3e2b10c06264");
pub const SYSTEM_USER_USERNAME: &str = "admin";
pub const SYSTEM_USER_PASSWORD_HASH: &str =
    "$2b$10$BUli0c.muyCW1ErNJc3jL.vFRFtFJWrT8/GcR4A.sUdCznaXiqFXa";

pub const SHARE_TOKEN_HEADER: &str = "x-umami-share-token";
pub const SHARE_CONTEXT_HEADER: &str = "x-umami-share-context";
pub const CACHE_HEADER: &str = "x-umami-cache";

pub const SHARE_TOKEN_TYPE: &str = "share";
pub const CACHE_TOKEN_TYPE: &str = "cache";
pub const PARTIAL_AUTH_TOKEN_TYPE: &str = "partial-auth";
pub const ENTITY_TYPE_BOARD: i32 = 4;

pub const API_KEY_PREFIX: &str = "umami_";
pub const API_KEY_RANDOM_LEN: usize = 32;
pub const API_KEY_DISPLAY_LEN: usize = 14; // "umami_" (6) + 8
pub const API_KEY_LAST_USED_INTERVAL_SECS: i64 = 5 * 60;

pub const API_KEY_BLOCKED_PATHS: &[&str] = &[
    "/api/me/password",
    "/api/me/api-keys",
    "/api/2fa",
    "/api/auth",
    "/api/users",
    "/api/admin",
];

pub const DEFAULT_PAGE_SIZE: u64 = 20;
pub const MAX_PAGING_RESULTS: u64 = 10_000;
pub const MAX_RECORD_REQUEST_BYTES: usize = 1_000_000;
pub const SESSION_VISIT_TTL_SECS: i64 = 1800; // 30 minutes
pub const AUTH_SESSION_TTL_SECS: i64 = 60 * 60 * 24 * 30; // 30 days
pub const TELEMETRY_PIXEL: &str = "https://i.umami.is/a.png";

/// Transparent 1x1 GIF served by `/p/{slug}`.
pub const TRANSPARENT_GIF_1X1: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0xff, 0xff, 0xff,
    0x00, 0x00, 0x00, 0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3b,
];

pub mod roles {
    pub const ADMIN: &str = "admin";
    pub const USER: &str = "user";
    pub const VIEW_ONLY: &str = "view-only";
    pub const TEAM_OWNER: &str = "team-owner";
    pub const TEAM_MANAGER: &str = "team-manager";
    pub const TEAM_MEMBER: &str = "team-member";
    pub const TEAM_VIEW_ONLY: &str = "team-view-only";
}

pub mod event_type {
    pub const PAGE_VIEW: i32 = 1;
    pub const CUSTOM_EVENT: i32 = 2;
    pub const LINK_EVENT: i32 = 3;
    pub const PIXEL_EVENT: i32 = 4;
    pub const PERFORMANCE: i32 = 5;
}

pub mod heatmap_event_type {
    pub const CLICK: i32 = 1;
    pub const SCROLL: i32 = 2;
}

pub mod entity_type {
    pub const WEBSITE: i32 = 1;
    pub const LINK: i32 = 2;
    pub const PIXEL: i32 = 3;
    pub const BOARD: i32 = 4;
}

pub mod data_type {
    pub const STRING: i32 = 1;
    pub const NUMBER: i32 = 2;
    pub const BOOLEAN: i32 = 3;
    pub const DATE: i32 = 4;
    pub const ARRAY: i32 = 5;
}

/// Legacy IANA timezone aliases supported by Umami (`src/lib/constants.ts`).
pub const TIMEZONE_LEGACY: &[(&str, &str)] = &[
    ("America/Buenos_Aires", "America/Argentina/Buenos_Aires"),
    ("America/Catamarca", "America/Argentina/Catamarca"),
    ("America/Cordoba", "America/Argentina/Cordoba"),
    ("America/Jujuy", "America/Argentina/Jujuy"),
    ("America/Mendoza", "America/Argentina/Mendoza"),
    ("America/Rosario", "America/Argentina/Cordoba"),
    ("Asia/Batavia", "Asia/Jakarta"),
    ("Asia/Calcutta", "Asia/Kolkata"),
    ("Asia/Chongqing", "Asia/Shanghai"),
    ("Asia/Harbin", "Asia/Shanghai"),
    ("Asia/Katmandu", "Asia/Kathmandu"),
    ("Asia/Macao", "Asia/Macau"),
    ("Asia/Rangoon", "Asia/Yangon"),
    ("Asia/Saigon", "Asia/Ho_Chi_Minh"),
    ("Europe/Kiev", "Europe/Kyiv"),
    ("Europe/Zaporozhye", "Europe/Kyiv"),
    ("Etc/UTC", "UTC"),
    ("US/Arizona", "America/Phoenix"),
    ("US/Central", "America/Chicago"),
    ("US/Eastern", "America/New_York"),
    ("US/Mountain", "America/Denver"),
    ("US/Pacific", "America/Los_Angeles"),
    ("US/Samoa", "Pacific/Pago_Pago"),
];
