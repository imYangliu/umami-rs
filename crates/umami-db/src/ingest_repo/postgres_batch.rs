//! One transaction per flush. Keep source locks until all child inserts commit.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{
    DbError, EventSource, EventWriteBundle, NewDataRow, NewRevenueRow, NewSessionRow,
    NewWebsiteEventRow,
};

#[derive(Default)]
struct Batch<'a> {
    websites: BTreeMap<Uuid, (i64, Option<i64>)>,
    links: BTreeSet<Uuid>,
    pixels: BTreeSet<Uuid>,
    sessions: BTreeMap<Uuid, &'a NewSessionRow>,
    events: BTreeMap<Uuid, &'a EventWriteBundle>,
}

fn inactive_source() -> DbError {
    DbError::Data("collection source deleted or reset".into())
}

// The database stores TIMESTAMPTZ(6), while chrono can also represent nanoseconds.
fn lifecycle(created: DateTime<Utc>, reset: Option<DateTime<Utc>>) -> (i64, Option<i64>) {
    (
        created.timestamp_micros(),
        reset.map(|t| t.timestamp_micros()),
    )
}

impl<'a> Batch<'a> {
    fn prepare(bundles: &'a [EventWriteBundle]) -> Result<Self, DbError> {
        let mut batch = Self::default();
        for bundle in bundles {
            // Validate every source, including duplicates and both sides of a reset.
            let e = &bundle.event;
            let id = e.website_id;
            match bundle.source {
                EventSource::Website(created, reset) => {
                    let version = lifecycle(created, reset);
                    if *batch.websites.entry(id).or_insert(version) != version {
                        return Err(inactive_source());
                    }
                }
                EventSource::Link => {
                    batch.links.insert(id);
                }
                EventSource::Pixel => {
                    batch.pixels.insert(id);
                }
            }

            // First occurrence wins as in the sequential ON CONFLICT DO NOTHING path.
            if let Some(session) = &bundle.session {
                batch.sessions.entry(session.id).or_insert(session);
            }
            batch.events.entry(e.id).or_insert(bundle);
        }
        Ok(batch)
    }

    async fn lock_sources(&self, conn: &mut PgConnection) -> Result<(), DbError> {
        // Always acquire locks in table order, then UUID order within each table.
        if !self.websites.is_empty() {
            let rows = sqlx::query_as::<_, (Uuid, DateTime<Utc>, Option<DateTime<Utc>>)>(
                "SELECT website_id, created_at, reset_at FROM website
                 WHERE website_id = ANY($1::uuid[]) AND deleted_at IS NULL
                 ORDER BY website_id FOR SHARE",
            )
            .bind(self.websites.keys().copied().collect::<Vec<_>>())
            .fetch_all(&mut *conn)
            .await?;
            if rows.len() != self.websites.len()
                || rows.into_iter().any(|(id, created, reset)| {
                    self.websites.get(&id) != Some(&lifecycle(created, reset))
                })
            {
                return Err(inactive_source());
            }
        }
        for (ids, sql) in [
            (
                &self.links,
                "SELECT link_id FROM link WHERE link_id = ANY($1::uuid[]) AND deleted_at IS NULL ORDER BY link_id FOR SHARE",
            ),
            (
                &self.pixels,
                "SELECT pixel_id FROM pixel WHERE pixel_id = ANY($1::uuid[]) AND deleted_at IS NULL ORDER BY pixel_id FOR SHARE",
            ),
        ] {
            if ids.is_empty() {
                continue;
            }
            let active = sqlx::query_scalar::<_, Uuid>(sql)
                .bind(ids.iter().copied().collect::<Vec<_>>())
                .fetch_all(&mut *conn)
                .await?;
            if active.len() != ids.len() {
                return Err(inactive_source());
            }
        }
        Ok(())
    }

    fn children(
        &self,
        inserted: &HashSet<Uuid>,
    ) -> Result<(Vec<&'a NewDataRow>, Vec<&'a NewRevenueRow>), DbError> {
        let mut data = Vec::new();
        let mut revenue = Vec::new();
        for (&id, bundle) in &self.events {
            if !inserted.contains(&id) {
                continue;
            }
            for row in &bundle.event_data {
                if row.target_id != id
                    || row.website_id != bundle.event.website_id
                    || row.number_value.is_some_and(|v| !v.is_finite())
                {
                    return Err(DbError::Data("invalid event property".into()));
                }
                data.push(row);
            }
            if let Some(row) = &bundle.revenue {
                if row.event_id != id || row.website_id != bundle.event.website_id {
                    return Err(DbError::Data("invalid revenue parent".into()));
                }
                revenue.push(row);
            }
        }
        Ok((data, revenue))
    }
}

pub(super) async fn flush(pool: &PgPool, bundles: &[EventWriteBundle]) -> Result<(), DbError> {
    let batch = Batch::prepare(bundles)?;
    let mut tx = pool.begin().await?;
    batch.lock_sources(&mut tx).await?;
    if !batch.sessions.is_empty() {
        let sessions = batch.sessions.values().copied().collect::<Vec<_>>();
        insert_sessions(&mut tx, &sessions).await?;
    }
    let events = batch.events.values().map(|b| &b.event).collect::<Vec<_>>();
    let inserted = insert_events(&mut tx, &events).await?;
    let (data, revenue) = batch.children(&inserted)?;
    // Bound the SQLx argument buffer even for batches full of long flattened keys.
    const PROPERTIES_PER_INSERT: usize = 8192;
    for chunk in data.chunks(PROPERTIES_PER_INSERT) {
        insert_properties(&mut tx, chunk).await?;
    }
    if !revenue.is_empty() {
        insert_revenue(&mut tx, &revenue).await?;
    }
    tx.commit().await?;
    Ok(())
}

// Project the same ordered slice for every array, retaining NULLs and borrowing strings.
// SQLx encodes each vector at bind time, so only one temporary column is live at once.
macro_rules! column {
    ($rows:ident, $field:ident) => {
        $rows.iter().map(|row| &row.$field).collect::<Vec<_>>()
    };
}

async fn insert_sessions(conn: &mut PgConnection, rows: &[&NewSessionRow]) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO session (
            session_id, website_id, browser, os, device, screen, language, country, region,
            city, distinct_id, created_at
         ) SELECT * FROM UNNEST(
            $1::uuid[], $2::uuid[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[],
            $8::text[], $9::text[], $10::text[], $11::text[], $12::timestamptz[]
         ) ORDER BY 1
         ON CONFLICT (session_id) DO NOTHING",
    )
    .bind(column!(rows, id))
    .bind(column!(rows, website_id))
    .bind(column!(rows, browser))
    .bind(column!(rows, os))
    .bind(column!(rows, device))
    .bind(column!(rows, screen))
    .bind(column!(rows, language))
    .bind(column!(rows, country))
    .bind(column!(rows, region))
    .bind(column!(rows, city))
    .bind(column!(rows, distinct_id))
    .bind(column!(rows, created_at))
    .execute(conn)
    .await?;
    Ok(())
}

async fn insert_events(
    conn: &mut PgConnection,
    rows: &[&NewWebsiteEventRow],
) -> Result<HashSet<Uuid>, DbError> {
    if rows.iter().any(|e| {
        [e.lcp, e.inp, e.cls, e.fcp, e.ttfb]
            .into_iter()
            .flatten()
            .any(|v| !v.is_finite())
    }) {
        return Err(DbError::Data("non-finite performance metric".into()));
    }
    let ids = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO website_event (
            event_id, website_id, session_id, visit_id, created_at, url_path, url_query,
            utm_source, utm_medium, utm_campaign, utm_content, utm_term, referrer_path,
            referrer_query, referrer_domain, page_title, gclid, fbclid, msclkid, ttclid,
            li_fat_id, twclid, event_type, event_name, tag, hostname, lcp, inp, cls, fcp, ttfb
         ) SELECT * FROM UNNEST(
            $1::uuid[], $2::uuid[], $3::uuid[], $4::uuid[], $5::timestamptz[], $6::text[],
            $7::text[], $8::text[], $9::text[], $10::text[], $11::text[], $12::text[],
            $13::text[], $14::text[], $15::text[], $16::text[], $17::text[], $18::text[],
            $19::text[], $20::text[], $21::text[], $22::text[], $23::int4[], $24::text[],
            $25::text[], $26::text[], $27::float8[]::numeric(10,1)[],
            $28::float8[]::numeric(10,1)[], $29::float8[]::numeric(10,4)[],
            $30::float8[]::numeric(10,1)[], $31::float8[]::numeric(10,1)[]
         ) ORDER BY 1
         ON CONFLICT (event_id) DO NOTHING RETURNING event_id",
    )
    .bind(column!(rows, id))
    .bind(column!(rows, website_id))
    .bind(column!(rows, session_id))
    .bind(column!(rows, visit_id))
    .bind(column!(rows, created_at))
    .bind(column!(rows, url_path))
    .bind(column!(rows, url_query))
    .bind(column!(rows, utm_source))
    .bind(column!(rows, utm_medium))
    .bind(column!(rows, utm_campaign))
    .bind(column!(rows, utm_content))
    .bind(column!(rows, utm_term))
    .bind(column!(rows, referrer_path))
    .bind(column!(rows, referrer_query))
    .bind(column!(rows, referrer_domain))
    .bind(column!(rows, page_title))
    .bind(column!(rows, gclid))
    .bind(column!(rows, fbclid))
    .bind(column!(rows, msclkid))
    .bind(column!(rows, ttclid))
    .bind(column!(rows, li_fat_id))
    .bind(column!(rows, twclid))
    .bind(column!(rows, event_type))
    .bind(column!(rows, event_name))
    .bind(column!(rows, tag))
    .bind(column!(rows, hostname))
    .bind(column!(rows, lcp))
    .bind(column!(rows, inp))
    .bind(column!(rows, cls))
    .bind(column!(rows, fcp))
    .bind(column!(rows, ttfb))
    .fetch_all(conn)
    .await?;
    Ok(ids.into_iter().collect())
}

async fn insert_properties(conn: &mut PgConnection, rows: &[&NewDataRow]) -> Result<(), DbError> {
    // PostgreSQL's direct float8 -> numeric cast rounds to 15 significant digits,
    // which can push a valid value just below 1e15 out of range. Use PG17's
    // shortest round-trip text representation before applying the column scale.
    sqlx::query(
        "INSERT INTO event_data (
            event_data_id, website_id, website_event_id, data_key, string_value, number_value,
            date_value, data_type, created_at
         ) SELECT * FROM UNNEST(
            $1::uuid[], $2::uuid[], $3::uuid[], $4::text[], $5::text[],
            $6::float8[]::text[]::numeric(19,4)[], $7::timestamptz[], $8::int4[], $9::timestamptz[]
         )",
    )
    .bind(column!(rows, id))
    .bind(column!(rows, website_id))
    .bind(column!(rows, target_id))
    .bind(column!(rows, data_key))
    .bind(column!(rows, string_value))
    .bind(column!(rows, number_value))
    .bind(column!(rows, date_value))
    .bind(column!(rows, data_type))
    .bind(column!(rows, created_at))
    .execute(conn)
    .await?;
    Ok(())
}

async fn insert_revenue(conn: &mut PgConnection, rows: &[&NewRevenueRow]) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO revenue (
            revenue_id, website_id, session_id, event_id, event_name, currency, revenue,
            created_at
         ) SELECT * FROM UNNEST(
            $1::uuid[], $2::uuid[], $3::uuid[], $4::uuid[], $5::text[], $6::text[],
            $7::numeric[], $8::timestamptz[]
         )",
    )
    .bind(column!(rows, id))
    .bind(column!(rows, website_id))
    .bind(column!(rows, session_id))
    .bind(column!(rows, event_id))
    .bind(column!(rows, event_name))
    .bind(column!(rows, currency))
    .bind(column!(rows, revenue))
    .bind(column!(rows, created_at))
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
