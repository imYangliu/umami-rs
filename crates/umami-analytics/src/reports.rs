use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde_json::{Map, Value, json};
use umami_core::constants::event_type;
use umami_core::timezone::resolve_timezone;
use umami_db::{DbError, DbPools};
use uuid::Uuid;

use crate::core_stats::classify_channel;
use crate::filters::{QueryFilters, filter_db_column};
use crate::sql_exec::{SqlBuilder, query_maps, val_f64, val_i64};

fn ts_ms_of(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s)
            .map(|d| d.timestamp_millis())
            .unwrap_or(0),
        _ => 0,
    }
}

fn fmt_ts_iso(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .and_then(DateTime::<Utc>::from_timestamp_millis)
            .map(|d| json!(d.to_rfc3339_opts(SecondsFormat::Millis, true)))
            .unwrap_or(Value::Null),
        Some(Value::String(s)) => json!(s),
        _ => Value::Null,
    }
}

fn percentile_cont(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p * ((sorted.len() - 1) as f64);
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - (lo as f64);
    sorted[lo] + frac * (sorted[hi] - sorted[lo])
}

fn percentile_disc_lower(sorted: &[i64]) -> Option<i64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = (sorted.len() - 1) / 2;
    Some(sorted[idx])
}

fn wildcard_matches(pattern: &str, candidate: &str) -> bool {
    if !pattern.contains('*') {
        return candidate == pattern;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut pos = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            if !candidate.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if i == parts.len() - 1 {
            return candidate[pos..].ends_with(part);
        } else if let Some(found) = candidate[pos..].find(part) {
            pos += found + part.len();
        } else {
            return false;
        }
    }
    true
}

// =========================================================================
// FUNNELS (stats, chart, times, breakdown)
// =========================================================================

#[derive(Debug, Clone)]
pub struct FunnelStepDef {
    pub step_type: String,
    pub value: String,
    pub raw: Value,
}

pub fn parse_funnel_steps(v: &Value) -> Result<Vec<FunnelStepDef>, String> {
    let arr = v
        .as_array()
        .ok_or_else(|| "steps must be an array".to_string())?;
    if !(2..=8).contains(&arr.len()) {
        return Err("steps must contain 2 to 8 items".to_string());
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let st = item
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| "step type is required".to_string())?;
        let val = item
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| "step value is required".to_string())?;
        if st != "path" && st != "event" {
            return Err(format!("Invalid step type: {st}"));
        }
        out.push(FunnelStepDef {
            step_type: st.to_string(),
            value: val.to_string(),
            raw: item.clone(),
        });
    }
    Ok(out)
}

#[derive(Clone)]
struct FunnelEventRow {
    ts_ms: i64,
    ev_type: i32,
    url_path: String,
    event_name: String,
    dim_val: String,
}

async fn load_funnel_events(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
    breakdown_col: Option<&str>,
) -> Result<HashMap<String, Vec<FunnelEventRow>>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let need_sess = breakdown_col.is_some() || q.needs_session_join(None);
    let join_sess = if need_sess {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let dim_expr = match breakdown_col {
        Some(col) => {
            if matches!(
                col,
                "browser"
                    | "os"
                    | "device"
                    | "screen"
                    | "language"
                    | "country"
                    | "region"
                    | "city"
                    | "distinct_id"
            ) {
                format!("COALESCE(s.{col}, '')")
            } else {
                format!("COALESCE(e.{col}, '')")
            }
        }
        None => "''".to_string(),
    };
    let sql = format!(
        "SELECT e.session_id, e.created_at, e.event_type, e.url_path, COALESCE(e.event_name, '') AS event_name, \
           {dim_expr} AS dim_val \
         FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type IN (1, 2) {extra} \
         ORDER BY e.session_id ASC, e.created_at ASC, e.event_type DESC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let mut by_session: HashMap<String, Vec<FunnelEventRow>> = HashMap::new();
    for r in rows {
        let sid = r
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        by_session.entry(sid).or_default().push(FunnelEventRow {
            ts_ms: ts_ms_of(r.get("created_at")),
            ev_type: val_i64(&r, "event_type") as i32,
            url_path: r
                .get("url_path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            event_name: r
                .get("event_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            dim_val: r
                .get("dim_val")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }
    Ok(by_session)
}

fn step_matches(step: &FunnelStepDef, ev: &FunnelEventRow) -> bool {
    if step.step_type == "path" {
        ev.ev_type == event_type::PAGE_VIEW && wildcard_matches(&step.value, &ev.url_path)
    } else {
        ev.ev_type == event_type::CUSTOM_EVENT && wildcard_matches(&step.value, &ev.event_name)
    }
}

struct SessionFunnelTrace {
    dim: String,
    first_ts_ms: i64,
    /// For each step `0..steps.len()`, `Some(min_secs_from_prev, min_secs_from_start)` if reached.
    reached: Vec<Option<(i64, i64)>>,
}

fn eval_funnel_sessions(
    by_session: &HashMap<String, Vec<FunnelEventRow>>,
    steps: &[FunnelStepDef],
    window_mins: i64,
    strict: bool,
) -> Vec<SessionFunnelTrace> {
    let win_ms = window_mins.max(0) * 60_000;
    let n = steps.len();
    let mut out = Vec::new();
    for evs in by_session.values() {
        let mut level_states: Vec<Vec<(usize, i64, i64)>> = vec![Vec::new(); n]; // (ev_idx, start_ts, prev_ts)
        let mut first_ts: Option<i64> = None;
        let mut dim = String::new();
        for (idx, ev) in evs.iter().enumerate() {
            if step_matches(&steps[0], ev) {
                if first_ts.is_none() {
                    first_ts = Some(ev.ts_ms);
                    dim = ev.dim_val.clone();
                }
                level_states[0].push((idx, ev.ts_ms, ev.ts_ms));
            }
        }
        let Some(first_ts_ms) = first_ts else {
            continue;
        };
        let mut reached: Vec<Option<(i64, i64)>> = vec![None; n];
        reached[0] = Some((0, 0));

        for lvl in 1..n {
            let mut next_states = Vec::new();
            let mut best_prev: Option<i64> = None;
            let mut best_start: Option<i64> = None;
            let prev = &level_states[lvl - 1];
            if prev.is_empty() {
                break;
            }
            for (idx, ev) in evs.iter().enumerate() {
                if !step_matches(&steps[lvl], ev) {
                    continue;
                }
                let mut matched_from: Option<(i64, i64)> = None;
                for &(p_idx, start_ts, p_ts) in prev {
                    if strict {
                        if idx != p_idx + 1 {
                            continue;
                        }
                    } else if ev.ts_ms < p_ts {
                        continue;
                    }
                    if ev.ts_ms <= p_ts + win_ms {
                        matched_from = Some((start_ts, p_ts));
                        // Keep latest matching predecessor (mirrors SQL MAX(l.created_at))
                    }
                }
                if let Some((st, pt)) = matched_from {
                    let dp = ((ev.ts_ms - pt).max(0)) / 1000;
                    let ds = ((ev.ts_ms - st).max(0)) / 1000;
                    best_prev = Some(best_prev.map_or(dp, |b| b.min(dp)));
                    best_start = Some(best_start.map_or(ds, |b| b.min(ds)));
                    next_states.push((idx, st, ev.ts_ms));
                }
            }
            if !next_states.is_empty() {
                reached[lvl] = Some((best_prev.unwrap_or(0), best_start.unwrap_or(0)));
                level_states[lvl] = next_states;
            } else {
                break;
            }
        }
        out.push(SessionFunnelTrace {
            dim,
            first_ts_ms,
            reached,
        });
    }
    out
}

pub async fn get_funnel(
    db: &DbPools,
    website_id: Uuid,
    steps: &[FunnelStepDef],
    window_mins: i64,
    strict: bool,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let by_sess = load_funnel_events(db, website_id, q, None).await?;
    let traces = eval_funnel_sessions(&by_sess, steps, window_mins, strict);
    let mut counts = vec![0i64; steps.len()];
    for t in &traces {
        for (i, r) in t.reached.iter().enumerate() {
            if r.is_some() {
                counts[i] += 1;
            }
        }
    }
    let first = counts[0];
    let mut res = Vec::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        let visitors = counts[i];
        let previous = if i == 0 { 0 } else { counts[i - 1] };
        let dropped = if previous > 0 {
            (previous - visitors).max(0)
        } else {
            0
        };
        let dropoff = if previous > 0 {
            json!(1.0 - (visitors as f64) / (previous as f64))
        } else {
            Value::Null
        };
        let remaining = if first > 0 {
            json!((visitors as f64) / (first as f64))
        } else {
            Value::Null
        };
        let mut obj = step.raw.as_object().cloned().unwrap_or_default();
        obj.insert("type".into(), json!(step.step_type));
        obj.insert("value".into(), json!(step.value));
        obj.insert("visitors".into(), json!(visitors));
        obj.insert("previous".into(), json!(previous));
        obj.insert("dropped".into(), json!(dropped));
        obj.insert("dropoff".into(), if i == 0 { Value::Null } else { dropoff });
        obj.insert("remaining".into(), remaining);
        res.push(Value::Object(obj));
    }
    Ok(Value::Array(res))
}

pub async fn get_funnel_chart(
    db: &DbPools,
    website_id: Uuid,
    steps: &[FunnelStepDef],
    window_mins: i64,
    strict: bool,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let by_sess = load_funnel_events(db, website_id, q, None).await?;
    let traces = eval_funnel_sessions(&by_sess, steps, window_mins, strict);
    let tz = resolve_timezone(&q.timezone);
    let last_idx = steps.len() - 1;
    let mut buckets: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    for t in &traces {
        let b =
            umami_core::timezone::format_tz_bucket(t.first_ts_ms, q.unit, tz).unwrap_or_default();
        let entry = buckets.entry(b).or_insert((0, 0));
        entry.0 += 1;
        if t.reached[last_idx].is_some() {
            entry.1 += 1;
        }
    }
    Ok(Value::Array(
        buckets
            .into_iter()
            .map(|(t, (entered, converted))| json!({ "t": t, "entered": entered, "converted": converted }))
            .collect(),
    ))
}

pub async fn get_funnel_times(
    db: &DbPools,
    website_id: Uuid,
    steps: &[FunnelStepDef],
    window_mins: i64,
    strict: bool,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let by_sess = load_funnel_events(db, website_id, q, None).await?;
    let traces = eval_funnel_sessions(&by_sess, steps, window_mins, strict);
    let n = steps.len();
    let mut per_step: Vec<Vec<i64>> = vec![Vec::new(); n];
    let mut total_secs = Vec::new();
    for t in &traces {
        for (values, reached) in per_step.iter_mut().zip(&t.reached).skip(1) {
            if let Some((dp, _)) = reached {
                values.push(*dp);
            }
        }
        if let Some((_, ds)) = t.reached[n - 1] {
            total_secs.push(ds);
        }
    }
    total_secs.sort();
    let mut step_meds = vec![Value::Null; n];
    for i in 1..n {
        per_step[i].sort();
        step_meds[i] = match percentile_disc_lower(&per_step[i]) {
            Some(v) => json!(v),
            None => Value::Null,
        };
    }
    Ok(json!({
        "total": percentile_disc_lower(&total_secs),
        "steps": step_meds,
    }))
}

pub async fn get_funnel_breakdown(
    db: &DbPools,
    website_id: Uuid,
    steps: &[FunnelStepDef],
    window_mins: i64,
    strict: bool,
    field: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let Some(col) = filter_db_column(field) else {
        return Ok(json!([]));
    };
    let by_sess = load_funnel_events(db, website_id, q, Some(col)).await?;
    let traces = eval_funnel_sessions(&by_sess, steps, window_mins, strict);
    let mut by_dim: HashMap<String, Vec<i64>> = HashMap::new();
    for t in &traces {
        let arr = by_dim
            .entry(t.dim.clone())
            .or_insert_with(|| vec![0i64; steps.len()]);
        for (i, r) in t.reached.iter().enumerate() {
            if r.is_some() {
                arr[i] += 1;
            }
        }
    }
    let mut list: Vec<(String, Vec<i64>)> = by_dim.into_iter().collect();
    list.sort_by(|a, b| b.1[0].cmp(&a.1[0]).then_with(|| a.0.cmp(&b.0)));
    list.truncate(10);
    Ok(Value::Array(
        list.into_iter()
            .map(|(name, visitors)| json!({ "name": name, "visitors": visitors }))
            .collect(),
    ))
}

// =========================================================================
// GOALS (stats, chart, summary, breakdown)
// =========================================================================

async fn load_goal_data(
    db: &DbPools,
    website_id: Uuid,
    goal_type: &str,
    goal_value: &str,
    q: &QueryFilters,
    breakdown_col: Option<&str>,
) -> Result<(HashMap<String, (i64, String)>, HashMap<String, i64>, i64), DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let need_sess = breakdown_col.is_some() || q.needs_session_join(None);
    let join_sess = if need_sess {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let dim_expr = match breakdown_col {
        Some(col) => {
            if matches!(
                col,
                "browser"
                    | "os"
                    | "device"
                    | "screen"
                    | "language"
                    | "country"
                    | "region"
                    | "city"
                    | "distinct_id"
            ) {
                format!("COALESCE(s.{col}, '')")
            } else {
                format!("COALESCE(e.{col}, '')")
            }
        }
        None => "''".to_string(),
    };
    let sql = format!(
        "SELECT e.session_id, e.created_at, e.event_type, e.url_path, COALESCE(e.event_name, '') AS event_name, \
           {dim_expr} AS dim_val \
         FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type != {} {extra} \
         ORDER BY e.created_at ASC",
        event_type::PERFORMANCE
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let target_et = if goal_type == "path" {
        event_type::PAGE_VIEW
    } else {
        event_type::CUSTOM_EVENT
    };
    let mut visits: HashMap<String, (i64, String)> = HashMap::new(); // sid -> (first_ts, dim)
    let mut goals: HashMap<String, i64> = HashMap::new(); // sid -> first_goal_ts
    let mut completions = 0i64;
    for r in rows {
        let sid = r
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ts = ts_ms_of(r.get("created_at"));
        let et = val_i64(&r, "event_type") as i32;
        let dim = r
            .get("dim_val")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        visits
            .entry(sid.clone())
            .and_modify(|e| {
                if ts < e.0 {
                    e.0 = ts;
                }
            })
            .or_insert((ts, dim));
        if et == target_et {
            let cand = if goal_type == "path" {
                r.get("url_path").and_then(Value::as_str).unwrap_or("")
            } else {
                r.get("event_name").and_then(Value::as_str).unwrap_or("")
            };
            if wildcard_matches(goal_value, cand) {
                completions += 1;
                goals
                    .entry(sid)
                    .and_modify(|t| {
                        if ts < *t {
                            *t = ts;
                        }
                    })
                    .or_insert(ts);
            }
        }
    }
    Ok((visits, goals, completions))
}

pub async fn get_goal(
    db: &DbPools,
    website_id: Uuid,
    goal_type: &str,
    goal_value: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let (visits, goals, _) = load_goal_data(db, website_id, goal_type, goal_value, q, None).await?;
    Ok(json!({
        "num": goals.len() as i64,
        "total": visits.len() as i64,
    }))
}

pub async fn get_goal_chart(
    db: &DbPools,
    website_id: Uuid,
    goal_type: &str,
    goal_value: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let (visits, goals, _) = load_goal_data(db, website_id, goal_type, goal_value, q, None).await?;
    let tz = resolve_timezone(&q.timezone);
    let mut buckets: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    for (sid, (first_ts, _)) in visits {
        let b = umami_core::timezone::format_tz_bucket(first_ts, q.unit, tz).unwrap_or_default();
        let entry = buckets.entry(b).or_insert((0, 0));
        entry.0 += 1;
        if goals.contains_key(&sid) {
            entry.1 += 1;
        }
    }
    Ok(Value::Array(
        buckets
            .into_iter()
            .map(|(t, (entered, converted))| json!({ "t": t, "entered": entered, "converted": converted }))
            .collect(),
    ))
}

pub async fn get_goal_summary(
    db: &DbPools,
    website_id: Uuid,
    goal_type: &str,
    goal_value: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let (visits, goals, completions) =
        load_goal_data(db, website_id, goal_type, goal_value, q, None).await?;
    let mut diffs = Vec::new();
    for (sid, goal_ts) in goals {
        if let Some((start_ts, _)) = visits.get(&sid) {
            diffs.push(((goal_ts - *start_ts).max(0)) / 1000);
        }
    }
    diffs.sort();
    Ok(json!({
        "completions": completions,
        "median": percentile_disc_lower(&diffs),
    }))
}

pub async fn get_goal_breakdown(
    db: &DbPools,
    website_id: Uuid,
    goal_type: &str,
    goal_value: &str,
    field: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let Some(col) = filter_db_column(field) else {
        return Ok(json!([]));
    };
    let (visits, goals, _) =
        load_goal_data(db, website_id, goal_type, goal_value, q, Some(col)).await?;
    let mut by_dim: HashMap<String, (i64, i64)> = HashMap::new();
    for (sid, (_, dim)) in visits {
        let e = by_dim.entry(dim).or_insert((0, 0));
        e.0 += 1;
        if goals.contains_key(&sid) {
            e.1 += 1;
        }
    }
    let mut list: Vec<(String, i64, i64)> =
        by_dim.into_iter().map(|(n, (v, c))| (n, v, c)).collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list.truncate(10);
    Ok(Value::Array(
        list.into_iter()
            .map(|(name, visitors, converted)| {
                json!({ "name": name, "visitors": visitors, "converted": converted })
            })
            .collect(),
    ))
}

// =========================================================================
// RETENTION
// =========================================================================

pub async fn get_retention(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let sql = format!(
        "SELECT e.session_id, e.created_at FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} {extra}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let tz = resolve_timezone(&q.timezone);
    let mut cohort_of: HashMap<String, NaiveDate> = HashMap::new();
    let mut days_of: HashMap<String, HashSet<NaiveDate>> = HashMap::new();
    for r in rows {
        let sid = r
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ms = ts_ms_of(r.get("created_at"));
        if let Some(dt) = DateTime::<Utc>::from_timestamp_millis(ms) {
            let day = dt.with_timezone(&tz).date_naive();
            cohort_of
                .entry(sid.clone())
                .and_modify(|d| {
                    if day < *d {
                        *d = day;
                    }
                })
                .or_insert(day);
            days_of.entry(sid).or_default().insert(day);
        }
    }
    let mut cohort_size: BTreeMap<NaiveDate, i64> = BTreeMap::new();
    let mut cohort_day: BTreeMap<(NaiveDate, i64), i64> = BTreeMap::new();
    for (sid, cday) in cohort_of {
        *cohort_size.entry(cday).or_insert(0) += 1;
        if let Some(active) = days_of.get(&sid) {
            for &d in active {
                let diff = (d - cday).num_days();
                if (0..=31).contains(&diff) {
                    *cohort_day.entry((cday, diff)).or_insert(0) += 1;
                }
            }
        }
    }
    let mut out = Vec::new();
    for ((cday, day_num), ret) in cohort_day {
        let size = cohort_size.get(&cday).copied().unwrap_or(1);
        let pct = (ret as f64) * 100.0 / (size as f64);
        out.push(json!({
            "date": format!("{}T00:00:00Z", cday.format("%Y-%m-%d")),
            "day": day_num,
            "visitors": size,
            "returnVisitors": ret,
            "percentage": pct,
        }));
    }
    Ok(Value::Array(out))
}

// =========================================================================
// JOURNEYS
// =========================================================================

pub async fn get_journey(
    db: &DbPools,
    website_id: Uuid,
    steps: usize,
    start_step: Option<&str>,
    end_step: Option<&str>,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let sql = format!(
        "SELECT e.visit_id, e.created_at, \
           COALESCE(NULLIF(e.event_name, ''), e.url_path) AS ev \
         FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type != {} {extra} \
         ORDER BY e.visit_id ASC, e.created_at ASC",
        event_type::PERFORMANCE
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let mut by_visit: HashMap<String, Vec<String>> = HashMap::new();
    for r in rows {
        let vid = r
            .get("visit_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ev = r
            .get("ev")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let list = by_visit.entry(vid).or_default();
        if list.len() < steps {
            list.push(ev);
        }
    }
    let mut seq_counts: HashMap<Vec<Option<String>>, i64> = HashMap::new();
    for mut seq in by_visit.into_values() {
        if let Some(ss) = start_step
            && seq.first().map(String::as_str) != Some(ss)
        {
            continue;
        }
        if let Some(es) = end_step
            && seq.last().map(String::as_str) != Some(es)
        {
            continue;
        }
        seq.truncate(steps);
        let mut padded: Vec<Option<String>> = seq.into_iter().map(Some).collect();
        while padded.len() < steps {
            padded.push(None);
        }
        *seq_counts.entry(padded).or_insert(0) += 1;
    }
    let mut list: Vec<(Vec<Option<String>>, i64)> = seq_counts.into_iter().collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.1));
    list.truncate(100);
    let out: Vec<Value> = list
        .into_iter()
        .map(|(padded, count)| {
            // Mirror upstream combineSequentialDuplicates (including trailing nulls if any)
            let mut items: Vec<Value> = Vec::new();
            for v in padded {
                let nv = match v {
                    Some(s) => Value::String(s),
                    None => Value::Null,
                };
                if items.last() != Some(&nv) {
                    items.push(nv);
                }
            }
            json!({ "items": items, "count": count })
        })
        .collect();
    Ok(Value::Array(out))
}

// =========================================================================
// ATTRIBUTION
// =========================================================================

pub async fn get_attribution(
    db: &DbPools,
    website_id: Uuid,
    model: &str,
    step_type: &str,
    step_val: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let ev_type = if step_type == "path" {
        event_type::PAGE_VIEW
    } else {
        event_type::CUSTOM_EVENT
    };
    let col = if step_type == "path" {
        "e.url_path"
    } else {
        "e.event_name"
    };
    let p_step = sb.bind_str(step_val);

    let tsql = format!(
        "SELECT e.session_id, e.visit_id, e.created_at FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type = {ev_type} AND {col} = {p_step} {extra}"
    );
    let conv_rows = query_maps(db, &tsql, &sb.args).await?;
    let total_pageviews = conv_rows.len() as i64;
    let mut total_visits = HashSet::new();
    let mut conv_max_dt: HashMap<String, i64> = HashMap::new();
    for r in &conv_rows {
        let sid = r
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let vid = r
            .get("visit_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ms = ts_ms_of(r.get("created_at"));
        total_visits.insert(vid);
        conv_max_dt
            .entry(sid)
            .and_modify(|m| {
                if ms > *m {
                    *m = ms;
                }
            })
            .or_insert(ms);
    }
    let total_visitors = conv_max_dt.len() as i64;
    let empty = json!({
        "referrer": [],
        "paidAds": [],
        "utm_source": [],
        "utm_medium": [],
        "utm_campaign": [],
        "utm_content": [],
        "utm_term": [],
        "total": {
            "pageviews": total_pageviews,
            "visitors": total_visitors,
            "visits": total_visits.len() as i64,
        },
    });
    if conv_max_dt.is_empty() {
        return Ok(empty);
    }

    let mut sb2 = SqlBuilder::new(db.kind());
    let p_w2 = sb2.bind_uuid(website_id);
    let p_s2 = sb2.bind_dt(q.start_date);
    let p_e2 = sb2.bind_dt(q.end_date);
    let sql2 = format!(
        "SELECT session_id, created_at, COALESCE(hostname, '') AS hostname, \
           COALESCE(referrer_domain, '') AS referrer_domain, \
           COALESCE(gclid, '') AS gclid, COALESCE(fbclid, '') AS fbclid, \
           COALESCE(msclkid, '') AS msclkid, COALESCE(ttclid, '') AS ttclid, \
           COALESCE(li_fat_id, '') AS li_fat_id, COALESCE(twclid, '') AS twclid, \
           COALESCE(utm_source, '') AS utm_source, COALESCE(utm_medium, '') AS utm_medium, \
           COALESCE(utm_campaign, '') AS utm_campaign, COALESCE(utm_content, '') AS utm_content, \
           COALESCE(utm_term, '') AS utm_term \
         FROM website_event \
         WHERE website_id = {p_w2} AND created_at BETWEEN {p_s2} AND {p_e2}"
    );
    let all_rows = query_maps(db, &sql2, &sb2.args).await?;

    // Find attributed timestamp per converting session
    let mut target_ts: HashMap<String, i64> = HashMap::new();
    for r in &all_rows {
        let sid = r.get("session_id").and_then(Value::as_str).unwrap_or("");
        let Some(&max_dt) = conv_max_dt.get(sid) else {
            continue;
        };
        let ms = ts_ms_of(r.get("created_at"));
        if model == "first-click" {
            target_ts
                .entry(sid.to_string())
                .and_modify(|t| {
                    if ms < *t {
                        *t = ms;
                    }
                })
                .or_insert(ms);
        } else if ms < max_dt {
            target_ts
                .entry(sid.to_string())
                .and_modify(|t| {
                    if ms > *t {
                        *t = ms;
                    }
                })
                .or_insert(ms);
        }
    }

    let mut referrer: HashMap<String, HashSet<String>> = HashMap::new();
    let mut paid_ads: HashMap<String, HashSet<String>> = HashMap::new();
    let mut utm_source: HashMap<String, HashSet<String>> = HashMap::new();
    let mut utm_medium: HashMap<String, HashSet<String>> = HashMap::new();
    let mut utm_campaign: HashMap<String, HashSet<String>> = HashMap::new();
    let mut utm_content: HashMap<String, HashSet<String>> = HashMap::new();
    let mut utm_term: HashMap<String, HashSet<String>> = HashMap::new();

    for r in &all_rows {
        let sid = r.get("session_id").and_then(Value::as_str).unwrap_or("");
        let Some(&t_ts) = target_ts.get(sid) else {
            continue;
        };
        if ts_ms_of(r.get("created_at")) != t_ts {
            continue;
        }
        let rd = r
            .get("referrer_domain")
            .and_then(Value::as_str)
            .unwrap_or("");
        let hn = r.get("hostname").and_then(Value::as_str).unwrap_or("");
        let hn_clean = hn.strip_prefix("www.").unwrap_or(hn);
        if !rd.is_empty() && rd != hn_clean {
            referrer
                .entry(rd.to_string())
                .or_default()
                .insert(sid.to_string());
        }
        let ad = if !r
            .get("gclid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            "Google Ads"
        } else if !r
            .get("fbclid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            "Facebook / Meta"
        } else if !r
            .get("msclkid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            "Microsoft Ads"
        } else if !r
            .get("ttclid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            "TikTok Ads"
        } else if !r
            .get("li_fat_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            "LinkedIn Ads"
        } else if !r
            .get("twclid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .is_empty()
        {
            "Twitter Ads (X)"
        } else {
            ""
        };
        if !ad.is_empty() {
            paid_ads
                .entry(ad.to_string())
                .or_default()
                .insert(sid.to_string());
        }
        for (k, map) in [
            ("utm_source", &mut utm_source),
            ("utm_medium", &mut utm_medium),
            ("utm_campaign", &mut utm_campaign),
            ("utm_content", &mut utm_content),
            ("utm_term", &mut utm_term),
        ] {
            let v = r.get(k).and_then(Value::as_str).unwrap_or("");
            if !v.is_empty() {
                map.entry(v.to_string())
                    .or_default()
                    .insert(sid.to_string());
            }
        }
    }

    let to_arr = |m: HashMap<String, HashSet<String>>| -> Value {
        let mut v: Vec<(String, i64)> = m.into_iter().map(|(k, s)| (k, s.len() as i64)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.truncate(20);
        Value::Array(
            v.into_iter()
                .map(|(name, value)| json!({ "name": name, "value": value }))
                .collect(),
        )
    };

    Ok(json!({
        "referrer": to_arr(referrer),
        "paidAds": to_arr(paid_ads),
        "utm_source": to_arr(utm_source),
        "utm_medium": to_arr(utm_medium),
        "utm_campaign": to_arr(utm_campaign),
        "utm_content": to_arr(utm_content),
        "utm_term": to_arr(utm_term),
        "total": {
            "pageviews": total_pageviews,
            "visitors": total_visitors,
            "visits": total_visits.len() as i64,
        },
    }))
}

// =========================================================================
// UTM
// =========================================================================

pub async fn get_utm_column(
    db: &DbPools,
    website_id: Uuid,
    column: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let sql = format!(
        "SELECT e.{column} AS utm, COUNT(*) AS views \
         FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type = 1 AND COALESCE(e.{column}, '') != '' {extra} \
         GROUP BY 1 ORDER BY 2 DESC, 1 ASC LIMIT 50"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(Value::Array(
        rows.into_iter()
            .map(|r| json!({ "utm": r.get("utm").cloned().unwrap_or(Value::Null), "views": val_i64(&r, "views") }))
            .collect(),
    ))
}

// =========================================================================
// REVENUE (chart, metrics, sessions, stats)
// =========================================================================

pub async fn get_revenue_chart(
    db: &DbPools,
    website_id: Uuid,
    currency: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let bucket = sb.date_bucket("r.created_at", q.unit.as_pg_str(), &q.timezone);
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_cur = sb.bind_str(currency.to_ascii_uppercase());
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let sql = format!(
        "WITH filtered_sessions AS ( \
           SELECT DISTINCT e.website_id, e.session_id FROM website_event e {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_type != {} {extra} \
         ) \
         SELECT r.event_name AS x, {bucket} AS t, \
           COALESCE(SUM(r.revenue), 0) AS y, \
           SUM(CASE WHEN r.revenue > 0 THEN 1 ELSE 0 END) AS count \
         FROM revenue r \
         INNER JOIN filtered_sessions fs ON fs.website_id = r.website_id AND fs.session_id = r.session_id \
         WHERE r.website_id = {p_wid} AND r.created_at BETWEEN {p_s} AND {p_e} \
           AND UPPER(r.currency) = {p_cur} \
         GROUP BY 1, 2 ORDER BY 2 ASC",
        event_type::PERFORMANCE
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let chart: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "x": r.get("x").cloned().unwrap_or(Value::Null),
                "t": r.get("t").cloned().unwrap_or(Value::Null),
                "y": val_f64(&r, "y"),
                "count": val_i64(&r, "count"),
            })
        })
        .collect();
    Ok(json!({ "chart": chart }))
}

pub async fn get_revenue_stats(
    db: &DbPools,
    website_id: Uuid,
    currency: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_cur = sb.bind_str(currency.to_ascii_uppercase());
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let sql = format!(
        "WITH filtered_sessions AS ( \
           SELECT DISTINCT e.website_id, e.session_id FROM website_event e {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_type != {} {extra} \
         ) \
         SELECT COALESCE(SUM(r.revenue), 0) AS sum, \
           SUM(CASE WHEN r.revenue > 0 THEN 1 ELSE 0 END) AS count, \
           COUNT(DISTINCT r.session_id) AS unique_count, \
           (SELECT COUNT(*) FROM filtered_sessions) AS total_sessions \
         FROM revenue r \
         INNER JOIN filtered_sessions fs ON fs.website_id = r.website_id AND fs.session_id = r.session_id \
         WHERE r.website_id = {p_wid} AND r.created_at BETWEEN {p_s} AND {p_e} \
           AND UPPER(r.currency) = {p_cur}",
        event_type::PERFORMANCE
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let r = rows.first();
    let sum = r.map(|m| val_f64(m, "sum")).unwrap_or(0.0);
    let count = r.map(|m| val_i64(m, "count")).unwrap_or(0);
    let unique_count = r.map(|m| val_i64(m, "unique_count")).unwrap_or(0);
    let total_sessions = r.map(|m| val_i64(m, "total_sessions")).unwrap_or(0);
    let average = if count > 0 { sum / (count as f64) } else { 0.0 };
    let arpu = if total_sessions > 0 {
        sum / (total_sessions as f64)
    } else {
        0.0
    };
    Ok(json!({
        "sum": sum,
        "count": count,
        "average": average,
        "unique_count": unique_count,
        "total_sessions": total_sessions,
        "arpu": arpu,
    }))
}

pub async fn get_revenue_metrics(
    db: &DbPools,
    website_id: Uuid,
    currency: &str,
    mtype: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_cur = sb.bind_str(currency.to_ascii_uppercase());
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let filtered_cte = format!(
        "WITH filtered_sessions AS ( \
           SELECT DISTINCT e.website_id, e.session_id FROM website_event e {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_type != {} {extra} \
         ), \
         session_rev AS ( \
           SELECT r.website_id, r.session_id, SUM(r.revenue) AS value \
           FROM revenue r \
           INNER JOIN filtered_sessions fs ON fs.website_id = r.website_id AND fs.session_id = r.session_id \
           WHERE r.website_id = {p_wid} AND r.created_at BETWEEN {p_s} AND {p_e} \
             AND UPPER(r.currency) = {p_cur} \
           GROUP BY r.website_id, r.session_id \
         )",
        event_type::PERFORMANCE
    );

    if mtype == "country" {
        let sql = format!(
            "{filtered_cte} SELECT s.country AS name, SUM(sr.value) AS value \
             FROM session_rev sr INNER JOIN session s ON s.website_id = sr.website_id AND s.session_id = sr.session_id \
             GROUP BY s.country ORDER BY value DESC"
        );
        let rows = query_maps(db, &sql, &sb.args).await?;
        return Ok(Value::Array(
            rows.into_iter()
                .map(|r| json!({ "name": r.get("name").cloned().unwrap_or(Value::Null), "value": val_f64(&r, "value") }))
                .collect(),
        ));
    }

    if mtype == "region" {
        let sql = format!(
            "{filtered_cte} SELECT s.country, s.region AS name, SUM(sr.value) AS value \
             FROM session_rev sr INNER JOIN session s ON s.website_id = sr.website_id AND s.session_id = sr.session_id \
             GROUP BY s.country, s.region ORDER BY value DESC"
        );
        let rows = query_maps(db, &sql, &sb.args).await?;
        return Ok(Value::Array(
            rows.into_iter()
                .map(|r| {
                    json!({
                        "country": r.get("country").cloned().unwrap_or(Value::Null),
                        "name": r.get("name").cloned().unwrap_or(Value::Null),
                        "value": val_f64(&r, "value"),
                    })
                })
                .collect(),
        ));
    }

    // referrer or channel: credit each session's first event in range (matches PG distinct on created_at)
    let sql = format!(
        "{filtered_cte} SELECT sr.session_id, sr.value, e.referrer_domain, e.url_query, \
           e.utm_medium, e.utm_source, e.hostname, e.created_at \
         FROM session_rev sr \
         INNER JOIN website_event e ON e.website_id = sr.website_id AND e.session_id = sr.session_id \
           AND e.created_at BETWEEN {p_s} AND {p_e} \
         ORDER BY sr.session_id ASC, e.created_at ASC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut agg: HashMap<Option<String>, f64> = HashMap::new();
    for r in rows {
        let sid = r
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !seen.insert(sid) {
            continue;
        }
        let val = val_f64(&r, "value");
        let key = if mtype == "referrer" {
            r.get("referrer_domain")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
        } else {
            let ch = classify_channel(
                r.get("referrer_domain")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                r.get("url_query").and_then(Value::as_str).unwrap_or(""),
                r.get("utm_medium").and_then(Value::as_str).unwrap_or(""),
                r.get("utm_source").and_then(Value::as_str).unwrap_or(""),
                r.get("hostname").and_then(Value::as_str).unwrap_or(""),
            );
            Some(ch.to_string())
        };
        *agg.entry(key).or_insert(0.0) += val;
    }
    let mut list: Vec<(Option<String>, f64)> = agg.into_iter().collect();
    list.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(Value::Array(
        list.into_iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect(),
    ))
}

pub async fn get_revenue_sessions(
    db: &DbPools,
    website_id: Uuid,
    currency: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_cur = sb.bind_str(currency.to_ascii_uppercase());
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let search_cond = if let Some(ref srch) = q.search {
        let a = sb.ilike("s.browser", &format!("%{srch}%"));
        let b = sb.ilike("s.os", &format!("%{srch}%"));
        let c = sb.ilike("s.device", &format!("%{srch}%"));
        let d = sb.ilike("s.city", &format!("%{srch}%"));
        format!("AND ({a} OR {b} OR {c} OR {d})")
    } else {
        String::new()
    };
    let rev_sub = format!(
        "INNER JOIN (SELECT DISTINCT session_id FROM revenue \
           WHERE website_id = {p_wid} AND created_at BETWEEN {p_s} AND {p_e} \
             AND UPPER(currency) = {p_cur}) rev ON rev.session_id = e.session_id"
    );
    let csql = format!(
        "SELECT COUNT(DISTINCT s.session_id) AS cnt \
         FROM website_event e \
         INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         {rev_sub} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type != {} {extra} {search_cond}",
        event_type::PERFORMANCE
    );
    let count = query_maps(db, &csql, &sb.args)
        .await?
        .first()
        .map(|r| val_i64(r, "cnt"))
        .unwrap_or(0);
    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(q.page_size));
    let p_off = sb.bind_i64(umami_db::crud_util::page_offset(q.page, q.page_size));
    let sql = format!(
        "SELECT s.session_id AS id, s.website_id AS \"websiteId\", MAX(e.hostname) AS hostname, \
           s.browser, s.os, s.device, s.screen, s.language, s.country, s.region, s.city, \
           MIN(e.created_at) AS \"firstAt\", MAX(e.created_at) AS \"lastAt\", \
           COUNT(DISTINCT e.visit_id) AS visits, \
           SUM(CASE WHEN e.event_type = 1 THEN 1 ELSE 0 END) AS views, \
           SUM(CASE WHEN e.event_type = 2 THEN 1 ELSE 0 END) AS events, \
           MAX(e.created_at) AS \"createdAt\" \
         FROM website_event e \
         INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         {rev_sub} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type != {} {extra} {search_cond} \
         GROUP BY s.session_id, s.website_id, s.browser, s.os, s.device, s.screen, s.language, s.country, s.region, s.city \
         ORDER BY MAX(e.created_at) DESC \
         LIMIT {p_lim} OFFSET {p_off}",
        event_type::PERFORMANCE
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|mut r| {
            let fa = fmt_ts_iso(r.get("firstAt"));
            let la = fmt_ts_iso(r.get("lastAt"));
            let ca = fmt_ts_iso(r.get("createdAt"));
            r.insert("firstAt".into(), fa);
            r.insert("lastAt".into(), la);
            r.insert("createdAt".into(), ca);
            r.insert("visits".into(), json!(val_i64(&r, "visits")));
            r.insert("views".into(), json!(val_i64(&r, "views")));
            r.insert("events".into(), json!(val_i64(&r, "events")));
            Value::Object(r)
        })
        .collect();
    Ok(json!({
        "data": data,
        "count": count,
        "page": q.page,
        "pageSize": q.page_size,
    }))
}

// =========================================================================
// PERFORMANCE (stats, chart, metrics)
// =========================================================================

fn vitals_triple(vals: &mut [f64]) -> Value {
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    json!({
        "p50": percentile_cont(vals, 0.5),
        "p75": percentile_cont(vals, 0.75),
        "p95": percentile_cont(vals, 0.95),
    })
}

async fn load_perf_rows(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let bucket = sb.date_bucket("e.created_at", q.unit.as_pg_str(), &q.timezone);
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let sql = format!(
        "SELECT {bucket} AS t, e.url_path, e.page_title, s.device, s.browser, \
           e.lcp, e.inp, e.cls, e.fcp, e.ttfb \
         FROM website_event e \
         INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type = {} {extra}",
        event_type::PERFORMANCE
    );
    query_maps(db, &sql, &sb.args).await
}

fn opt_f64(m: &Map<String, Value>, k: &str) -> Option<f64> {
    match m.get(k) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.parse::<f64>().ok(),
        _ => None,
    }
}

pub async fn get_performance_stats(
    db: &DbPools,
    website_id: Uuid,
    metric: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let rows = load_perf_rows(db, website_id, q).await?;
    let mut lcp = Vec::new();
    let mut inp = Vec::new();
    let mut cls = Vec::new();
    let mut fcp = Vec::new();
    let mut ttfb = Vec::new();
    let mut count = 0i64;
    for r in &rows {
        if let Some(v) = opt_f64(r, "lcp") {
            lcp.push(v);
        }
        if let Some(v) = opt_f64(r, "inp") {
            inp.push(v);
        }
        if let Some(v) = opt_f64(r, "cls") {
            cls.push(v);
        }
        if let Some(v) = opt_f64(r, "fcp") {
            fcp.push(v);
        }
        if let Some(v) = opt_f64(r, "ttfb") {
            ttfb.push(v);
        }
        if opt_f64(r, metric).is_some() {
            count += 1;
        }
    }
    Ok(json!({
        "lcp": vitals_triple(&mut lcp),
        "inp": vitals_triple(&mut inp),
        "cls": vitals_triple(&mut cls),
        "fcp": vitals_triple(&mut fcp),
        "ttfb": vitals_triple(&mut ttfb),
        "count": count,
    }))
}

pub async fn get_performance_chart(
    db: &DbPools,
    website_id: Uuid,
    metric: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let rows = load_perf_rows(db, website_id, q).await?;
    let mut buckets: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for r in &rows {
        let t = r.get("t").and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(v) = opt_f64(r, metric) {
            buckets.entry(t).or_default().push(v);
        }
    }
    let chart: Vec<Value> = buckets
        .into_iter()
        .map(|(t, mut vals)| {
            vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            json!({
                "t": t,
                "p50": percentile_cont(&vals, 0.5),
                "p75": percentile_cont(&vals, 0.75),
                "p95": percentile_cont(&vals, 0.95),
            })
        })
        .collect();
    Ok(json!({ "chart": chart }))
}

pub async fn get_performance_metrics(
    db: &DbPools,
    website_id: Uuid,
    metric: &str,
    col_key: &str, // "url_path" | "page_title" | "device" | "browser"
    limit: Option<usize>,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let rows = load_perf_rows(db, website_id, q).await?;
    let mut groups: HashMap<Option<String>, Vec<f64>> = HashMap::new();
    for r in &rows {
        let name = r.get(col_key).and_then(Value::as_str).map(String::from);
        let entry = groups.entry(name).or_default();
        if let Some(v) = opt_f64(r, metric) {
            entry.push(v);
        }
    }
    let mut list: Vec<(Option<String>, f64, f64, f64, i64)> = groups
        .into_iter()
        .map(|(name, mut vals)| {
            let cnt = vals.len() as i64;
            vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            (
                name,
                percentile_cont(&vals, 0.5),
                percentile_cont(&vals, 0.75),
                percentile_cont(&vals, 0.95),
                cnt,
            )
        })
        .collect();
    list.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    if let Some(lim) = limit {
        list.truncate(lim);
    }
    Ok(Value::Array(
        list.into_iter()
            .map(|(name, p50, p75, p95, count)| {
                json!({ "name": name, "p50": p50, "p75": p75, "p95": p95, "count": count })
            })
            .collect(),
    ))
}

// =========================================================================
// HEATMAPS
// =========================================================================

pub async fn get_heatmap(
    db: &DbPools,
    website_id: Uuid,
    url_path: Option<&str>,
    mode: &str,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let ev_type = if mode == "scroll" { 2i32 } else { 1i32 };
    let p_et = sb.bind_i32(ev_type);
    let not_null = if mode == "click" {
        "AND x IS NOT NULL AND y IS NOT NULL AND page_x IS NOT NULL AND page_y IS NOT NULL AND page_w IS NOT NULL AND page_h IS NOT NULL AND viewport_w IS NOT NULL AND viewport_h IS NOT NULL"
    } else {
        "AND scroll_pct IS NOT NULL AND page_w IS NOT NULL AND page_h IS NOT NULL AND viewport_w IS NOT NULL AND viewport_h IS NOT NULL"
    };
    let pages_sql = format!(
        "SELECT url_path AS \"urlPath\", COUNT(*) AS count, COUNT(DISTINCT visit_id) AS sessions \
         FROM heatmap_event \
         WHERE website_id = {p_wid} AND event_type = {p_et} AND created_at BETWEEN {p_s} AND {p_e} {not_null} \
         GROUP BY url_path ORDER BY sessions DESC, count DESC LIMIT 100"
    );
    let page_rows = query_maps(db, &pages_sql, &sb.args).await?;
    let pages: Vec<Value> = page_rows
        .into_iter()
        .map(|r| {
            json!({
                "urlPath": r.get("urlPath").cloned().unwrap_or(Value::Null),
                "count": val_i64(&r, "count"),
                "sessions": val_i64(&r, "sessions"),
            })
        })
        .collect();

    let empty_scroll = json!({
        "buckets": [],
        "totalSessions": 0,
        "pageW": null,
        "pageH": null,
        "viewportW": null,
        "viewportH": null,
    });

    let Some(up) = url_path.filter(|s| !s.is_empty()) else {
        return Ok(json!({
            "mode": mode,
            "pages": pages,
            "points": [],
            "snapshot": null,
            "scroll": empty_scroll,
        }));
    };

    let mut sb2 = SqlBuilder::new(db.kind());
    let pw2 = sb2.bind_uuid(website_id);
    let ps2 = sb2.bind_dt(q.start_date);
    let pe2 = sb2.bind_dt(q.end_date);
    let pet2 = sb2.bind_i32(ev_type);
    let pup2 = sb2.bind_str(up);

    if mode == "scroll" {
        let sql = format!(
            "SELECT visit_id, scroll_pct, page_w, page_h, viewport_w, viewport_h \
             FROM heatmap_event \
             WHERE website_id = {pw2} AND event_type = {pet2} AND url_path = {pup2} \
               AND created_at BETWEEN {ps2} AND {pe2} {not_null}"
        );
        let rows = query_maps(db, &sql, &sb2.args).await?;
        let mut by_visit: HashMap<String, (i64, i64, i64, i64, i64)> = HashMap::new();
        for r in rows {
            let vid = r
                .get("visit_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let pct = val_i64(&r, "scroll_pct");
            let pw = val_i64(&r, "page_w");
            let ph = val_i64(&r, "page_h");
            let vw = val_i64(&r, "viewport_w");
            let vh = val_i64(&r, "viewport_h");
            by_visit
                .entry(vid)
                .and_modify(|e| {
                    if pct > e.0 {
                        e.0 = pct;
                    }
                })
                .or_insert((pct, pw, ph, vw, vh));
        }
        let mut bucket_map: BTreeMap<(i64, i64, i64, i64, i64), i64> = BTreeMap::new();
        for (pct, pw, ph, vw, vh) in by_visit.values() {
            let depth = (pct / 10) * 10;
            *bucket_map.entry((depth, *pw, *ph, *vw, *vh)).or_insert(0) += 1;
        }
        let total_sessions: i64 = bucket_map.values().sum();
        let buckets: Vec<Value> = bucket_map
            .into_iter()
            .map(|((depth, pw, ph, vw, vh), sessions)| {
                json!({
                    "depth": depth,
                    "sessions": sessions,
                    "pageW": pw,
                    "pageH": ph,
                    "viewportW": vw,
                    "viewportH": vh,
                })
            })
            .collect();
        return Ok(json!({
            "mode": "scroll",
            "pages": pages,
            "points": [],
            "snapshot": null,
            "scroll": {
                "buckets": buckets,
                "totalSessions": total_sessions,
                "pageW": null,
                "pageH": null,
                "viewportW": null,
                "viewportH": null,
            },
        }));
    }

    let sql = format!(
        "SELECT x, y, page_x AS \"pageX\", page_y AS \"pageY\", page_w AS \"pageW\", page_h AS \"pageH\", \
           viewport_w AS \"viewportW\", viewport_h AS \"viewportH\", COUNT(*) AS count \
         FROM heatmap_event \
         WHERE website_id = {pw2} AND event_type = {pet2} AND url_path = {pup2} \
           AND created_at BETWEEN {ps2} AND {pe2} {not_null} \
         GROUP BY x, y, page_x, page_y, page_w, page_h, viewport_w, viewport_h \
         ORDER BY count DESC LIMIT 5000"
    );
    let points_rows = query_maps(db, &sql, &sb2.args).await?;
    let points: Vec<Value> = points_rows
        .into_iter()
        .map(|r| {
            json!({
                "x": val_f64(&r, "x"),
                "y": val_f64(&r, "y"),
                "pageX": val_f64(&r, "pageX"),
                "pageY": val_f64(&r, "pageY"),
                "pageW": val_i64(&r, "pageW"),
                "pageH": val_i64(&r, "pageH"),
                "viewportW": val_i64(&r, "viewportW"),
                "viewportH": val_i64(&r, "viewportH"),
                "count": val_i64(&r, "count"),
            })
        })
        .collect();

    Ok(json!({
        "mode": "click",
        "pages": pages,
        "points": points,
        "snapshot": null,
        "scroll": empty_scroll,
    }))
}
