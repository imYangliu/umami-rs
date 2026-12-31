use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

use crate::pool::{DbError, DbPools};

mod postgres_batch;

#[derive(Debug, Clone)]
pub struct NewSessionRow {
    pub id: Uuid,
    pub website_id: Uuid,
    pub browser: Option<String>,
    pub os: Option<String>,
    pub device: Option<String>,
    pub screen: Option<String>,
    pub language: Option<String>,
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
    pub distinct_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewWebsiteEventRow {
    pub id: Uuid,
    pub website_id: Uuid,
    pub session_id: Uuid,
    pub visit_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub url_path: String,
    pub url_query: Option<String>,
    pub utm_source: Option<String>,
    pub utm_medium: Option<String>,
    pub utm_campaign: Option<String>,
    pub utm_content: Option<String>,
    pub utm_term: Option<String>,
    pub referrer_path: Option<String>,
    pub referrer_query: Option<String>,
    pub referrer_domain: Option<String>,
    pub page_title: Option<String>,
    pub gclid: Option<String>,
    pub fbclid: Option<String>,
    pub msclkid: Option<String>,
    pub ttclid: Option<String>,
    pub li_fat_id: Option<String>,
    pub twclid: Option<String>,
    pub event_type: i32,
    pub event_name: Option<String>,
    pub tag: Option<String>,
    pub hostname: Option<String>,
    pub lcp: Option<f64>,
    pub inp: Option<f64>,
    pub cls: Option<f64>,
    pub fcp: Option<f64>,
    pub ttfb: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct NewDataRow {
    pub id: Uuid,
    pub website_id: Uuid,
    pub target_id: Uuid, // website_event_id for event_data, session_id for session_data
    pub data_key: String,
    pub string_value: Option<String>,
    pub number_value: Option<f64>,
    pub date_value: Option<DateTime<Utc>>,
    pub data_type: i32,
    pub distinct_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewRevenueRow {
    pub id: Uuid,
    pub website_id: Uuid,
    pub session_id: Uuid,
    pub event_id: Uuid,
    pub event_name: String,
    pub currency: String,
    pub revenue: rust_decimal::Decimal,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewReplayRow {
    pub id: Uuid,
    pub website_id: Uuid,
    pub session_id: Uuid,
    pub visit_id: Uuid,
    pub chunk_index: i32,
    pub events_compressed: Vec<u8>,
    pub event_count: i32,
    pub has_full_snapshot: bool,
    pub viewport_w: Option<i32>,
    pub viewport_h: Option<i32>,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewHeatmapRow {
    pub id: Uuid,
    pub website_id: Uuid,
    pub session_id: Uuid,
    pub visit_id: Uuid,
    pub url_path: String,
    pub event_type: i32,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub page_x: Option<i32>,
    pub page_y: Option<i32>,
    pub page_w: Option<i32>,
    pub page_h: Option<i32>,
    pub viewport_w: Option<i32>,
    pub viewport_h: Option<i32>,
    pub scroll_pct: Option<i32>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewErrorWrite {
    pub issue_id: Uuid,
    pub website_id: Uuid,
    pub fingerprint: String,
    pub title: String,
    pub event_id: Uuid,
    pub session_id: Uuid,
    pub visit_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub name: String,
    pub message: String,
    pub stack: String,
    pub frames: Value,
    pub tags: Value,
    pub handled: bool,
    pub url_path: String,
    pub release: String,
    pub environment: String,
    pub browser: String,
    pub os: String,
    pub device: String,
}

#[derive(Debug, Clone)]
pub enum EventSource {
    Website(DateTime<Utc>, Option<DateTime<Utc>>),
    Link,
    Pixel,
}

#[derive(Debug, Clone)]
pub struct EventWriteBundle {
    pub source: EventSource,
    pub session: Option<NewSessionRow>,
    pub event: NewWebsiteEventRow,
    pub event_data: Vec<NewDataRow>,
    pub revenue: Option<NewRevenueRow>,
}

impl DbPools {
    pub async fn ensure_session(&self, s: &NewSessionRow) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "INSERT INTO session (session_id, website_id, browser, os, device, screen, language, country, region, city, distinct_id, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                     ON CONFLICT(session_id) DO NOTHING",
                )
                .bind(s.id.to_string())
                .bind(s.website_id.to_string())
                .bind(&s.browser)
                .bind(&s.os)
                .bind(&s.device)
                .bind(&s.screen)
                .bind(&s.language)
                .bind(&s.country)
                .bind(&s.region)
                .bind(&s.city)
                .bind(&s.distinct_id)
                .bind(s.created_at.timestamp_millis())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO session (session_id, website_id, browser, os, device, screen, language, country, region, city, distinct_id, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
                     ON CONFLICT(session_id) DO NOTHING",
                )
                .bind(s.id)
                .bind(s.website_id)
                .bind(&s.browser)
                .bind(&s.os)
                .bind(&s.device)
                .bind(&s.screen)
                .bind(&s.language)
                .bind(&s.country)
                .bind(&s.region)
                .bind(&s.city)
                .bind(&s.distinct_id)
                .bind(s.created_at)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn try_claim_anonymous_session(
        &self,
        website_id: Uuid,
        session_id: Uuid,
        distinct_id: &str,
        created_at: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let wid = website_id.to_string();
                let sid = session_id.to_string();
                let links: Vec<String> = sqlx::query_scalar(
                    "SELECT distinct_id FROM session_link WHERE website_id = ? AND session_id = ?",
                )
                .bind(&wid)
                .bind(&sid)
                .fetch_all(&mut *tx)
                .await?;
                let sess_did: Option<Option<String>> = sqlx::query_scalar(
                    "SELECT distinct_id FROM session WHERE website_id = ? AND session_id = ?",
                )
                .bind(&wid)
                .bind(&sid)
                .fetch_optional(&mut *tx)
                .await?;

                let mut existing = links;
                if let Some(Some(d)) = sess_did {
                    existing.push(d);
                }
                let can_reuse = existing.is_empty() || existing.iter().all(|id| id == distinct_id);
                if can_reuse {
                    sqlx::query(
                        "INSERT INTO session_link (website_id, session_id, distinct_id, created_at) \
                         VALUES (?, ?, ?, ?) ON CONFLICT(website_id, distinct_id, session_id) DO NOTHING",
                    )
                    .bind(&wid)
                    .bind(&sid)
                    .bind(distinct_id)
                    .bind(created_at.timestamp_millis())
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
                Ok(can_reuse)
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query(
                    "SELECT pg_advisory_xact_lock(('x' || substr(replace($1::text, '-', ''), 1, 16))::bit(64)::bigint)",
                )
                .bind(session_id)
                .execute(&mut *tx)
                .await?;

                let links: Vec<String> = sqlx::query_scalar(
                    "SELECT distinct_id FROM session_link WHERE website_id = $1 AND session_id = $2",
                )
                .bind(website_id)
                .bind(session_id)
                .fetch_all(&mut *tx)
                .await?;
                let sess_did: Option<Option<String>> = sqlx::query_scalar(
                    "SELECT distinct_id FROM session WHERE website_id = $1 AND session_id = $2",
                )
                .bind(website_id)
                .bind(session_id)
                .fetch_optional(&mut *tx)
                .await?;

                let mut existing = links;
                if let Some(Some(d)) = sess_did {
                    existing.push(d);
                }
                let can_reuse = existing.is_empty() || existing.iter().all(|id| id == distinct_id);
                if can_reuse {
                    sqlx::query(
                        "INSERT INTO session_link (website_id, session_id, distinct_id, created_at) \
                         VALUES ($1, $2, $3, $4) ON CONFLICT(website_id, distinct_id, session_id) DO NOTHING",
                    )
                    .bind(website_id)
                    .bind(session_id)
                    .bind(distinct_id)
                    .bind(created_at)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
                Ok(can_reuse)
            }
        }
    }

    pub async fn save_session_link_and_update(
        &self,
        website_id: Uuid,
        session_id: Uuid,
        distinct_id: &str,
        created_at: DateTime<Utc>,
    ) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                let wid = website_id.to_string();
                let sid = session_id.to_string();
                sqlx::query(
                    "INSERT INTO session_link (website_id, session_id, distinct_id, created_at) \
                     VALUES (?, ?, ?, ?) ON CONFLICT(website_id, distinct_id, session_id) DO NOTHING",
                )
                .bind(&wid)
                .bind(&sid)
                .bind(distinct_id)
                .bind(created_at.timestamp_millis())
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "UPDATE session SET distinct_id = ? WHERE website_id = ? AND session_id = ?",
                )
                .bind(distinct_id)
                .bind(&wid)
                .bind(&sid)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query(
                    "INSERT INTO session_link (website_id, session_id, distinct_id, created_at) \
                     VALUES ($1, $2, $3, $4) ON CONFLICT(website_id, distinct_id, session_id) DO NOTHING",
                )
                .bind(website_id)
                .bind(session_id)
                .bind(distinct_id)
                .bind(created_at)
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "UPDATE session SET distinct_id = $1 WHERE website_id = $2 AND session_id = $3",
                )
                .bind(distinct_id)
                .bind(website_id)
                .bind(session_id)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
        }
        Ok(())
    }

    pub async fn upsert_session_data(&self, rows: &[NewDataRow]) -> Result<(), DbError> {
        if rows.is_empty() {
            return Ok(());
        }
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                for d in rows {
                    sqlx::query(
                        "INSERT INTO session_data (session_data_id, website_id, session_id, data_key, string_value, number_value, date_value, data_type, distinct_id, created_at) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                         ON CONFLICT(session_id, data_key) DO UPDATE SET \
                           website_id = excluded.website_id, \
                           string_value = excluded.string_value, \
                           number_value = excluded.number_value, \
                           date_value = excluded.date_value, \
                           data_type = excluded.data_type, \
                           distinct_id = excluded.distinct_id, \
                           created_at = excluded.created_at",
                    )
                    .bind(d.id.to_string())
                    .bind(d.website_id.to_string())
                    .bind(d.target_id.to_string())
                    .bind(&d.data_key)
                    .bind(&d.string_value)
                    .bind(d.number_value)
                    .bind(d.date_value.map(|dt| dt.timestamp_millis()))
                    .bind(d.data_type)
                    .bind(&d.distinct_id)
                    .bind(d.created_at.timestamp_millis())
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                for d in rows {
                    sqlx::query(
                        "INSERT INTO session_data (session_data_id, website_id, session_id, data_key, string_value, number_value, date_value, data_type, distinct_id, created_at) \
                         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
                         ON CONFLICT(session_id, data_key) DO UPDATE SET \
                           website_id = EXCLUDED.website_id, \
                           string_value = EXCLUDED.string_value, \
                           number_value = EXCLUDED.number_value, \
                           date_value = EXCLUDED.date_value, \
                           data_type = EXCLUDED.data_type, \
                           distinct_id = EXCLUDED.distinct_id, \
                           created_at = EXCLUDED.created_at",
                    )
                    .bind(d.id)
                    .bind(d.website_id)
                    .bind(d.target_id)
                    .bind(&d.data_key)
                    .bind(&d.string_value)
                    .bind(d.number_value)
                    .bind(d.date_value)
                    .bind(d.data_type)
                    .bind(&d.distinct_id)
                    .bind(d.created_at)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
            }
        }
        Ok(())
    }

    /// Commits a micro-batch of event bundles (sessions + website_events + event_data + revenue)
    /// inside a single atomic transaction for maximum write throughput.
    pub async fn flush_event_bundles(&self, bundles: &[EventWriteBundle]) -> Result<(), DbError> {
        if bundles.is_empty() {
            return Ok(());
        }
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin_with("BEGIN IMMEDIATE").await?;
                for b in bundles {
                    let active: Option<bool> = match b.source {
                        EventSource::Website(created, reset) => sqlx::query_scalar(
                            "SELECT created_at = ?3 AND reset_at IS NOT DISTINCT FROM ?2 FROM website WHERE website_id=?1 AND deleted_at IS NULL")
                            .bind(b.event.website_id.to_string()).bind(reset.map(|dt| dt.timestamp_millis())).bind(created.timestamp_millis()).fetch_optional(&mut *tx).await?,
                        EventSource::Link => sqlx::query_scalar(
                            "SELECT TRUE FROM link WHERE link_id=?1 AND deleted_at IS NULL")
                            .bind(b.event.website_id.to_string()).fetch_optional(&mut *tx).await?,
                        EventSource::Pixel => sqlx::query_scalar(
                            "SELECT TRUE FROM pixel WHERE pixel_id=?1 AND deleted_at IS NULL")
                            .bind(b.event.website_id.to_string()).fetch_optional(&mut *tx).await?,
                    };
                    if active != Some(true) {
                        return Err(DbError::Data("collection source deleted or reset".into()));
                    }
                    if let Some(s) = &b.session {
                        sqlx::query(
                            "INSERT INTO session (session_id, website_id, browser, os, device, screen, language, country, region, city, distinct_id, created_at) \
                             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                             ON CONFLICT(session_id) DO NOTHING",
                        )
                        .bind(s.id.to_string())
                        .bind(s.website_id.to_string())
                        .bind(&s.browser)
                        .bind(&s.os)
                        .bind(&s.device)
                        .bind(&s.screen)
                        .bind(&s.language)
                        .bind(&s.country)
                        .bind(&s.region)
                        .bind(&s.city)
                        .bind(&s.distinct_id)
                        .bind(s.created_at.timestamp_millis())
                        .execute(&mut *tx)
                        .await?;
                    }
                    let e = &b.event;
                    let inserted = sqlx::query(
                        "INSERT INTO website_event (event_id, website_id, session_id, visit_id, created_at, \
                         url_path, url_query, utm_source, utm_medium, utm_campaign, utm_content, utm_term, \
                         referrer_path, referrer_query, referrer_domain, page_title, \
                         gclid, fbclid, msclkid, ttclid, li_fat_id, twclid, \
                         event_type, event_name, tag, hostname, lcp, inp, cls, fcp, ttfb) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(event_id) DO NOTHING",
                    )
                    .bind(e.id.to_string())
                    .bind(e.website_id.to_string())
                    .bind(e.session_id.to_string())
                    .bind(e.visit_id.to_string())
                    .bind(e.created_at.timestamp_millis())
                    .bind(&e.url_path)
                    .bind(&e.url_query)
                    .bind(&e.utm_source)
                    .bind(&e.utm_medium)
                    .bind(&e.utm_campaign)
                    .bind(&e.utm_content)
                    .bind(&e.utm_term)
                    .bind(&e.referrer_path)
                    .bind(&e.referrer_query)
                    .bind(&e.referrer_domain)
                    .bind(&e.page_title)
                    .bind(&e.gclid)
                    .bind(&e.fbclid)
                    .bind(&e.msclkid)
                    .bind(&e.ttclid)
                    .bind(&e.li_fat_id)
                    .bind(&e.twclid)
                    .bind(e.event_type)
                    .bind(&e.event_name)
                    .bind(&e.tag)
                    .bind(&e.hostname)
                    .bind(e.lcp)
                    .bind(e.inp)
                    .bind(e.cls)
                    .bind(e.fcp)
                    .bind(e.ttfb)
                    .execute(&mut *tx)
                    .await?.rows_affected();
                    if inserted == 0 {
                        continue;
                    }

                    for d in &b.event_data {
                        sqlx::query(
                            "INSERT INTO event_data (event_data_id, website_id, website_event_id, data_key, string_value, number_value, date_value, data_type, created_at) \
                             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                        )
                        .bind(d.id.to_string())
                        .bind(d.website_id.to_string())
                        .bind(d.target_id.to_string())
                        .bind(&d.data_key)
                        .bind(&d.string_value)
                        .bind(d.number_value)
                        .bind(d.date_value.map(|dt| dt.timestamp_millis()))
                        .bind(d.data_type)
                        .bind(d.created_at.timestamp_millis())
                        .execute(&mut *tx)
                        .await?;
                    }
                    if let Some(r) = &b.revenue {
                        sqlx::query(
                            "INSERT INTO revenue (revenue_id, website_id, session_id, event_id, event_name, currency, revenue, created_at) \
                             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                        )
                        .bind(r.id.to_string())
                        .bind(r.website_id.to_string())
                        .bind(r.session_id.to_string())
                        .bind(r.event_id.to_string())
                        .bind(&r.event_name)
                        .bind(&r.currency)
                        .bind(r.revenue.to_string())
                        .bind(r.created_at.timestamp_millis())
                        .execute(&mut *tx)
                        .await?;
                    }
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => postgres_batch::flush(pool, bundles).await?,
        }
        Ok(())
    }

    pub async fn save_replay_chunk(&self, r: &NewReplayRow) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                sqlx::query(
                    "INSERT INTO session_replay (replay_id, website_id, session_id, visit_id, chunk_index, events, event_count, has_full_snapshot, viewport_w, viewport_h, started_at, ended_at, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(r.id.to_string())
                .bind(r.website_id.to_string())
                .bind(r.session_id.to_string())
                .bind(r.visit_id.to_string())
                .bind(r.chunk_index)
                .bind(&r.events_compressed)
                .bind(r.event_count)
                .bind(i64::from(r.has_full_snapshot))
                .bind(r.viewport_w)
                .bind(r.viewport_h)
                .bind(r.started_at.timestamp_millis())
                .bind(r.ended_at.timestamp_millis())
                .bind(r.created_at.timestamp_millis())
                .execute(write_pool)
                .await?;
            }
            Self::Postgres { pool } => {
                sqlx::query(
                    "INSERT INTO session_replay (replay_id, website_id, session_id, visit_id, chunk_index, events, event_count, has_full_snapshot, viewport_w, viewport_h, started_at, ended_at, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
                )
                .bind(r.id)
                .bind(r.website_id)
                .bind(r.session_id)
                .bind(r.visit_id)
                .bind(r.chunk_index)
                .bind(&r.events_compressed)
                .bind(r.event_count)
                .bind(r.has_full_snapshot)
                .bind(r.viewport_w)
                .bind(r.viewport_h)
                .bind(r.started_at)
                .bind(r.ended_at)
                .bind(r.created_at)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn save_heatmap_events(&self, rows: &[NewHeatmapRow]) -> Result<(), DbError> {
        if rows.is_empty() {
            return Ok(());
        }
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                for h in rows {
                    sqlx::query(
                        "INSERT INTO heatmap_event (heatmap_event_id, website_id, session_id, visit_id, url_path, event_type, x, y, page_x, page_y, page_w, viewport_w, viewport_h, page_h, scroll_pct, created_at) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    )
                    .bind(h.id.to_string())
                    .bind(h.website_id.to_string())
                    .bind(h.session_id.to_string())
                    .bind(h.visit_id.to_string())
                    .bind(&h.url_path)
                    .bind(h.event_type)
                    .bind(h.x)
                    .bind(h.y)
                    .bind(h.page_x)
                    .bind(h.page_y)
                    .bind(h.page_w)
                    .bind(h.viewport_w)
                    .bind(h.viewport_h)
                    .bind(h.page_h)
                    .bind(h.scroll_pct)
                    .bind(h.created_at.timestamp_millis())
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                for h in rows {
                    sqlx::query(
                        "INSERT INTO heatmap_event (heatmap_event_id, website_id, session_id, visit_id, url_path, event_type, x, y, page_x, page_y, page_w, viewport_w, viewport_h, page_h, scroll_pct, created_at) \
                         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
                    )
                    .bind(h.id)
                    .bind(h.website_id)
                    .bind(h.session_id)
                    .bind(h.visit_id)
                    .bind(&h.url_path)
                    .bind(h.event_type)
                    .bind(h.x)
                    .bind(h.y)
                    .bind(h.page_x)
                    .bind(h.page_y)
                    .bind(h.page_w)
                    .bind(h.viewport_w)
                    .bind(h.viewport_h)
                    .bind(h.page_h)
                    .bind(h.scroll_pct)
                    .bind(h.created_at)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
            }
        }
        Ok(())
    }

    pub async fn consume_error_quota(&self, website_id: Uuid, limit: i64) -> Result<bool, DbError> {
        let now_min_ms = (Utc::now().timestamp() / 60) * 60 * 1000;
        let now_min = DateTime::<Utc>::from_timestamp_millis(now_min_ms).unwrap_or_else(Utc::now);
        match self {
            Self::Sqlite { write_pool, .. } => {
                let count: i64 = sqlx::query_scalar(
                    "INSERT INTO error_rate_limit (website_id, bucket, count) VALUES (?, ?, 1) \
                     ON CONFLICT(website_id) DO UPDATE SET \
                       bucket = excluded.bucket, \
                       count = CASE WHEN error_rate_limit.bucket = excluded.bucket \
                         THEN MIN(error_rate_limit.count + 1, ? + 1) ELSE 1 END \
                     RETURNING count",
                )
                .bind(website_id.to_string())
                .bind(now_min_ms)
                .bind(limit)
                .fetch_one(write_pool)
                .await?;
                Ok(count <= limit)
            }
            Self::Postgres { pool } => {
                let row = sqlx::query(
                    "INSERT INTO error_rate_limit (website_id, bucket, count) VALUES ($1, $2, 1) \
                     ON CONFLICT(website_id) DO UPDATE SET \
                       bucket = EXCLUDED.bucket, \
                       count = CASE WHEN error_rate_limit.bucket = EXCLUDED.bucket \
                         THEN LEAST(error_rate_limit.count + 1, $3 + 1) ELSE 1 END \
                     RETURNING count",
                )
                .bind(website_id)
                .bind(now_min)
                .bind(limit as i32)
                .fetch_one(pool)
                .await?;
                let count: i32 = row.get("count");
                Ok(i64::from(count) <= limit)
            }
        }
    }

    pub async fn save_error_event(&self, w: &NewErrorWrite) -> Result<(), DbError> {
        match self {
            Self::Sqlite { write_pool, .. } => {
                let mut tx = write_pool.begin().await?;
                sqlx::query(
                    "INSERT INTO error_issue (issue_id, website_id, fingerprint, grouping_version, title, status, created_at) \
                     VALUES (?, ?, ?, 1, ?, 'unresolved', ?) \
                     ON CONFLICT(website_id, grouping_version, fingerprint) DO NOTHING",
                )
                .bind(w.issue_id.to_string())
                .bind(w.website_id.to_string())
                .bind(&w.fingerprint)
                .bind(&w.title)
                .bind(w.created_at.timestamp_millis())
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "INSERT INTO error_event (website_id, event_id, issue_id, session_id, visit_id, created_at, received_at, \
                     name, message, stack, frames, tags, handled, url_path, release, environment, browser, os, device) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                     ON CONFLICT(website_id, event_id) DO NOTHING",
                )
                .bind(w.website_id.to_string())
                .bind(w.event_id.to_string())
                .bind(w.issue_id.to_string())
                .bind(w.session_id.to_string())
                .bind(w.visit_id.to_string())
                .bind(w.created_at.timestamp_millis())
                .bind(w.received_at.timestamp_millis())
                .bind(&w.name)
                .bind(&w.message)
                .bind(&w.stack)
                .bind(w.frames.to_string())
                .bind(w.tags.to_string())
                .bind(i64::from(w.handled))
                .bind(&w.url_path)
                .bind(&w.release)
                .bind(&w.environment)
                .bind(&w.browser)
                .bind(&w.os)
                .bind(&w.device)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
            Self::Postgres { pool } => {
                let mut tx = pool.begin().await?;
                sqlx::query(
                    "INSERT INTO error_issue (issue_id, website_id, fingerprint, grouping_version, title, status, created_at) \
                     VALUES ($1, $2, $3, 1, $4, 'unresolved', $5) \
                     ON CONFLICT(website_id, grouping_version, fingerprint) DO NOTHING",
                )
                .bind(w.issue_id)
                .bind(w.website_id)
                .bind(&w.fingerprint)
                .bind(&w.title)
                .bind(w.created_at)
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "INSERT INTO error_event (website_id, event_id, issue_id, session_id, visit_id, created_at, received_at, \
                     name, message, stack, frames, tags, handled, url_path, release, environment, browser, os, device) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19) \
                     ON CONFLICT(website_id, event_id) DO NOTHING",
                )
                .bind(w.website_id)
                .bind(w.event_id)
                .bind(w.issue_id)
                .bind(w.session_id)
                .bind(w.visit_id)
                .bind(w.created_at)
                .bind(w.received_at)
                .bind(&w.name)
                .bind(&w.message)
                .bind(&w.stack)
                .bind(&w.frames)
                .bind(&w.tags)
                .bind(w.handled)
                .bind(&w.url_path)
                .bind(&w.release)
                .bind(&w.environment)
                .bind(&w.browser)
                .bind(&w.os)
                .bind(&w.device)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
        }
        Ok(())
    }
}
