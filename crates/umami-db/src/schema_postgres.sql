-- Umami v3.5.1 Complete Dual-Engine Schema (PostgreSQL Dialect)

CREATE TABLE IF NOT EXISTS users (
    user_id UUID PRIMARY KEY NOT NULL,
    username VARCHAR(255) NOT NULL UNIQUE,
    password VARCHAR(60) NOT NULL,
    role VARCHAR(50) NOT NULL,
    logo_url VARCHAR(2183),
    display_name VARCHAR(255),
    two_factor_required BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6),
    deleted_at TIMESTAMPTZ(6)
);

CREATE TABLE IF NOT EXISTS api_key (
    api_key_id UUID PRIMARY KEY NOT NULL,
    user_id UUID NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    key_hash VARCHAR(128) NOT NULL UNIQUE,
    key_prefix VARCHAR(20) NOT NULL,
    last_used_at TIMESTAMPTZ(6),
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_api_key_user_id ON api_key(user_id);

CREATE TABLE IF NOT EXISTS team (
    team_id UUID PRIMARY KEY NOT NULL,
    name VARCHAR(50) NOT NULL,
    access_code VARCHAR(50) UNIQUE,
    logo_url VARCHAR(2183),
    two_factor_required BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6),
    deleted_at TIMESTAMPTZ(6)
);
CREATE INDEX IF NOT EXISTS idx_team_access_code ON team(access_code);

CREATE TABLE IF NOT EXISTS team_user (
    team_user_id UUID PRIMARY KEY NOT NULL,
    team_id UUID NOT NULL REFERENCES team(team_id) ON DELETE CASCADE,
    user_id UUID NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    role VARCHAR(50) NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6),
    UNIQUE(team_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_team_user_team_id ON team_user(team_id);
CREATE INDEX IF NOT EXISTS idx_team_user_user_id ON team_user(user_id);

CREATE TABLE IF NOT EXISTS two_factor_auth (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id UUID NOT NULL UNIQUE REFERENCES users(user_id) ON DELETE CASCADE,
    secret TEXT NOT NULL,
    is_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS two_factor_backup_code (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id UUID NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    used BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_2fa_backup_user_id ON two_factor_backup_code(user_id);

CREATE TABLE IF NOT EXISTS two_factor_otp_used (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id UUID NOT NULL REFERENCES users(user_id) ON DELETE CASCADE,
    otp TEXT NOT NULL,
    expires_at TIMESTAMPTZ(6) NOT NULL,
    UNIQUE(user_id, otp)
);

CREATE TABLE IF NOT EXISTS two_factor_rate_limit (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    user_id UUID NOT NULL UNIQUE REFERENCES users(user_id) ON DELETE CASCADE,
    attempts INTEGER NOT NULL DEFAULT 0,
    locked_until TIMESTAMPTZ(6),
    updated_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS app_setting (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS website (
    website_id UUID PRIMARY KEY NOT NULL,
    name VARCHAR(100) NOT NULL,
    domain VARCHAR(500),
    reset_at TIMESTAMPTZ(6),
    user_id UUID,
    team_id UUID,
    created_by UUID,
    recorder_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    replay_config JSONB,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6),
    deleted_at TIMESTAMPTZ(6)
);
CREATE INDEX IF NOT EXISTS idx_website_user_id ON website(user_id);
CREATE INDEX IF NOT EXISTS idx_website_team_id ON website(team_id);
CREATE INDEX IF NOT EXISTS idx_website_created_at ON website(created_at);

CREATE TABLE IF NOT EXISTS link (
    link_id UUID PRIMARY KEY NOT NULL,
    name VARCHAR(100) NOT NULL,
    url VARCHAR(500) NOT NULL,
    slug VARCHAR(100) NOT NULL UNIQUE,
    user_id UUID,
    team_id UUID,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6),
    deleted_at TIMESTAMPTZ(6)
);
CREATE INDEX IF NOT EXISTS idx_link_user_id ON link(user_id);
CREATE INDEX IF NOT EXISTS idx_link_team_id ON link(team_id);

CREATE TABLE IF NOT EXISTS pixel (
    pixel_id UUID PRIMARY KEY NOT NULL,
    name VARCHAR(100) NOT NULL,
    slug VARCHAR(100) NOT NULL UNIQUE,
    user_id UUID,
    team_id UUID,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6),
    deleted_at TIMESTAMPTZ(6)
);
CREATE INDEX IF NOT EXISTS idx_pixel_user_id ON pixel(user_id);
CREATE INDEX IF NOT EXISTS idx_pixel_team_id ON pixel(team_id);

CREATE TABLE IF NOT EXISTS board (
    board_id UUID PRIMARY KEY NOT NULL,
    type VARCHAR(50) NOT NULL,
    name VARCHAR(200) NOT NULL,
    description VARCHAR(500) NOT NULL DEFAULT '',
    parameters JSONB NOT NULL,
    user_id UUID,
    team_id UUID,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6)
);
CREATE INDEX IF NOT EXISTS idx_board_user_id ON board(user_id);
CREATE INDEX IF NOT EXISTS idx_board_team_id ON board(team_id);

CREATE TABLE IF NOT EXISTS share (
    share_id UUID PRIMARY KEY NOT NULL,
    entity_id UUID NOT NULL,
    name VARCHAR(200) NOT NULL,
    share_type INTEGER NOT NULL,
    slug VARCHAR(100) NOT NULL UNIQUE,
    parameters JSONB NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6)
);
CREATE INDEX IF NOT EXISTS idx_share_entity_id ON share(entity_id);

CREATE TABLE IF NOT EXISTS report (
    report_id UUID PRIMARY KEY NOT NULL,
    user_id UUID NOT NULL,
    website_id UUID NOT NULL,
    type VARCHAR(50) NOT NULL,
    name VARCHAR(200) NOT NULL,
    description VARCHAR(500) NOT NULL DEFAULT '',
    parameters JSONB NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6)
);
CREATE INDEX IF NOT EXISTS idx_report_website_type ON report(website_id, type);
CREATE INDEX IF NOT EXISTS idx_report_user_id ON report(user_id);

CREATE TABLE IF NOT EXISTS annotation (
    annotation_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    user_id UUID,
    date TIMESTAMPTZ(6) NOT NULL,
    all_day BOOLEAN NOT NULL DEFAULT TRUE,
    note VARCHAR(500) NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6)
);
CREATE INDEX IF NOT EXISTS idx_annotation_website_date ON annotation(website_id, date);

CREATE TABLE IF NOT EXISTS segment (
    segment_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    type VARCHAR(50) NOT NULL,
    name VARCHAR(200) NOT NULL,
    parameters JSONB NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6)
);
CREATE INDEX IF NOT EXISTS idx_segment_website_type ON segment(website_id, type);

CREATE TABLE IF NOT EXISTS session (
    session_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    browser VARCHAR(20),
    os VARCHAR(20),
    device VARCHAR(20),
    screen VARCHAR(11),
    language VARCHAR(35),
    country CHAR(2),
    region VARCHAR(20),
    city VARCHAR(50),
    distinct_id VARCHAR(50),
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_session_website_created ON session(website_id, created_at);
CREATE INDEX IF NOT EXISTS idx_session_website_distinct ON session(website_id, distinct_id);
CREATE INDEX IF NOT EXISTS idx_session_website_created_browser ON session(website_id, created_at, browser);
CREATE INDEX IF NOT EXISTS idx_session_website_created_os ON session(website_id, created_at, os);
CREATE INDEX IF NOT EXISTS idx_session_website_created_device ON session(website_id, created_at, device);
CREATE INDEX IF NOT EXISTS idx_session_website_created_country ON session(website_id, created_at, country);

CREATE TABLE IF NOT EXISTS session_link (
    website_id UUID NOT NULL,
    distinct_id VARCHAR(50) NOT NULL,
    session_id UUID NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (website_id, distinct_id, session_id)
);
CREATE INDEX IF NOT EXISTS idx_session_link_website_session ON session_link(website_id, session_id);

CREATE TABLE IF NOT EXISTS website_event (
    event_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    session_id UUID NOT NULL,
    visit_id UUID NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    url_path VARCHAR(500) NOT NULL,
    url_query VARCHAR(500),
    utm_source VARCHAR(255),
    utm_medium VARCHAR(255),
    utm_campaign VARCHAR(255),
    utm_content VARCHAR(255),
    utm_term VARCHAR(255),
    referrer_path VARCHAR(500),
    referrer_query VARCHAR(500),
    referrer_domain VARCHAR(500),
    page_title VARCHAR(500),
    gclid VARCHAR(255),
    fbclid VARCHAR(255),
    msclkid VARCHAR(255),
    ttclid VARCHAR(255),
    li_fat_id VARCHAR(255),
    twclid VARCHAR(255),
    event_type INTEGER NOT NULL DEFAULT 1,
    event_name VARCHAR(50),
    tag VARCHAR(50),
    hostname VARCHAR(100),
    lcp NUMERIC(10, 1),
    inp NUMERIC(10, 1),
    cls NUMERIC(10, 4),
    fcp NUMERIC(10, 1),
    ttfb NUMERIC(10, 1)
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
    event_data_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    website_event_id UUID NOT NULL,
    data_key VARCHAR(500) NOT NULL,
    string_value VARCHAR(500),
    number_value NUMERIC(19, 4),
    date_value TIMESTAMPTZ(6),
    data_type INTEGER NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_ed_website_key_created ON event_data(website_id, data_key, created_at);
CREATE INDEX IF NOT EXISTS idx_ed_event_id ON event_data(website_event_id);

CREATE TABLE IF NOT EXISTS session_data (
    session_data_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    session_id UUID NOT NULL,
    data_key VARCHAR(500) NOT NULL,
    string_value VARCHAR(500),
    number_value NUMERIC(19, 4),
    date_value TIMESTAMPTZ(6),
    data_type INTEGER NOT NULL,
    distinct_id VARCHAR(50),
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE(session_id, data_key)
);
CREATE INDEX IF NOT EXISTS idx_sd_website_key_created ON session_data(website_id, data_key, created_at);
CREATE INDEX IF NOT EXISTS idx_sd_session_id ON session_data(session_id);

CREATE TABLE IF NOT EXISTS revenue (
    revenue_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    session_id UUID NOT NULL,
    event_id UUID NOT NULL,
    event_name VARCHAR(50) NOT NULL,
    currency VARCHAR(10) NOT NULL,
    revenue NUMERIC(19, 4),
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_revenue_website_created ON revenue(website_id, created_at);
CREATE INDEX IF NOT EXISTS idx_revenue_session_id ON revenue(session_id);

CREATE TABLE IF NOT EXISTS session_replay (
    replay_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    session_id UUID NOT NULL,
    visit_id UUID NOT NULL,
    chunk_index INTEGER NOT NULL,
    events BYTEA NOT NULL,
    event_count INTEGER NOT NULL,
    has_full_snapshot BOOLEAN NOT NULL DEFAULT FALSE,
    viewport_w INTEGER,
    viewport_h INTEGER,
    started_at TIMESTAMPTZ(6) NOT NULL,
    ended_at TIMESTAMPTZ(6) NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_sr_website_created ON session_replay(website_id, created_at);
CREATE INDEX IF NOT EXISTS idx_sr_website_visit ON session_replay(website_id, visit_id);
CREATE INDEX IF NOT EXISTS idx_sr_session_chunk ON session_replay(session_id, chunk_index);

CREATE TABLE IF NOT EXISTS session_replay_saved (
    saved_replay_id UUID PRIMARY KEY NOT NULL,
    name VARCHAR(100) NOT NULL,
    website_id UUID NOT NULL,
    visit_id UUID NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMPTZ(6),
    UNIQUE(website_id, visit_id)
);
CREATE INDEX IF NOT EXISTS idx_srs_website_created ON session_replay_saved(website_id, created_at);

CREATE TABLE IF NOT EXISTS heatmap_event (
    heatmap_event_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    session_id UUID NOT NULL,
    visit_id UUID NOT NULL,
    url_path VARCHAR(500) NOT NULL,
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
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_hm_website_url_type_created ON heatmap_event(website_id, url_path, event_type, created_at);

CREATE TABLE IF NOT EXISTS error_issue (
    issue_id UUID PRIMARY KEY NOT NULL,
    website_id UUID NOT NULL,
    fingerprint VARCHAR(64) NOT NULL,
    grouping_version INTEGER NOT NULL DEFAULT 1,
    title VARCHAR(2200) NOT NULL,
    status VARCHAR(20) NOT NULL DEFAULT 'unresolved',
    resolved_at TIMESTAMPTZ(6),
    created_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE(website_id, grouping_version, fingerprint)
);
CREATE INDEX IF NOT EXISTS idx_ei_website_status ON error_issue(website_id, status);

CREATE TABLE IF NOT EXISTS error_event (
    website_id UUID NOT NULL,
    event_id UUID NOT NULL,
    issue_id UUID NOT NULL,
    session_id UUID NOT NULL,
    visit_id UUID NOT NULL,
    created_at TIMESTAMPTZ(6) NOT NULL,
    received_at TIMESTAMPTZ(6) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    name VARCHAR(200) NOT NULL,
    message VARCHAR(2000) NOT NULL,
    stack TEXT NOT NULL,
    frames JSONB NOT NULL,
    tags JSONB NOT NULL,
    handled BOOLEAN NOT NULL,
    url_path VARCHAR(500) NOT NULL,
    release VARCHAR(100) NOT NULL,
    environment VARCHAR(50) NOT NULL,
    browser VARCHAR(50) NOT NULL,
    os VARCHAR(50) NOT NULL,
    device VARCHAR(50) NOT NULL,
    PRIMARY KEY (website_id, event_id)
);
CREATE INDEX IF NOT EXISTS idx_ee_website_created ON error_event(website_id, created_at);
CREATE INDEX IF NOT EXISTS idx_ee_website_issue_created ON error_event(website_id, issue_id, created_at);

CREATE TABLE IF NOT EXISTS error_rate_limit (
    website_id UUID PRIMARY KEY NOT NULL,
    bucket TIMESTAMPTZ(6) NOT NULL,
    count INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS schema_meta (
    migration_id TEXT PRIMARY KEY NOT NULL,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
);
