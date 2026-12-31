use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value, json};
use umami_core::constants::event_type;
use umami_core::timezone::resolve_timezone;
use umami_db::{DbError, DbPools};
use uuid::Uuid;

use crate::filters::{QueryFilters, SESSION_COLUMNS, filter_db_column};
use crate::sql_exec::{SqlBuilder, query_maps, val_i64};

pub async fn get_active_visitors(db: &DbPools, website_id: Uuid) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_start = sb.bind_dt(Utc::now() - Duration::minutes(5));
    let sql = format!(
        "SELECT COUNT(DISTINCT session_id) AS visitors FROM website_event WHERE website_id = {p_wid} AND created_at >= {p_start}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let visitors = rows.first().map(|r| val_i64(r, "visitors")).unwrap_or(0);
    Ok(json!({ "visitors": visitors }))
}

pub async fn get_website_daterange(db: &DbPools, website_id: Uuid) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_reset = sb.bind_dt(
        DateTime::parse_from_rfc3339("2000-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let sql = format!(
        "SELECT MIN(created_at) AS start_date, MAX(created_at) AS end_date FROM website_event WHERE website_id = {p_wid} AND created_at >= {p_reset}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let Some(r) = rows.first() else {
        return Ok(json!({ "startDate": null, "endDate": null }));
    };
    let fmt_val = |v: Option<&Value>| -> Value {
        match v {
            Some(Value::Number(n)) => n
                .as_i64()
                .and_then(DateTime::<Utc>::from_timestamp_millis)
                .map(|d| json!(d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
                .unwrap_or(Value::Null),
            Some(Value::String(s)) => json!(s),
            _ => Value::Null,
        }
    };
    Ok(json!({
        "startDate": fmt_val(r.get("start_date")),
        "endDate": fmt_val(r.get("end_date")),
    }))
}

pub async fn get_website_stats(
    db: &DbPools,
    website_id: Uuid,
    filters: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let join_sess = if filters.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let p_wid = sb.bind_uuid(website_id);
    let p_start = sb.bind_dt(filters.start_date);
    let p_end = sb.bind_dt(filters.end_date);
    let extra_where = filters.push_where_clauses(&mut sb, website_id, "e", "s");
    let bounce_expr = if filters.exclude_bounce {
        "0"
    } else {
        "COALESCE(SUM(CASE WHEN t.c = 1 AND t.has_custom_event = 0 THEN 1 ELSE 0 END), 0)"
    };
    let diff_expr = sb.ts_diff_secs("t.min_time", "t.max_time");

    let sql = format!(
        "SELECT \
           COALESCE(SUM(t.c), 0) AS pageviews, \
           COUNT(DISTINCT t.session_id) AS visitors, \
           COUNT(DISTINCT t.visit_id) AS visits, \
           {bounce_expr} AS bounces, \
           COALESCE(SUM({diff_expr}), 0) AS totaltime \
         FROM ( \
           SELECT e.session_id, e.visit_id, \
             SUM(CASE WHEN e.event_type NOT IN (2, 5) THEN 1 ELSE 0 END) AS c, \
             MIN(e.created_at) AS min_time, \
             MAX(e.created_at) AS max_time, \
             MAX(CASE WHEN e.event_type = 2 THEN 1 ELSE 0 END) AS has_custom_event \
           FROM website_event e {join_sess} \
           WHERE e.website_id = {p_wid} \
             AND e.created_at BETWEEN {p_start} AND {p_end} \
             AND e.event_type != 5 \
             {extra_where} \
           GROUP BY e.session_id, e.visit_id \
           HAVING SUM(CASE WHEN e.event_type NOT IN (2, 5) THEN 1 ELSE 0 END) > 0 \
         ) t"
    );

    let rows = query_maps(db, &sql, &sb.args).await?;
    let r = rows.first();
    Ok(json!({
        "pageviews": r.map(|m| val_i64(m, "pageviews")).unwrap_or(0),
        "visitors": r.map(|m| val_i64(m, "visitors")).unwrap_or(0),
        "visits": r.map(|m| val_i64(m, "visits")).unwrap_or(0),
        "bounces": r.map(|m| val_i64(m, "bounces")).unwrap_or(0),
        "totaltime": r.map(|m| val_i64(m, "totaltime")).unwrap_or(0),
    }))
}

pub async fn get_pageview_series(
    db: &DbPools,
    website_id: Uuid,
    filters: &QueryFilters,
    distinct_sessions: bool,
) -> Result<Vec<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let bucket = sb.date_bucket("e.created_at", filters.unit.as_pg_str(), &filters.timezone);
    let join_sess = if filters.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let p_wid = sb.bind_uuid(website_id);
    let p_start = sb.bind_dt(filters.start_date);
    let p_end = sb.bind_dt(filters.end_date);
    let extra_where = filters.push_where_clauses(&mut sb, website_id, "e", "s");
    let count_expr = if distinct_sessions {
        "COUNT(DISTINCT e.session_id)"
    } else {
        "COUNT(*)"
    };
    let sql = format!(
        "SELECT {bucket} AS x, {count_expr} AS y \
         FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} \
           AND e.created_at BETWEEN {p_start} AND {p_end} \
           AND e.event_type NOT IN (2, 5) \
           {extra_where} \
         GROUP BY 1 ORDER BY 1"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "x": r.get("x").cloned().unwrap_or(Value::Null),
                "y": val_i64(&r, "y"),
            })
        })
        .collect())
}

pub async fn get_metrics(
    db: &DbPools,
    website_id: Uuid,
    metric_type: &str,
    filters: &QueryFilters,
    limit: u64,
    offset: u64,
    expanded: bool,
) -> Result<Vec<Value>, DbError> {
    if metric_type == "channel" {
        return get_channel_metrics(db, website_id, filters, expanded).await;
    }

    let is_session_col = SESSION_COLUMNS.contains(&metric_type);
    let is_event_name = metric_type == "event";
    let mut sb = SqlBuilder::new(db.kind());

    let join_sess = if is_session_col || filters.needs_session_join(Some(metric_type)) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let p_wid = sb.bind_uuid(website_id);
    let p_start = sb.bind_dt(filters.start_date);
    let p_end = sb.bind_dt(filters.end_date);

    let (select_col, non_empty_col, entry_exit_join, extra_cond) = if metric_type == "entry"
        || metric_type == "exit"
    {
        let ord = if metric_type == "entry" {
            "ASC"
        } else {
            "DESC"
        };
        let pw2 = sb.bind_uuid(website_id);
        let ps2 = sb.bind_dt(filters.start_date);
        let pe2 = sb.bind_dt(filters.end_date);
        let jj = format!(
            "INNER JOIN ( \
               SELECT visit_id, url_path FROM ( \
                 SELECT visit_id, url_path, ROW_NUMBER() OVER (PARTITION BY visit_id ORDER BY created_at {ord}) AS rn \
                 FROM website_event WHERE website_id = {pw2} AND created_at BETWEEN {ps2} AND {pe2} AND event_type NOT IN (2, 5) \
               ) ee WHERE ee.rn = 1 \
             ) x ON x.visit_id = e.visit_id"
        );
        (
            "x.url_path".to_string(),
            "x.url_path".to_string(),
            jj,
            String::new(),
        )
    } else if metric_type == "fullPath" {
        let expr = "CASE WHEN COALESCE(e.url_query, '') != '' THEN e.url_path || '?' || e.url_query ELSE e.url_path END";
        (
            expr.to_string(),
            "e.url_path".to_string(),
            String::new(),
            String::new(),
        )
    } else if metric_type == "language" {
        let expr = if sb.is_pg() {
            "LOWER(LEFT(s.language, 2))"
        } else {
            "LOWER(SUBSTR(s.language, 1, 2))"
        };
        (
            expr.to_string(),
            "s.language".to_string(),
            String::new(),
            String::new(),
        )
    } else if let Some(col) = filter_db_column(metric_type) {
        let tbl = if is_session_col { "s" } else { "e" };
        let full = format!("{tbl}.{col}");
        let excl = if col == "referrer_domain" {
            let sw = sb.strip_www("e.hostname");
            format!("AND e.referrer_domain != {sw} AND COALESCE(e.referrer_domain, '') != ''")
        } else {
            String::new()
        };
        (full.clone(), full, String::new(), excl)
    } else {
        return Ok(Vec::new());
    };

    let extra_where = filters.push_where_clauses(&mut sb, website_id, "e", "s");
    let event_type_cond = if is_event_name {
        format!("AND e.event_type = {}", event_type::CUSTOM_EVENT)
    } else {
        "AND e.event_type NOT IN (2, 5)".to_string()
    };
    let include_country = metric_type == "city" || metric_type == "region";
    let country_sel = if include_country {
        ", s.country AS country"
    } else {
        ""
    };
    let country_grp = if include_country { ", s.country" } else { "" };
    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(limit));
    let p_off = sb.bind_i64(i64::try_from(offset).unwrap_or(i64::MAX));

    if expanded {
        let (event_type_cond, views, having) = if is_session_col {
            let count = "SUM(CASE WHEN e.event_type != 2 THEN 1 ELSE 0 END)";
            (
                "AND e.event_type != 5",
                count,
                format!("HAVING {count} > 0"),
            )
        } else {
            (event_type_cond.as_str(), "COUNT(*)", String::new())
        };
        let diff = sb.ts_diff_secs("v.min_time", "v.max_time");
        let sql = format!(
            "SELECT v.name AS name, \
               COUNT(DISTINCT v.session_id) AS visitors, \
               COUNT(DISTINCT v.visit_id) AS visits, \
               SUM(v.pageviews) AS pageviews, \
               SUM(CASE WHEN v.pageviews = 1 AND v.has_custom_event = 0 THEN 1 ELSE 0 END) AS bounces, \
               COALESCE(SUM({diff}), 0) AS totaltime \
               {country_sel_outer} \
             FROM ( \
               SELECT {select_col} AS name, e.session_id, e.visit_id, \
                 {views} AS pageviews, \
                 MIN(e.created_at) AS min_time, \
                 MAX(e.created_at) AS max_time, \
                 MAX(CASE WHEN e.event_type = 2 THEN 1 ELSE 0 END) AS has_custom_event \
                 {country_sel} \
               FROM website_event e {join_sess} {entry_exit_join} \
               WHERE e.website_id = {p_wid} \
                 AND e.created_at BETWEEN {p_start} AND {p_end} \
                 {event_type_cond} \
                 AND COALESCE({non_empty_col}, '') != '' \
                 {extra_cond} \
                 {extra_where} \
               GROUP BY 1, e.session_id, e.visit_id {country_grp} {having} \
             ) v \
             GROUP BY v.name {country_grp_outer} \
             ORDER BY visitors DESC \
             LIMIT {p_lim} OFFSET {p_off}",
            country_sel_outer = if include_country {
                ", v.country AS country"
            } else {
                ""
            },
            country_grp_outer = if include_country { ", v.country" } else { "" },
        );
        let rows = query_maps(db, &sql, &sb.args).await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let mut o = json!({
                    "name": r.get("name").cloned().unwrap_or(Value::Null),
                    "visitors": val_i64(&r, "visitors"),
                    "visits": val_i64(&r, "visits"),
                    "pageviews": val_i64(&r, "pageviews"),
                    "bounces": val_i64(&r, "bounces"),
                    "totaltime": val_i64(&r, "totaltime"),
                });
                if include_country {
                    o["country"] = r.get("country").cloned().unwrap_or(Value::Null);
                }
                o
            })
            .collect())
    } else {
        let count_expr = if is_event_name {
            "COUNT(*)"
        } else {
            "COUNT(DISTINCT e.session_id)"
        };
        let sql = format!(
            "SELECT {select_col} AS x, {count_expr} AS y {country_sel} \
             FROM website_event e {join_sess} {entry_exit_join} \
             WHERE e.website_id = {p_wid} \
               AND e.created_at BETWEEN {p_start} AND {p_end} \
               {event_type_cond} \
               AND COALESCE({non_empty_col}, '') != '' \
               {extra_cond} \
               {extra_where} \
             GROUP BY 1 {country_grp} \
             ORDER BY 2 DESC, 1 ASC \
             LIMIT {p_lim} OFFSET {p_off}"
        );
        let rows = query_maps(db, &sql, &sb.args).await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let mut o = json!({
                    "x": r.get("x").cloned().unwrap_or(Value::Null),
                    "y": val_i64(&r, "y"),
                });
                if include_country {
                    o["country"] = r.get("country").cloned().unwrap_or(Value::Null);
                }
                o
            })
            .collect())
    }
}

pub fn classify_channel(
    referrer_domain: &str,
    url_query: &str,
    utm_medium: &str,
    utm_source: &str,
    hostname: &str,
) -> &'static str {
    let rd = referrer_domain.to_ascii_lowercase();
    let uq = url_query.to_ascii_lowercase();
    let um = utm_medium.to_ascii_lowercase();
    let us = utm_source.to_ascii_lowercase();
    let hn = hostname.to_ascii_lowercase();
    let hn = hn.strip_prefix("www.").unwrap_or(&hn);

    if rd.is_empty() && uq.is_empty() {
        return "direct";
    }
    const PAID_PARAMS: &[&str] = &[
        "ad_id=",
        "aid=",
        "dclid=",
        "epik=",
        "gclid=",
        "li_fat_id=",
        "msclkid=",
        "ob_click_id=",
        "pc_id=",
        "rdt_cid=",
        "scid=",
        "ttclid=",
        "twclid=",
        "utm_medium=cpc",
        "utm_medium=paid",
        "utm_medium=paid_social",
        "utm_source=google",
    ];
    if PAID_PARAMS.iter().any(|p| uq.contains(p)) {
        return "paidAds";
    }
    if ["referral", "app", "link"].iter().any(|m| um.contains(m)) {
        return "referral";
    }
    if um.contains("affiliate") {
        return "affiliate";
    }
    if um.contains("sms") || us.contains("sms") {
        return "sms";
    }
    let is_paid = um.starts_with('p')
        || um.contains("ppc")
        || um.contains("retargeting")
        || um.contains("paid");
    const LLM: &[&str] = &[
        "chatgpt.com",
        "claude.ai",
        "copilot.microsoft.com",
        "gemini.google.com",
        "meta.ai",
        "perplexity.ai",
    ];
    if LLM.iter().any(|d| rd.contains(d)) {
        return "llm";
    }
    const SEARCH: &[&str] = &[
        "baidu.com",
        "bing.com",
        "duckduckgo.com",
        "ecosia.org",
        "google.",
        "msn.com",
        "search.brave.com",
        "yandex.",
    ];
    if SEARCH.iter().any(|d| rd.contains(d)) || um.contains("organic") {
        return if is_paid {
            "paidSearch"
        } else {
            "organicSearch"
        };
    }
    const SOCIAL: &[&str] = &[
        "bsky.app",
        "facebook.com",
        "fb.com",
        "ig.com",
        "instagram.com",
        "linkedin.",
        "news.ycombinator.com",
        "pinterest.",
        "reddit.",
        "snapchat.",
        "t.co",
        "threads.net",
        "tiktok.",
        "twitter.com",
        "x.com",
    ];
    if SOCIAL.iter().any(|d| rd.contains(d)) {
        return if is_paid {
            "paidSocial"
        } else {
            "organicSocial"
        };
    }
    const EMAIL: &[&str] = &[
        "gmail.",
        "hotmail.",
        "mail.yahoo.",
        "outlook.",
        "proton.me",
        "protonmail.",
    ];
    if EMAIL.iter().any(|d| rd.contains(d)) || um.contains("mail") {
        return "email";
    }
    const SHOP: &[&str] = &[
        "alibaba.com",
        "aliexpress.com",
        "amazon.",
        "bestbuy.com",
        "ebay.com",
        "etsy.com",
        "newegg.com",
        "target.com",
        "walmart.com",
    ];
    if SHOP.iter().any(|d| rd.contains(d)) || um.contains("shop") {
        return if is_paid {
            "paidShopping"
        } else {
            "organicShopping"
        };
    }
    const VIDEO: &[&str] = &["twitch.", "youtube."];
    if VIDEO.iter().any(|d| rd.contains(d)) || um.contains("video") {
        return if is_paid { "paidVideo" } else { "organicVideo" };
    }
    if !rd.is_empty() && rd != hn {
        return "referral";
    }
    "direct"
}

async fn get_channel_metrics(
    db: &DbPools,
    website_id: Uuid,
    filters: &QueryFilters,
    expanded: bool,
) -> Result<Vec<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let join_sess = if filters.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let p_wid = sb.bind_uuid(website_id);
    let p_start = sb.bind_dt(filters.start_date);
    let p_end = sb.bind_dt(filters.end_date);
    let extra_where = filters.push_where_clauses(&mut sb, website_id, "e", "s");
    let sql = format!(
        "SELECT e.session_id, e.visit_id, e.created_at, \
           COALESCE(e.referrer_domain, '') AS referrer_domain, \
           COALESCE(e.url_query, '') AS url_query, \
           COALESCE(e.utm_medium, '') AS utm_medium, \
           COALESCE(e.utm_source, '') AS utm_source, \
           COALESCE(e.hostname, '') AS hostname, \
           e.event_type \
         FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} \
           AND e.created_at BETWEEN {p_start} AND {p_end} \
           AND e.event_type NOT IN (2, 5) \
           {extra_where} \
         ORDER BY e.created_at ASC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;

    #[derive(Default)]
    struct VisitAgg {
        session_id: String,
        channel: &'static str,
        pv: i64,
        min_ts: i64,
        max_ts: i64,
    }
    let mut visits: HashMap<String, VisitAgg> = HashMap::new();
    for r in rows {
        let vid = r
            .get("visit_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let sid = r
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ch = classify_channel(
            r.get("referrer_domain")
                .and_then(Value::as_str)
                .unwrap_or(""),
            r.get("url_query").and_then(Value::as_str).unwrap_or(""),
            r.get("utm_medium").and_then(Value::as_str).unwrap_or(""),
            r.get("utm_source").and_then(Value::as_str).unwrap_or(""),
            r.get("hostname").and_then(Value::as_str).unwrap_or(""),
        );
        let ts = r
            .get("created_at")
            .map(|v| match v {
                Value::Number(n) => n.as_i64().unwrap_or(0) / 1000,
                Value::String(s) => DateTime::parse_from_rfc3339(s)
                    .map(|d| d.timestamp())
                    .unwrap_or(0),
                _ => 0,
            })
            .unwrap_or(0);
        let entry = visits.entry(vid).or_insert_with(|| VisitAgg {
            session_id: sid,
            channel: ch,
            pv: 0,
            min_ts: ts,
            max_ts: ts,
        });
        if entry.channel == "direct" && ch != "direct" {
            entry.channel = ch;
        }
        entry.pv += 1;
        entry.min_ts = entry.min_ts.min(ts);
        entry.max_ts = entry.max_ts.max(ts);
    }

    let mut by_ch: HashMap<&'static str, (HashSet<String>, i64, i64, i64, i64)> = HashMap::new();
    for v in visits.values() {
        let e = by_ch.entry(v.channel).or_default();
        e.0.insert(v.session_id.clone());
        e.1 += 1;
        e.2 += v.pv;
        if v.pv == 1 {
            e.3 += 1;
        }
        e.4 += (v.max_ts - v.min_ts).max(0);
    }
    let mut list: Vec<_> = by_ch.into_iter().collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.1.0.len()));

    Ok(list
        .into_iter()
        .map(|(ch, (sessions, vcount, pv, bounces, totaltime))| {
            if expanded {
                json!({
                    "name": ch,
                    "visitors": sessions.len() as i64,
                    "visits": vcount,
                    "pageviews": pv,
                    "bounces": bounces,
                    "totaltime": totaltime,
                })
            } else {
                json!({ "x": ch, "y": sessions.len() as i64 })
            }
        })
        .collect())
}

pub async fn get_values(
    db: &DbPools,
    website_id: Uuid,
    param_type: &str,
    filters: &QueryFilters,
) -> Result<Vec<Value>, DbError> {
    let Some(col) = filter_db_column(param_type) else {
        return Ok(Vec::new());
    };
    let is_session = SESSION_COLUMNS.contains(&param_type);
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_start = sb.bind_dt(filters.start_date);
    let p_end = sb.bind_dt(filters.end_date);
    let search_sql = if let Some(ref s) = filters.search {
        let parts: Vec<String> = s
            .split(',')
            .take(5)
            .map(|p| sb.ilike(col, &format!("%{p}%")))
            .collect();
        format!("AND ({})", parts.join(" OR "))
    } else {
        String::new()
    };

    let sql = if is_session {
        format!(
            "SELECT {col} AS value, COUNT(*) AS count FROM session \
             WHERE website_id = {p_wid} AND created_at BETWEEN {p_start} AND {p_end} \
             AND COALESCE({col}, '') != '' {search_sql} \
             GROUP BY 1 ORDER BY 2 DESC LIMIT 10"
        )
    } else {
        let ev_cond = if param_type == "event" {
            format!("AND event_type = {}", event_type::CUSTOM_EVENT)
        } else {
            String::new()
        };
        let excl = if col == "referrer_domain" {
            let sw = sb.strip_www("hostname");
            format!("AND referrer_domain != {sw} AND COALESCE(referrer_domain, '') != ''")
        } else {
            format!("AND COALESCE({col}, '') != ''")
        };
        format!(
            "SELECT {col} AS value, COUNT(*) AS count FROM website_event \
             WHERE website_id = {p_wid} AND created_at BETWEEN {p_start} AND {p_end} \
             {ev_cond} {excl} {search_sql} \
             GROUP BY 1 ORDER BY 2 DESC LIMIT 10"
        )
    };
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "value": r.get("value").cloned().unwrap_or(Value::Null),
                "count": val_i64(&r, "count"),
            })
        })
        .collect())
}

pub async fn get_breakdown(
    db: &DbPools,
    website_id: Uuid,
    fields: &[String],
    filters: &QueryFilters,
    limit: u64,
    offset: u64,
) -> Result<Vec<Value>, DbError> {
    let mut select_cols = Vec::new();
    let mut aliases = Vec::new();
    for f in fields {
        if let Some(col) = filter_db_column(f) {
            let tbl = if SESSION_COLUMNS.contains(&f.as_str()) {
                "s"
            } else {
                "e"
            };
            select_cols.push(format!("{tbl}.{col} AS \"{f}\""));
            aliases.push(f.clone());
        }
    }
    if aliases.is_empty() {
        return Ok(Vec::new());
    }
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_start = sb.bind_dt(filters.start_date);
    let p_end = sb.bind_dt(filters.end_date);
    let extra_where = filters.push_where_clauses(&mut sb, website_id, "e", "s");
    let grp = (1..=aliases.len())
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let diff = sb.ts_diff_secs("v.min_time", "v.max_time");
    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(limit));
    let p_off = sb.bind_i64(i64::try_from(offset).unwrap_or(i64::MAX));
    let outer_sel = aliases
        .iter()
        .map(|a| format!("v.\"{a}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let outer_grp = (1..=aliases.len())
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ");

    let sql = format!(
        "SELECT {outer_sel}, \
           COUNT(DISTINCT v.session_id) AS visitors, \
           COUNT(DISTINCT v.visit_id) AS visits, \
           SUM(v.pageviews) AS views, \
           SUM(CASE WHEN v.pageviews = 1 AND v.has_custom = 0 THEN 1 ELSE 0 END) AS bounces, \
           COALESCE(SUM({diff}), 0) AS totaltime \
         FROM ( \
           SELECT {}, e.session_id, e.visit_id, \
             SUM(CASE WHEN e.event_type NOT IN (2, 5) THEN 1 ELSE 0 END) AS pageviews, \
             MIN(e.created_at) AS min_time, \
             MAX(e.created_at) AS max_time, \
             MAX(CASE WHEN e.event_type = 2 THEN 1 ELSE 0 END) AS has_custom \
           FROM website_event e \
           INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_start} AND {p_end} AND e.event_type != 5 {extra_where} \
           GROUP BY {grp}, e.session_id, e.visit_id \
           HAVING SUM(CASE WHEN e.event_type NOT IN (2, 5) THEN 1 ELSE 0 END) > 0 \
         ) v \
         GROUP BY {outer_grp} \
         ORDER BY visitors DESC \
         LIMIT {p_lim} OFFSET {p_off}",
        select_cols.join(", ")
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let mut m = Map::new();
            for a in &aliases {
                m.insert(a.clone(), r.get(a).cloned().unwrap_or(Value::Null));
            }
            m.insert("visitors".into(), json!(val_i64(&r, "visitors")));
            m.insert("visits".into(), json!(val_i64(&r, "visits")));
            m.insert("views".into(), json!(val_i64(&r, "views")));
            m.insert("bounces".into(), json!(val_i64(&r, "bounces")));
            m.insert("totaltime".into(), json!(val_i64(&r, "totaltime")));
            Value::Object(m)
        })
        .collect())
}

pub async fn get_realtime_data(
    db: &DbPools,
    website_id: Uuid,
    filters: &QueryFilters,
) -> Result<Value, DbError> {
    let pageviews = get_pageview_series(db, website_id, filters, false).await?;
    let visitors = get_pageview_series(db, website_id, filters, true).await?;

    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_start = sb.bind_dt(filters.start_date);
    let p_end = sb.bind_dt(filters.end_date);
    let conditions = filters.push_where_clauses(&mut sb, website_id, "e", "s");
    let sql = format!(
        "SELECT e.session_id AS \"sessionId\", e.event_name AS \"eventName\", e.created_at AS \"createdAt\", \
           e.hostname, s.browser, s.os, s.device, s.country, e.url_path AS \"urlPath\", e.referrer_domain AS \"referrerDomain\" \
         FROM website_event e \
         INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_start} AND {p_end} AND e.event_type != 5 {conditions} \
         ORDER BY e.created_at DESC LIMIT 100"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;

    let mut uniques = HashSet::new();
    let mut countries: HashMap<String, i64> = HashMap::new();
    let mut urls: HashMap<String, i64> = HashMap::new();
    let mut referrers: HashMap<String, i64> = HashMap::new();
    let mut events_out = Vec::new();
    let mut event_count = 0i64;

    for r in rows.iter().rev() {
        let sid = r
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ev_name = r.get("eventName").and_then(Value::as_str).unwrap_or("");
        let url_path = r.get("urlPath").and_then(Value::as_str).unwrap_or("");
        let ref_dom = r
            .get("referrerDomain")
            .and_then(Value::as_str)
            .unwrap_or("");
        let country = r.get("country").and_then(Value::as_str).unwrap_or("");
        if !ev_name.is_empty() {
            event_count += 1;
        }
        if !sid.is_empty() && uniques.insert(sid) {
            if !country.is_empty() {
                *countries.entry(country.to_string()).or_insert(0) += 1;
            }
            let mut s_obj = r.clone();
            s_obj.insert("__type".into(), json!("session"));
            events_out.push(Value::Object(s_obj));
        }
        if !url_path.is_empty() {
            *urls.entry(url_path.to_string()).or_insert(0) += 1;
        }
        if !ref_dom.is_empty() {
            *referrers.entry(ref_dom.to_string()).or_insert(0) += 1;
        }
        let mut e_obj = r.clone();
        e_obj.insert(
            "__type".into(),
            json!(if ev_name.is_empty() {
                "pageview"
            } else {
                "event"
            }),
        );
        events_out.push(Value::Object(e_obj));
    }
    events_out.reverse();

    let total_views: i64 = pageviews
        .iter()
        .filter_map(|v| v.get("y").and_then(Value::as_i64))
        .sum();
    let total_visitors: i64 = visitors
        .iter()
        .filter_map(|v| v.get("y").and_then(Value::as_i64))
        .sum();

    Ok(json!({
        "countries": countries,
        "urls": urls,
        "referrers": referrers,
        "events": events_out,
        "series": {
            "views": pageviews,
            "visitors": visitors,
        },
        "totals": {
            "views": total_views,
            "visitors": total_visitors,
            "events": event_count,
            "countries": countries.len() as i64,
        },
        "timestamp": Utc::now().timestamp_millis(),
    }))
}

/// 12-hour sparklines for `/api/{websites,links,pixels}/charts`.
pub async fn get_list_charts(
    db: &DbPools,
    ids: &[Uuid],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    timezone: &str,
    ev_type: Option<i32>,
) -> Result<Value, DbError> {
    if ids.is_empty() {
        return Ok(json!({}));
    }
    let tz = resolve_timezone(timezone);
    let fmt_bucket = |dt: DateTime<Utc>| {
        let loc = dt.with_timezone(&tz);
        let h = (chrono::Timelike::hour(&loc) / 12) * 12;
        format!("{} {:02}:00:00", loc.format("%Y-%m-%d"), h)
    };
    let start_b = fmt_bucket(start);
    let end_b = fmt_bucket(end);
    let start_day = start.with_timezone(&tz).date_naive();
    let end_day = end.with_timezone(&tz).date_naive();

    if end < start || (end_day - start_day).num_days() >= 5000 {
        return Err(DbError::Data("Invalid chart range".into()));
    }
    let mut buckets = Vec::new();
    let mut day = start_day;
    while day <= end_day {
        for h in [0, 12] {
            let key = format!("{} {:02}:00:00", day.format("%Y-%m-%d"), h);
            if key >= start_b && key <= end_b {
                buckets.push(key);
            }
        }
        day = match day.succ_opt() {
            Some(d) => d,
            None => break,
        };
    }
    let bucket_idx: HashMap<String, usize> = buckets
        .iter()
        .enumerate()
        .map(|(i, k)| (k.clone(), i))
        .collect();

    let mut out = Map::new();
    for id in ids {
        let mut sb = SqlBuilder::new(db.kind());
        let p_wid = sb.bind_uuid(*id);
        let p_s = sb.bind_dt(start);
        let p_e = sb.bind_dt(end);
        let type_cond = match ev_type {
            Some(t) => format!("AND event_type = {t}"),
            None => "AND event_type NOT IN (2, 5)".to_string(),
        };
        let sql = format!(
            "SELECT session_id, created_at FROM website_event \
             WHERE website_id = {p_wid} {type_cond} AND created_at BETWEEN {p_s} AND {p_e}"
        );
        let rows = query_maps(db, &sql, &sb.args).await?;
        let mut total_sessions: HashSet<String> = HashSet::new();
        let mut per_bucket: Vec<HashSet<String>> = vec![HashSet::new(); buckets.len()];
        for r in rows {
            let sid = r
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if sid.is_empty() {
                continue;
            }
            total_sessions.insert(sid.clone());
            let dt_opt = r.get("created_at").and_then(|v| match v {
                Value::Number(n) => n.as_i64().and_then(DateTime::<Utc>::from_timestamp_millis),
                Value::String(s) => DateTime::parse_from_rfc3339(s)
                    .ok()
                    .map(|d| d.with_timezone(&Utc)),
                _ => None,
            });
            if let Some(dt) = dt_opt {
                let key = fmt_bucket(dt);
                if let Some(&idx) = bucket_idx.get(&key) {
                    per_bucket[idx].insert(sid);
                }
            }
        }
        let values: Vec<i64> = per_bucket.into_iter().map(|s| s.len() as i64).collect();
        out.insert(
            id.to_string(),
            json!({ "values": values, "total": total_sessions.len() as i64 }),
        );
    }
    Ok(Value::Object(out))
}
