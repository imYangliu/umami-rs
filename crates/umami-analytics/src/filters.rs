use std::collections::HashMap;

use chrono::{DateTime, Datelike, Duration, Months, TimeZone, Utc};
use serde_json::Value;
use umami_core::constants::data_type;
use umami_core::timezone::{TimeUnit, resolve_timezone};
use umami_db::{DbError, DbPools};
use uuid::Uuid;

use crate::sql_exec::SqlBuilder;

pub const EVENT_COLUMNS: &[&str] = &[
    "path",
    "fullPath",
    "entry",
    "exit",
    "referrer",
    "domain",
    "title",
    "query",
    "event",
    "tag",
    "hostname",
    "utmSource",
    "utmMedium",
    "utmCampaign",
    "utmContent",
    "utmTerm",
];

pub const SESSION_COLUMNS: &[&str] = &[
    "browser",
    "os",
    "device",
    "screen",
    "language",
    "country",
    "city",
    "region",
    "distinctId",
];

pub fn filter_db_column(name: &str) -> Option<&'static str> {
    match name {
        "path" | "entry" | "exit" => Some("url_path"),
        "referrer" | "domain" => Some("referrer_domain"),
        "hostname" => Some("hostname"),
        "distinctId" => Some("distinct_id"),
        "title" => Some("page_title"),
        "query" => Some("url_query"),
        "os" => Some("os"),
        "browser" => Some("browser"),
        "device" => Some("device"),
        "country" => Some("country"),
        "region" => Some("region"),
        "city" => Some("city"),
        "language" => Some("language"),
        "event" => Some("event_name"),
        "tag" => Some("tag"),
        "eventType" => Some("event_type"),
        "utmSource" => Some("utm_source"),
        "utmMedium" => Some("utm_medium"),
        "utmCampaign" => Some("utm_campaign"),
        "utmContent" => Some("utm_content"),
        "utmTerm" => Some("utm_term"),
        "screen" => Some("screen"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct ColumnFilter {
    pub name: String,
    pub column: &'static str,
    pub operator: String,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct PropertyFilter {
    pub property_name: String,
    pub data_type: i32,
    pub operator: String,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct QueryFilters {
    pub start_date: DateTime<Utc>,
    pub end_date: DateTime<Utc>,
    pub unit: TimeUnit,
    pub timezone: String,
    pub compare: Option<String>,
    pub match_any: bool,
    pub exclude_bounce: bool,
    pub filters: Vec<ColumnFilter>,
    pub event_property_filters: Vec<PropertyFilter>,
    pub session_property_filters: Vec<PropertyFilter>,
    pub cohort_start_date: Option<DateTime<Utc>>,
    pub cohort_end_date: Option<DateTime<Utc>>,
    pub cohort_match_any: bool,
    pub cohort_filters: Vec<ColumnFilter>,
    pub search: Option<String>,
    pub page: u64,
    pub page_size: u64,
    pub order_by: Option<String>,
    pub sort_descending: bool,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
    pub min_duration: Option<i64>,
}

fn strip_trailing_digits(s: &str) -> &str {
    s.trim_end_matches(|c: char| c.is_ascii_digit())
}

fn parse_operator_and_value(raw: &str) -> (String, String) {
    const OPS: &[&str] = &[
        "eq", "neq", "s", "ns", "c", "dnc", "re", "nre", "t", "f", "gt", "lt", "gte", "lte", "bf",
        "af",
    ];
    if let Some((op, rest)) = raw.split_once('.')
        && OPS.contains(&op)
    {
        return (op.to_string(), rest.to_string());
    }
    ("eq".to_string(), raw.to_string())
}

fn parse_prop_filter_universal(raw: &str) -> Option<PropertyFilter> {
    let mut parts = raw.splitn(4, '.');
    let dt = parts.next()?.parse::<i32>().ok()?;
    if !(1..=5).contains(&dt) {
        return None;
    }
    let op = parts.next()?.to_string();
    let prop_enc = parts.next()?;
    let val = parts.next()?.to_string();
    let property_name = percent_encoding::percent_decode_str(prop_enc)
        .decode_utf8()
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| prop_enc.to_string());
    if property_name.is_empty() {
        return None;
    }
    Some(PropertyFilter {
        property_name,
        data_type: dt,
        operator: op,
        value: val,
    })
}

/// Parses `pf_<propertyName>=<dataType>.<op>.<value>` used by pivot & session-data routes.
pub fn parse_pf_filters(params: &HashMap<String, String>) -> Vec<PropertyFilter> {
    let mut out = Vec::new();
    for (k, v) in params {
        let Some(prop_name) = k.strip_prefix("pf_") else {
            continue;
        };
        if prop_name.is_empty() || v.is_empty() {
            continue;
        }
        let mut parts = v.splitn(3, '.');
        let Some(dt_s) = parts.next() else { continue };
        let Some(op) = parts.next() else { continue };
        let Some(val) = parts.next() else { continue };
        let Ok(dt) = dt_s.parse::<i32>() else {
            continue;
        };
        if !(1..=5).contains(&dt) {
            continue;
        }
        out.push(PropertyFilter {
            property_name: prop_name.to_string(),
            data_type: dt,
            operator: op.to_string(),
            value: val.to_string(),
        });
    }
    out
}

pub fn validate_timezone(tz: &str) -> Result<String, String> {
    let t = tz.trim();
    if t.is_empty() {
        return Err("timezone is required".to_string());
    }
    if t.eq_ignore_ascii_case("utc") {
        return Ok("UTC".to_string());
    }
    if t.parse::<chrono_tz::Tz>().is_ok() {
        return Ok(t.to_string());
    }
    for (legacy, modern) in umami_core::constants::TIMEZONE_LEGACY {
        if legacy.eq_ignore_ascii_case(t) {
            return Ok((*modern).to_string());
        }
    }
    Err(format!("Invalid timezone: {t}"))
}

pub fn parse_date_ms(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(ms) = s.trim().parse::<f64>()
        && ms.is_finite()
    {
        return DateTime::<Utc>::from_timestamp_millis(ms as i64);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s.trim()) {
        return Some(dt.with_timezone(&Utc));
    }
    None
}

pub fn pick_unit(requested: Option<&str>, start: DateTime<Utc>, end: DateTime<Utc>) -> TimeUnit {
    if let Some(u) = requested.and_then(TimeUnit::parse) {
        return u;
    }
    let span_mins = (end - start).num_minutes();
    if span_mins <= 120 {
        TimeUnit::Minute
    } else if span_mins <= 24 * 60 * 3 {
        TimeUnit::Hour
    } else if span_mins <= 24 * 60 * 180 {
        TimeUnit::Day
    } else {
        TimeUnit::Month
    }
}

pub fn get_compare_date(
    compare: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    if compare == "yoy" {
        let s = start
            .checked_sub_months(Months::new(12))
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        let e = end
            .checked_sub_months(Months::new(12))
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        (s, e)
    } else {
        let span = end - start;
        let e = start
            .checked_sub_signed(Duration::milliseconds(1))
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        let s = e
            .checked_sub_signed(span)
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        (s, e)
    }
}

/// Resolves relative `period` presets (`today`, `24hour`, `7day`, `30day`, `90day`, `year`, etc.)
fn resolve_period(period: &str, timezone: &str) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let tz = resolve_timezone(timezone);
    let now = Utc::now();
    let local = now.with_timezone(&tz);
    let start_of_today = tz
        .with_ymd_and_hms(local.year(), local.month(), local.day(), 0, 0, 0)
        .single()?
        .with_timezone(&Utc);
    match period {
        "today" | "0day" => Some((start_of_today, now)),
        "0week" | "0month" | "0year" | "6month" => {
            let date = local.date_naive();
            let first = match period {
                "0week" => date.checked_sub_days(chrono::Days::new(
                    local.weekday().num_days_from_sunday().into(),
                ))?,
                "0month" => date.with_day(1)?,
                "0year" => date.with_ordinal(1)?,
                _ => date.with_day(1)?.checked_sub_months(Months::new(5))?,
            };
            Some((
                first
                    .and_hms_opt(0, 0, 0)?
                    .and_local_timezone(tz)
                    .earliest()?
                    .to_utc(),
                now,
            ))
        }
        "24h" | "24hour" => Some((now - Duration::hours(24), now)),
        "yesterday" => Some((
            start_of_today - Duration::days(1),
            start_of_today - Duration::milliseconds(1),
        )),
        "7d" | "7day" => Some((now - Duration::days(7), now)),
        "30d" | "30day" => Some((now - Duration::days(30), now)),
        "90day" => Some((now - Duration::days(90), now)),
        "12month" | "year" => Some((now - Duration::days(365), now)),
        _ => None,
    }
}

impl QueryFilters {
    pub async fn from_params(
        params: &HashMap<String, String>,
        db: &DbPools,
        website_id: Option<Uuid>,
        require_date_range: bool,
    ) -> Result<Self, String> {
        let timezone = match params.get("timezone").filter(|s| !s.trim().is_empty()) {
            Some(tz) => validate_timezone(tz)?,
            None => "UTC".to_string(),
        };

        let (mut start_date, end_date) = if let Some(p) =
            params.get("period").filter(|s| !s.is_empty())
        {
            resolve_period(p, &timezone).ok_or_else(|| format!("Invalid period: {p}"))?
        } else {
            let s_raw = params.get("startAt").filter(|v| !v.is_empty());
            let e_raw = params.get("endAt").filter(|v| !v.is_empty());
            match (s_raw, e_raw) {
                (Some(sr), Some(er)) => {
                    let s = parse_date_ms(sr).ok_or_else(|| "Invalid startAt".to_string())?;
                    let e = parse_date_ms(er).ok_or_else(|| "Invalid endAt".to_string())?;
                    (s, e)
                }
                _ if require_date_range => return Err("startAt and endAt are required".to_string()),
                _ => (
                    DateTime::<Utc>::from_timestamp_millis(0).unwrap(),
                    Utc::now() + Duration::days(1),
                ),
            }
        };

        if start_date > end_date {
            return Err("Invalid date range".into());
        }
        if let Some(wid) = website_id
            && let Ok(Some(ws)) = db.get_website(wid).await
            && let Some(reset_at) = ws.reset_at
            && reset_at > start_date
        {
            start_date = reset_at;
        }

        let unit = if let Some(u_raw) = params.get("unit").filter(|s| !s.trim().is_empty()) {
            TimeUnit::parse(u_raw).ok_or_else(|| format!("Invalid unit: {u_raw}"))?
        } else {
            pick_unit(None, start_date, end_date)
        };
        let mut match_any = params.get("match").map(String::as_str) == Some("any");
        let exclude_bounce = params
            .get("excludeBounce")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false);

        let mut filters = Vec::new();
        let mut event_property_filters = Vec::new();
        let mut session_property_filters = Vec::new();

        for (k, v) in params {
            if v.is_empty() {
                continue;
            }
            if k.starts_with("epf") && k[3..].bytes().all(|b| b.is_ascii_digit()) && k.len() > 3 {
                if let Some(pf) = parse_prop_filter_universal(v) {
                    event_property_filters.push(pf);
                }
                continue;
            }
            if k.starts_with("spf") && k[3..].bytes().all(|b| b.is_ascii_digit()) && k.len() > 3 {
                if let Some(pf) = parse_prop_filter_universal(v) {
                    session_property_filters.push(pf);
                }
                continue;
            }
            let base = strip_trailing_digits(k);
            if let Some(col) = filter_db_column(base) {
                let (op, val) = parse_operator_and_value(v);
                filters.push(ColumnFilter {
                    name: base.to_string(),
                    column: col,
                    operator: op,
                    value: val,
                });
            }
        }

        // Segment & Cohort DB expansion
        let mut cohort_start_date = None;
        let mut cohort_end_date = None;
        let mut cohort_match_any = false;
        let mut cohort_filters = Vec::new();

        if let Some(wid) = website_id {
            if let Some(seg_id_str) = params.get("segment").filter(|s| !s.is_empty())
                && let Ok(seg_id) = Uuid::parse_str(seg_id_str)
                && let Ok(Some(seg)) = db.get_segment(wid, seg_id).await
                && let Some(p) = seg.get("parameters").and_then(Value::as_object)
            {
                if let Some(arr) = p.get("filters").and_then(Value::as_array) {
                    for f in arr {
                        if let (Some(name), Some(val)) = (
                            f.get("name").and_then(Value::as_str),
                            f.get("value").map(|x| match x {
                                Value::String(s) => s.clone(),
                                Value::Array(a) => a
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(","),
                                other => other.to_string(),
                            }),
                        ) && let Some(col) = filter_db_column(name)
                        {
                            let op = f
                                .get("operator")
                                .and_then(Value::as_str)
                                .unwrap_or("eq")
                                .to_string();
                            filters.push(ColumnFilter {
                                name: name.to_string(),
                                column: col,
                                operator: op,
                                value: val,
                            });
                        }
                    }
                }
                if let Some(m) = p.get("match").and_then(Value::as_str) {
                    match_any = m == "any";
                }
            }
            if let Some(coh_id_str) = params.get("cohort").filter(|s| !s.is_empty())
                && let Ok(coh_id) = Uuid::parse_str(coh_id_str)
                && let Ok(Some(coh)) = db.get_segment(wid, coh_id).await
                && let Some(p) = coh.get("parameters").and_then(Value::as_object)
            {
                if let Some(dr) = p.get("dateRange").and_then(Value::as_object) {
                    cohort_start_date = dr
                        .get("startDate")
                        .and_then(Value::as_str)
                        .and_then(parse_date_ms);
                    cohort_end_date = dr
                        .get("endDate")
                        .and_then(Value::as_str)
                        .and_then(parse_date_ms);
                }
                cohort_match_any = p.get("match").and_then(Value::as_str) == Some("any");
                if let Some(action) = p.get("action").and_then(Value::as_object)
                    && let (Some(at), Some(av)) = (
                        action.get("type").and_then(Value::as_str),
                        action.get("value").and_then(Value::as_str),
                    )
                    && let Some(col) = filter_db_column(at)
                {
                    cohort_filters.push(ColumnFilter {
                        name: at.to_string(),
                        column: col,
                        operator: "eq".to_string(),
                        value: av.to_string(),
                    });
                }
            }
        }

        let page = params
            .get("page")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1)
            .max(1);
        let page_size = params
            .get("pageSize")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(20)
            .min(umami_core::constants::MAX_PAGING_RESULTS);
        let limit = params
            .get("limit")
            .and_then(|s| s.parse::<u64>().ok())
            .map(|v| v.min(umami_core::constants::MAX_PAGING_RESULTS));
        let offset = params.get("offset").and_then(|s| s.parse::<u64>().ok());
        let sort_descending = params
            .get("sortDescending")
            .map(|s| s == "true" || s == "1")
            .unwrap_or(false);
        let min_duration = params
            .get("minDuration")
            .and_then(|s| s.parse::<i64>().ok());

        Ok(Self {
            start_date,
            end_date,
            unit,
            timezone,
            compare: params.get("compare").cloned().filter(|s| !s.is_empty()),
            match_any,
            exclude_bounce,
            filters,
            event_property_filters,
            session_property_filters,
            cohort_start_date,
            cohort_end_date,
            cohort_match_any,
            cohort_filters,
            search: params.get("search").cloned().filter(|s| !s.is_empty()),
            page,
            page_size,
            order_by: params.get("orderBy").cloned().filter(|s| !s.is_empty()),
            sort_descending,
            limit,
            offset,
            min_duration,
        })
    }

    pub fn needs_session_join(&self, extra_type: Option<&str>) -> bool {
        if let Some(t) = extra_type
            && SESSION_COLUMNS.contains(&t)
        {
            return true;
        }
        self.filters
            .iter()
            .any(|f| SESSION_COLUMNS.contains(&f.name.as_str()) || f.name == "referrer")
    }

    pub fn with_range(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> Self {
        let mut c = self.clone();
        c.start_date = start;
        c.end_date = end;
        c
    }

    pub fn add_search_filter(&mut self, col_name: &str, search: &str) {
        if let Some(col) = filter_db_column(col_name) {
            self.filters.push(ColumnFilter {
                name: col_name.to_string(),
                column: col,
                operator: "c".to_string(),
                value: search.to_string(),
            });
        }
    }

    pub fn push_where_clauses(
        &self,
        sb: &mut SqlBuilder,
        website_id: Uuid,
        ev_alias: &str,
        sess_alias: &str,
    ) -> String {
        let mut and_clauses = Vec::new();
        let mut or_clauses = Vec::new();

        for f in &self.filters {
            let table = if SESSION_COLUMNS.contains(&f.name.as_str()) {
                sess_alias
            } else {
                ev_alias
            };
            let col_ref = format!("{table}.{}", f.column);
            let clause =
                build_col_clause(sb, &col_ref, &f.operator, &f.value, f.name == "eventType");
            if clause.is_empty() {
                continue;
            }
            if f.name == "eventType" || !self.match_any {
                and_clauses.push(format!("AND {clause}"));
            } else {
                or_clauses.push(clause);
            }
            if f.name == "referrer" {
                let sw = sb.strip_www(&format!("{ev_alias}.hostname"));
                and_clauses.push(format!(
                    "AND ({ev_alias}.referrer_domain != {sw} OR {ev_alias}.referrer_domain IS NULL)"
                ));
            }
        }

        // Event property filters (`epf0..`)
        for pf in &self.event_property_filters {
            if let Some(sub) = build_prop_exists(
                sb,
                website_id,
                self.start_date,
                self.end_date,
                pf,
                "event_data",
                ev_alias,
            ) {
                and_clauses.push(format!("AND {sub}"));
            }
        }
        // Session property filters (`spf0..`)
        for pf in &self.session_property_filters {
            if let Some(sub) = build_prop_exists(
                sb,
                website_id,
                self.start_date,
                self.end_date,
                pf,
                "session_data",
                ev_alias,
            ) {
                and_clauses.push(format!("AND {sub}"));
            }
        }

        // Cohort subquery
        if !self.cohort_filters.is_empty() {
            let cs = self.cohort_start_date.unwrap_or(self.start_date);
            let ce = self.cohort_end_date.unwrap_or(self.end_date);
            let p_wid = sb.bind_uuid(website_id);
            let p_cs = sb.bind_dt(cs);
            let p_ce = sb.bind_dt(ce);
            let mut c_parts = Vec::new();
            for cf in &self.cohort_filters {
                let tbl = if SESSION_COLUMNS.contains(&cf.name.as_str()) {
                    "cs"
                } else {
                    "ce"
                };
                let c = build_col_clause(
                    sb,
                    &format!("{tbl}.{}", cf.column),
                    &cf.operator,
                    &cf.value,
                    false,
                );
                if !c.is_empty() {
                    c_parts.push(c);
                }
            }
            let joiner = if self.cohort_match_any {
                " OR "
            } else {
                " AND "
            };
            let cond = if c_parts.is_empty() {
                "1=1".to_string()
            } else {
                c_parts.join(joiner)
            };
            and_clauses.push(format!(
                "AND {ev_alias}.session_id IN (SELECT ce.session_id FROM website_event ce INNER JOIN session cs ON cs.session_id = ce.session_id WHERE ce.website_id = {p_wid} AND ce.created_at BETWEEN {p_cs} AND {p_ce} AND ({cond}))"
            ));
        }

        // Exclude bounce visits
        if self.exclude_bounce {
            let p_wid = sb.bind_uuid(website_id);
            let p_s = sb.bind_dt(self.start_date);
            let p_e = sb.bind_dt(self.end_date);
            and_clauses.push(format!(
                "AND EXISTS (SELECT 1 FROM website_event eb WHERE eb.website_id = {p_wid} AND eb.created_at BETWEEN {p_s} AND {p_e} AND eb.session_id = {ev_alias}.session_id AND eb.visit_id = {ev_alias}.visit_id AND eb.event_type != 5 GROUP BY eb.session_id, eb.visit_id HAVING SUM(CASE WHEN eb.event_type NOT IN (2, 5) THEN 1 ELSE 0 END) > 1 OR (SUM(CASE WHEN eb.event_type NOT IN (2, 5) THEN 1 ELSE 0 END) = 1 AND SUM(CASE WHEN eb.event_type = 2 THEN 1 ELSE 0 END) > 0))"
            ));
        }

        let mut sql = String::new();
        if !or_clauses.is_empty() {
            sql.push_str(&format!(" AND ({})", or_clauses.join(" OR ")));
        }
        for ac in and_clauses {
            sql.push(' ');
            sql.push_str(&ac);
        }
        sql
    }
}

fn build_col_clause(sb: &mut SqlBuilder, col: &str, op: &str, val: &str, is_int: bool) -> String {
    match op {
        "eq" => {
            let parts: Vec<&str> = val.split(',').collect();
            let mut ph = Vec::with_capacity(parts.len());
            for p in parts {
                if is_int {
                    if let Ok(n) = p.parse::<i32>() {
                        ph.push(sb.bind_i32(n));
                    }
                } else {
                    ph.push(sb.bind_str(p));
                }
            }
            if ph.is_empty() {
                String::new()
            } else if ph.len() == 1 {
                format!("{col} = {}", ph[0])
            } else {
                format!("{col} IN ({})", ph.join(", "))
            }
        }
        "neq" => {
            let parts: Vec<&str> = val.split(',').collect();
            let mut ph = Vec::with_capacity(parts.len());
            for p in parts {
                if is_int {
                    if let Ok(n) = p.parse::<i32>() {
                        ph.push(sb.bind_i32(n));
                    }
                } else {
                    ph.push(sb.bind_str(p));
                }
            }
            if ph.is_empty() {
                String::new()
            } else if is_int {
                format!("{col} NOT IN ({})", ph.join(", "))
            } else {
                format!("COALESCE({col}, '') NOT IN ({})", ph.join(", "))
            }
        }
        "c" => sb.ilike(col, &format!("%{val}%")),
        "dnc" => sb.not_ilike(col, &format!("%{val}%")),
        "re" => sb.regexp(col, val),
        "nre" => sb.not_regexp(col, val),
        _ => String::new(),
    }
}

pub fn build_prop_exists(
    sb: &mut SqlBuilder,
    website_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    pf: &PropertyFilter,
    table: &str,
    ev_alias: &str,
) -> Option<String> {
    let p_wid = sb.bind_uuid(website_id);
    let p_key = sb.bind_str(&pf.property_name);
    let p_dt = sb.bind_i32(pf.data_type);

    let cond = match pf.data_type {
        data_type::NUMBER => {
            let num = pf.value.parse::<f64>().unwrap_or(0.0);
            let p_v = sb.bind(crate::sql_exec::SqlArg::F64(num));
            let op_sym = match pf.operator.as_str() {
                "neq" => "!=",
                "gt" => ">",
                "lt" => "<",
                "gte" => ">=",
                "lte" => "<=",
                _ => "=",
            };
            format!("number_value {op_sym} {p_v}")
        }
        data_type::BOOLEAN => {
            let b_str = if pf.value.eq_ignore_ascii_case("true") || pf.value == "1" {
                "true"
            } else {
                "false"
            };
            let p_v = sb.bind_str(b_str);
            if pf.operator == "neq" {
                format!("COALESCE(LOWER(string_value), '') != {p_v}")
            } else {
                format!("LOWER(COALESCE(string_value, '')) = {p_v}")
            }
        }
        _ => match pf.operator.as_str() {
            "eq" => {
                let vals: Vec<&str> = pf.value.split(',').filter(|s| !s.is_empty()).collect();
                if vals.is_empty() {
                    return None;
                }
                let ph: Vec<String> = vals.into_iter().map(|v| sb.bind_str(v)).collect();
                format!("string_value IN ({})", ph.join(", "))
            }
            "neq" => {
                let vals: Vec<&str> = pf.value.split(',').filter(|s| !s.is_empty()).collect();
                if vals.is_empty() {
                    return None;
                }
                let ph: Vec<String> = vals.into_iter().map(|v| sb.bind_str(v)).collect();
                format!("COALESCE(string_value, '') NOT IN ({})", ph.join(", "))
            }
            "re" => sb.regexp("string_value", &pf.value),
            "nre" => sb.not_regexp("string_value", &pf.value),
            "dnc" => sb.not_ilike("string_value", &format!("%{}%", pf.value)),
            _ => sb.ilike("string_value", &format!("%{}%", pf.value)),
        },
    };

    if table == "session_data" {
        Some(format!(
            "EXISTS (SELECT 1 FROM session_data sd WHERE sd.website_id = {p_wid} AND sd.session_id = {ev_alias}.session_id AND sd.data_key = {p_key} AND sd.data_type = {p_dt} AND {cond})"
        ))
    } else {
        let p_s = sb.bind_dt(start);
        let p_e = sb.bind_dt(end);
        Some(format!(
            "EXISTS (SELECT 1 FROM event_data ed WHERE ed.website_id = {p_wid} AND ed.website_event_id = {ev_alias}.event_id AND ed.created_at BETWEEN {p_s} AND {p_e} AND ed.data_key = {p_key} AND ed.data_type = {p_dt} AND {cond})"
        ))
    }
}

pub fn sanitize_pg_err(err: DbError) -> String {
    err.to_string()
}
