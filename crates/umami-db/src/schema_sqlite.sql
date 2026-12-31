-- Umami v3.5.1 Complete Dual-Engine Schema (SQLite WAL Dialect)
-- Timestamps are stored as UTC epoch milliseconds (INTEGER).
-- Decimals (revenue, Web Vitals) are stored as NUMERIC/REAL or scaled values, UUIDs as 36-char TEXT.

CREATE TABLE IF NOT EXISTS users (
    user_id TEXT PRIMARY KEY NOT NULL,
    username TEXT NOT NULL UNIQUE,
    password TEXT NOT NULL,
    role TEXT NOT NULL,
    logo_url TEXT,
    display_name TEXT,
    two_factor_required INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER,
    deleted_at INTEGER
);

CREATE TABLE IF NOT EXISTS api_key (
    api_key_id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    key_prefix TEXT NOT NULL,
    last_used_at INTEGER,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_api_key_user_id ON api_key(user_id);

CREATE TABLE IF NOT EXISTS team (
    team_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    access_code TEXT UNIQUE,
    logo_url TEXT,
    two_factor_required INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER,
    deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_team_access_code ON team(access_code);

CREATE TABLE IF NOT EXISTS team_user (
    team_user_id TEXT PRIMARY KEY NOT NULL,
    team_id TEXT NOT NULL REFERENCES team(team_id) ON DELETE CASCADE,
    user_id TEXT NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER,
    UNIQUE(team_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_team_user_team_id ON team_user(team_id);
CREATE INDEX IF NOT EXISTS idx_team_user_user_id ON team_user(user_id);

CREATE TABLE IF NOT EXISTS two_factor_auth (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL UNIQUE REFERENCES users(user_id) ON DELETE CASCADE,
    secret TEXT NOT NULL,
    is_enabled INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS two_factor_backup_code (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    used INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_2fa_backup_user_id ON two_factor_backup_code(user_id);

CREATE TABLE IF NOT EXISTS two_factor_otp_used (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    otp TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    UNIQUE(user_id, otp)
);

CREATE TABLE IF NOT EXISTS two_factor_rate_limit (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL UNIQUE REFERENCES users(user_id) ON DELETE CASCADE,
    attempts INTEGER NOT NULL DEFAULT 0,
    locked_until INTEGER,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS app_setting (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS website (
    website_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    domain TEXT,
    reset_at INTEGER,
    user_id TEXT,
    team_id TEXT,
    created_by TEXT,
    recorder_enabled INTEGER NOT NULL DEFAULT 0,
    replay_config TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER,
    deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_website_user_id ON website(user_id);
CREATE INDEX IF NOT EXISTS idx_website_team_id ON website(team_id);
CREATE INDEX IF NOT EXISTS idx_website_created_at ON website(created_at);

CREATE TABLE IF NOT EXISTS link (
    link_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    user_id TEXT,
    team_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER,
    deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_link_user_id ON link(user_id);
CREATE INDEX IF NOT EXISTS idx_link_team_id ON link(team_id);

CREATE TABLE IF NOT EXISTS pixel (
    pixel_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    user_id TEXT,
    team_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER,
    deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_pixel_user_id ON pixel(user_id);
CREATE INDEX IF NOT EXISTS idx_pixel_team_id ON pixel(team_id);

CREATE TABLE IF NOT EXISTS board (
    board_id TEXT PRIMARY KEY NOT NULL,
    type TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    parameters TEXT NOT NULL,
    user_id TEXT,
    team_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_board_user_id ON board(user_id);
CREATE INDEX IF NOT EXISTS idx_board_team_id ON board(team_id);

CREATE TABLE IF NOT EXISTS share (
    share_id TEXT PRIMARY KEY NOT NULL,
    entity_id TEXT NOT NULL,
    name TEXT NOT NULL,
    share_type INTEGER NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    parameters TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_share_entity_id ON share(entity_id);

CREATE TABLE IF NOT EXISTS report (
    report_id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL,
    website_id TEXT NOT NULL,
    type TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    parameters TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_report_website_type ON report(website_id, type);
CREATE INDEX IF NOT EXISTS idx_report_user_id ON report(user_id);

CREATE TABLE IF NOT EXISTS annotation (
    annotation_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    user_id TEXT,
    date INTEGER NOT NULL,
    all_day INTEGER NOT NULL DEFAULT 1,
    note TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_annotation_website_date ON annotation(website_id, date);

CREATE TABLE IF NOT EXISTS segment (
    segment_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    type TEXT NOT NULL,
    name TEXT NOT NULL,
    parameters TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_segment_website_type ON segment(website_id, type);

CREATE TABLE IF NOT EXISTS session (
    session_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    browser TEXT,
    os TEXT,
    device TEXT,
    screen TEXT,
    language TEXT,
    country TEXT,
    region TEXT,
    city TEXT,
    distinct_id TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_session_website_created ON session(website_id, created_at);
CREATE INDEX IF NOT EXISTS idx_session_website_distinct ON session(website_id, distinct_id);
CREATE INDEX IF NOT EXISTS idx_session_website_created_browser ON session(website_id, created_at, browser);
CREATE INDEX IF NOT EXISTS idx_session_website_created_os ON session(website_id, created_at, os);
CREATE INDEX IF NOT EXISTS idx_session_website_created_device ON session(website_id, created_at, device);
CREATE INDEX IF NOT EXISTS idx_session_website_created_country ON session(website_id, created_at, country);

CREATE TABLE IF NOT EXISTS session_link (
    website_id TEXT NOT NULL,
    distinct_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (website_id, distinct_id, session_id)
);
CREATE INDEX IF NOT EXISTS idx_session_link_website_session ON session_link(website_id, session_id);

CREATE TABLE IF NOT EXISTS website_event (
    event_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    visit_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    url_path TEXT NOT NULL,
    url_query TEXT,
    utm_source TEXT,
    utm_medium TEXT,
    utm_campaign TEXT,
    utm_content TEXT,
    utm_term TEXT,
    referrer_path TEXT,
    referrer_query TEXT,
    referrer_domain TEXT,
    page_title TEXT,
    gclid TEXT,
    fbclid TEXT,
    msclkid TEXT,
    ttclid TEXT,
    li_fat_id TEXT,
    twclid TEXT,
    event_type INTEGER NOT NULL DEFAULT 1,
    event_name TEXT,
    tag TEXT,
    hostname TEXT,
    lcp REAL,
    inp REAL,
    cls REAL,
    fcp REAL,
    ttfb REAL
);
CREATE INDEX IF NOT EXISTS idx_we_website_created_type ON website_event(website_id, created_at, event_type);
CREATE INDEX IF NOT EXISTS idx_we_website_created_path ON website_event(website_id, created_at, url_path);
CREATE INDEX IF NOT EXISTS idx_we_website_created_ref ON website_event(website_id, created_at, referrer_domain);
CREATE INDEX IF NOT EXISTS idx_we_website_created_host ON website_event(website_id, created_at, hostname);
CREATE INDEX IF NOT EXISTS idx_we_website_session_created ON website_event(website_id, session_id, created_at);
CREATE INDEX IF NOT EXISTS idx_we_website_visit_created ON website_event(website_id, visit_id, created_at);
CREATE INDEX IF NOT EXISTS idx_we_website_event_name ON website_event(website_id, event_name, created_at);
CREATE INDEX IF NOT EXISTS idx_we_session_id ON website_event(session_id);

CREATE TABLE IF NOT EXISTS event_data (
    event_data_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    website_event_id TEXT NOT NULL,
    data_key TEXT NOT NULL,
    string_value TEXT,
    number_value REAL,
    date_value INTEGER,
    data_type INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ed_website_key_created ON event_data(website_id, data_key, created_at);
CREATE INDEX IF NOT EXISTS idx_ed_event_id ON event_data(website_event_id);

CREATE TABLE IF NOT EXISTS session_data (
    session_data_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    data_key TEXT NOT NULL,
    string_value TEXT,
    number_value REAL,
    date_value INTEGER,
    data_type INTEGER NOT NULL,
    distinct_id TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE(session_id, data_key)
);
CREATE INDEX IF NOT EXISTS idx_sd_website_key_created ON session_data(website_id, data_key, created_at);
CREATE INDEX IF NOT EXISTS idx_sd_session_id ON session_data(session_id);

CREATE TABLE IF NOT EXISTS revenue (
    revenue_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    event_name TEXT NOT NULL,
    currency TEXT NOT NULL,
    revenue REAL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_revenue_website_created ON revenue(website_id, created_at);
CREATE INDEX IF NOT EXISTS idx_revenue_session_id ON revenue(session_id);

CREATE TABLE IF NOT EXISTS session_replay (
    replay_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    visit_id TEXT NOT NULL,
    chunk_index INTEGER NOT NULL,
    events BLOB NOT NULL,
    event_count INTEGER NOT NULL,
    has_full_snapshot INTEGER NOT NULL DEFAULT 0,
    viewport_w INTEGER,
    viewport_h INTEGER,
    started_at INTEGER NOT NULL,
    ended_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sr_website_created ON session_replay(website_id, created_at);
CREATE INDEX IF NOT EXISTS idx_sr_website_visit ON session_replay(website_id, visit_id);
CREATE INDEX IF NOT EXISTS idx_sr_session_chunk ON session_replay(session_id, chunk_index);

CREATE TABLE IF NOT EXISTS session_replay_saved (
    saved_replay_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    website_id TEXT NOT NULL,
    visit_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER,
    UNIQUE(website_id, visit_id)
);
CREATE INDEX IF NOT EXISTS idx_srs_website_created ON session_replay_saved(website_id, created_at);

CREATE TABLE IF NOT EXISTS heatmap_event (
    heatmap_event_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    visit_id TEXT NOT NULL,
    url_path TEXT NOT NULL,
    event_type INTEGER NOT NULL,
    x INTEGER,
    y INTEGER,
    page_x INTEGER,
    page_y INTEGER,
    page_w INTEGER,
    viewport_w INTEGER,
    viewport_h INTEGER,
    page_h INTEGER,
    scroll_pct INTEGER,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_hm_website_url_type_created ON heatmap_event(website_id, url_path, event_type, created_at);

CREATE TABLE IF NOT EXISTS error_issue (
    issue_id TEXT PRIMARY KEY NOT NULL,
    website_id TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    grouping_version INTEGER NOT NULL DEFAULT 1,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'unresolved',
    resolved_at INTEGER,
    created_at INTEGER NOT NULL,
    UNIQUE(website_id, grouping_version, fingerprint)
);
CREATE INDEX IF NOT EXISTS idx_ei_website_status ON error_issue(website_id, status);

CREATE TABLE IF NOT EXISTS error_event (
    website_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    issue_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    visit_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    received_at INTEGER NOT NULL,
    name TEXT NOT NULL,
    message TEXT NOT NULL,
    stack TEXT NOT NULL,
    frames TEXT NOT NULL,
    tags TEXT NOT NULL,
    handled INTEGER NOT NULL,
    url_path TEXT NOT NULL,
    release TEXT NOT NULL,
    environment TEXT NOT NULL,
    browser TEXT NOT NULL,
    os TEXT NOT NULL,
    device TEXT NOT NULL,
    PRIMARY KEY (website_id, event_id)
);
CREATE INDEX IF NOT EXISTS idx_ee_website_created ON error_event(website_id, created_at);
CREATE INDEX IF NOT EXISTS idx_ee_website_issue_created ON error_event(website_id, issue_id, created_at);

CREATE TABLE IF NOT EXISTS error_rate_limit (
    website_id TEXT PRIMARY KEY NOT NULL,
    bucket INTEGER NOT NULL,
    count INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS schema_meta (
    migration_id TEXT PRIMARY KEY NOT NULL,
    applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
