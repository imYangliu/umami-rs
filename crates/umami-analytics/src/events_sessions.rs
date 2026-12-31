use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value, json};
use umami_core::constants::{data_type, event_type};
use umami_core::timezone::resolve_timezone;
use umami_db::{DbError, DbPools};
use uuid::Uuid;

use crate::filters::{PropertyFilter, QueryFilters, build_prop_exists};
use crate::sql_exec::{SqlBuilder, query_maps, val_f64, val_i64};

fn paged(data: Vec<Value>, count: i64, q: &QueryFilters) -> Value {
    json!({
        "data": data,
        "count": count,
        "page": q.page,
        "pageSize": q.page_size,
    })
}

fn format_ts_val(v: Option<&Value>) -> Value {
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

fn format_ts_secs_tz(v: Option<&Value>, timezone: &str) -> String {
    let tz = resolve_timezone(timezone);
    let dt_opt = match v {
        Some(Value::Number(n)) => n.as_i64().and_then(DateTime::<Utc>::from_timestamp_millis),
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.with_timezone(&Utc)),
        _ => None,
    };
    match dt_opt {
        Some(dt) => dt
            .with_timezone(&tz)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string(),
        None => String::new(),
    }
}

fn compute_median(nums: &mut [f64]) -> f64 {
    if nums.is_empty() {
        return 0.0;
    }
    nums.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = nums.len() / 2;
    if nums.len() % 2 == 1 {
        nums[mid]
    } else {
        (nums[mid - 1] + nums[mid]) / 2.0
    }
}

fn fmt_num_clean(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn format_prop_value_str(row: &Map<String, Value>, timezone: &str) -> String {
    let dt = val_i64(row, "data_type") as i32;
    match dt {
        data_type::STRING | data_type::BOOLEAN | data_type::ARRAY => row
            .get("string_value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        data_type::NUMBER => {
            if let Some(v) = row.get("number_value")
                && !v.is_null()
            {
                return fmt_num_clean(val_f64(row, "number_value"));
            }
            row.get("string_value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        }
        data_type::DATE => format_ts_secs_tz(row.get("date_value"), timezone),
        _ => String::new(),
    }
}

// ---- Events ----

pub async fn get_website_events(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let search_cond = if let Some(ref s) = q.search {
        let a = sb.ilike("e.url_path", &format!("%{s}%"));
        let b = sb.ilike("e.event_name", &format!("%{s}%"));
        let c = sb.ilike("e.page_title", &format!("%{s}%"));
        format!("AND ({a} OR {b} OR {c})")
    } else {
        String::new()
    };

    let csql = format!(
        "SELECT COUNT(*) AS cnt FROM website_event e \
         INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} AND e.event_type != 5 \
         {extra} {search_cond}"
    );
    let count = query_maps(db, &csql, &sb.args)
        .await?
        .first()
        .map(|r| val_i64(r, "cnt"))
        .unwrap_or(0);

    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(q.page_size));
    let p_off = sb.bind_i64(umami_db::crud_util::page_offset(q.page, q.page_size));
    let sql = format!(
        "SELECT e.event_id AS id, e.website_id AS \"websiteId\", e.session_id AS \"sessionId\", \
           e.created_at AS \"createdAt\", e.hostname, e.url_path AS \"urlPath\", e.url_query AS \"urlQuery\", \
           e.referrer_path AS \"referrerPath\", e.referrer_query AS \"referrerQuery\", e.referrer_domain AS \"referrerDomain\", \
           e.page_title AS \"pageTitle\", e.event_type AS \"eventType\", e.event_name AS \"eventName\", \
           e.tag, e.visit_id AS \"visitId\", \
           s.country, s.browser, s.os, s.device, \
           (SELECT COUNT(*) FROM event_data ed WHERE ed.website_event_id = e.event_id) AS \"hasData\" \
         FROM website_event e \
         INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} AND e.event_type != 5 \
         {extra} {search_cond} \
         ORDER BY e.created_at DESC, e.event_id DESC LIMIT {p_lim} OFFSET {p_off}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let data = rows
        .into_iter()
        .map(|mut r| {
            let hd = val_i64(&r, "hasData") > 0;
            r.insert("hasData".into(), json!(hd));
            let ca = format_ts_val(r.get("createdAt"));
            r.insert("createdAt".into(), ca);
            Value::Object(r)
        })
        .collect();
    Ok(paged(data, count, q))
}

pub async fn get_website_event_stats(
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
        "SELECT COUNT(*) AS events, COUNT(DISTINCT e.session_id) AS visitors, \
           COUNT(DISTINCT e.visit_id) AS visits, \
           COUNT(DISTINCT e.event_name) AS \"uniqueEvents\" \
         FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type = 2 {extra}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let r = rows.first();
    Ok(json!({
        "events": r.map(|m| val_i64(m, "events")).unwrap_or(0),
        "visitors": r.map(|m| val_i64(m, "visitors")).unwrap_or(0),
        "visits": r.map(|m| val_i64(m, "visits")).unwrap_or(0),
        "uniqueEvents": r.map(|m| val_i64(m, "uniqueEvents")).unwrap_or(0),
    }))
}

pub async fn get_event_series(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
    limit: Option<u64>,
) -> Result<Vec<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let bucket = sb.date_bucket("e.created_at", q.unit.as_pg_str(), &q.timezone);
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let limit_sub = if let Some(lim) = limit {
        let pw2 = sb.bind_uuid(website_id);
        let ps2 = sb.bind_dt(q.start_date);
        let pe2 = sb.bind_dt(q.end_date);
        let plim = sb.bind_i64(lim as i64);
        format!(
            "AND e.event_name IN ( \
               SELECT event_name FROM website_event \
               WHERE website_id = {pw2} AND created_at BETWEEN {ps2} AND {pe2} AND event_type = 2 \
               GROUP BY event_name ORDER BY COUNT(*) DESC LIMIT {plim} \
             )"
        )
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT e.event_name AS x, {bucket} AS t, COUNT(*) AS y \
         FROM website_event e {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type = 2 {extra} {limit_sub} \
         GROUP BY 1, 2 ORDER BY 2 ASC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "x": r.get("x").cloned().unwrap_or(Value::Null),
                "t": r.get("t").cloned().unwrap_or(Value::Null),
                "y": val_i64(&r, "y"),
            })
        })
        .collect())
}

// ---- Event Data ----

/// Paged list of events grouped with `eventProperties: [...]` matching `GET /api/websites/{id}/event-data`.
pub async fn get_event_data_paged(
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

    let csql = format!(
        "SELECT COUNT(DISTINCT e.event_id) AS cnt \
         FROM website_event e \
         INNER JOIN event_data ed ON ed.website_event_id = e.event_id \
           AND ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
         {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} {extra}"
    );
    let count = query_maps(db, &csql, &sb.args)
        .await?
        .first()
        .map(|r| val_i64(r, "cnt"))
        .unwrap_or(0);

    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(q.page_size));
    let p_off = sb.bind_i64(umami_db::crud_util::page_offset(q.page, q.page_size));
    let sql = format!(
        "WITH paged_events AS ( \
           SELECT e.event_id, MAX(e.created_at) AS max_ca \
           FROM website_event e \
           INNER JOIN event_data ed ON ed.website_event_id = e.event_id \
             AND ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
           {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} {extra} \
           GROUP BY e.event_id \
           ORDER BY MAX(e.created_at) DESC \
           LIMIT {p_lim} OFFSET {p_off} \
         ) \
         SELECT ed.website_id AS \"websiteId\", ed.website_event_id AS \"eventId\", \
           e.event_name AS \"eventName\", ed.data_key AS \"dataKey\", \
           ed.string_value AS \"stringValue\", ed.number_value AS \"numberValue\", \
           ed.date_value AS \"dateValue\", ed.data_type AS \"dataType\", \
           ed.created_at AS \"createdAt\" \
         FROM event_data ed \
         INNER JOIN website_event e ON e.event_id = ed.website_event_id AND e.website_id = {p_wid} \
         INNER JOIN paged_events pe ON pe.event_id = ed.website_event_id \
         WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
         ORDER BY pe.max_ca DESC, ed.data_key ASC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, (String, String, Vec<Value>)> = HashMap::new();
    for r in rows {
        let eid = r
            .get("eventId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let wid = r
            .get("websiteId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let en = r
            .get("eventName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let entry = groups.entry(eid.clone()).or_insert_with(|| {
            order.push(eid.clone());
            (wid, en, Vec::new())
        });
        entry.2.push(json!({
            "dataKey": r.get("dataKey").cloned().unwrap_or(Value::Null),
            "stringValue": r.get("stringValue").cloned().unwrap_or(Value::Null),
            "numberValue": r.get("numberValue").cloned().unwrap_or(Value::Null),
            "dateValue": format_ts_val(r.get("dateValue")),
            "dataType": val_i64(&r, "dataType"),
            "createdAt": format_ts_val(r.get("createdAt")),
        }));
    }
    let data: Vec<Value> = order
        .into_iter()
        .filter_map(|eid| {
            groups.remove(&eid).map(|(wid, en, props)| {
                json!({
                    "websiteId": wid,
                    "eventId": eid,
                    "eventName": en,
                    "eventProperties": props,
                })
            })
        })
        .collect();
    Ok(paged(data, count, q))
}

pub async fn get_event_data_by_id(
    db: &DbPools,
    website_id: Uuid,
    event_id: Uuid,
) -> Result<Vec<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_eid = sb.bind_uuid(event_id);
    let sql = format!(
        "SELECT ed.website_id AS \"websiteId\", ed.website_event_id AS \"eventId\", ed.data_key AS \"dataKey\", \
           ed.string_value AS \"stringValue\", ed.number_value AS \"numberValue\", ed.date_value AS \"dateValue\", \
           ed.data_type AS \"dataType\", ed.created_at AS \"createdAt\" \
         FROM event_data ed \
         WHERE ed.website_id = {p_wid} AND ed.website_event_id = {p_eid} \
         ORDER BY ed.data_key ASC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|mut r| {
            let ca = format_ts_val(r.get("createdAt"));
            let dv = format_ts_val(r.get("dateValue"));
            r.insert("createdAt".into(), ca);
            r.insert("dateValue".into(), dv);
            Value::Object(r)
        })
        .collect())
}

pub async fn get_event_data_events(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
    has_event_filter: bool,
) -> Result<Vec<Value>, DbError> {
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
    let sql = if has_event_filter {
        format!(
            "SELECT e.event_name AS \"eventName\", ed.data_key AS \"propertyName\", \
               ed.data_type AS \"dataType\", ed.string_value AS \"propertyValue\", COUNT(*) AS total \
             FROM event_data ed \
             INNER JOIN website_event e ON e.event_id = ed.website_event_id \
             {join_sess} \
             WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} {extra} \
             GROUP BY 1, 2, 3, 4 ORDER BY 1 ASC, 2 ASC, 3 ASC, 5 DESC LIMIT 500"
        )
    } else {
        format!(
            "SELECT e.event_name AS \"eventName\", ed.data_key AS \"propertyName\", \
               ed.data_type AS \"dataType\", COUNT(*) AS total \
             FROM event_data ed \
             INNER JOIN website_event e ON e.event_id = ed.website_event_id \
             {join_sess} \
             WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} {extra} \
             GROUP BY 1, 2, 3 ORDER BY 1 ASC, 2 ASC LIMIT 500"
        )
    };
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let mut o = json!({
                "eventName": r.get("eventName").cloned().unwrap_or(Value::Null),
                "propertyName": r.get("propertyName").cloned().unwrap_or(Value::Null),
                "dataType": val_i64(&r, "dataType"),
                "total": val_i64(&r, "total"),
            });
            if has_event_filter {
                o["propertyValue"] = r.get("propertyValue").cloned().unwrap_or(Value::Null);
            }
            o
        })
        .collect())
}

pub async fn get_event_data_fields(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
    event_name: Option<&str>,
) -> Result<Vec<Value>, DbError> {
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
    let name_cond = if let Some(en) = event_name {
        let pe = sb.bind_str(en);
        format!("AND e.event_name = {pe}")
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT ed.data_key AS \"propertyName\", ed.data_type AS \"dataType\", COUNT(*) AS total \
         FROM event_data ed \
         INNER JOIN website_event e ON e.event_id = ed.website_event_id \
           AND e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} {name_cond} \
         {join_sess} \
         WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} {extra} \
         GROUP BY 1, 2 ORDER BY 3 DESC, 1 ASC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "propertyName": r.get("propertyName").cloned().unwrap_or(Value::Null),
                "dataType": val_i64(&r, "dataType"),
                "total": val_i64(&r, "total"),
            })
        })
        .collect())
}

pub async fn get_event_data_properties(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
    property_name: Option<&str>,
) -> Result<Vec<Value>, DbError> {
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
    let prop_cond = if let Some(pn) = property_name {
        let pp = sb.bind_str(pn);
        format!("AND ed.data_key = {pp}")
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT e.event_name AS \"eventName\", ed.data_key AS \"propertyName\", \
           ed.data_type AS \"dataType\", COUNT(*) AS total \
         FROM event_data ed \
         INNER JOIN website_event e ON e.event_id = ed.website_event_id \
           AND e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
         {join_sess} \
         WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} {prop_cond} {extra} \
         GROUP BY 1, 2, 3 ORDER BY 4 DESC LIMIT 500"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "eventName": r.get("eventName").cloned().unwrap_or(Value::Null),
                "propertyName": r.get("propertyName").cloned().unwrap_or(Value::Null),
                "dataType": val_i64(&r, "dataType"),
                "total": val_i64(&r, "total"),
            })
        })
        .collect())
}

pub async fn get_event_data_stats(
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
        "SELECT COUNT(DISTINCT ed.website_event_id) AS events, \
           COUNT(DISTINCT ed.data_key) AS properties, \
           COUNT(*) AS records \
         FROM event_data ed \
         INNER JOIN website_event e ON e.event_id = ed.website_event_id \
           AND e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
         {join_sess} \
         WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} {extra}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let r = rows.first();
    Ok(json!({
        "events": r.map(|m| val_i64(m, "events")).unwrap_or(0),
        "properties": r.map(|m| val_i64(m, "properties")).unwrap_or(0),
        "records": r.map(|m| val_i64(m, "records")).unwrap_or(0),
    }))
}

pub async fn get_event_data_values(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
    event_name: Option<&str>,
    property_name: &str,
    dt_filter: Option<i32>,
) -> Result<Vec<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_key = sb.bind_str(property_name);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let name_cond = if let Some(en) = event_name {
        format!("AND e.event_name = {}", sb.bind_str(en))
    } else {
        String::new()
    };
    let dt_cond = if let Some(dt) = dt_filter {
        format!("AND ed.data_type = {}", sb.bind_i32(dt))
    } else {
        String::new()
    };

    let sql = format!(
        "SELECT ed.data_type, ed.string_value, ed.number_value, ed.date_value \
         FROM event_data ed \
         INNER JOIN website_event e ON e.event_id = ed.website_event_id \
           AND e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type = 2 {name_cond} \
         {join_sess} \
         WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
           AND ed.data_key = {p_key} {dt_cond} {extra}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let mut counts: HashMap<String, i64> = HashMap::new();
    for r in rows {
        let dt = val_i64(&r, "data_type") as i32;
        if (dt_filter == Some(data_type::ARRAY) || dt == data_type::ARRAY)
            && let Some(s) = r.get("string_value").and_then(Value::as_str)
            && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(s)
        {
            for item in arr {
                let k = match item {
                    Value::String(x) => x,
                    other => other.to_string(),
                };
                *counts.entry(k).or_insert(0) += 1;
            }
            continue;
        }
        let val = if dt == data_type::NUMBER {
            if r.get("number_value").map(|v| !v.is_null()).unwrap_or(false) {
                fmt_num_clean(val_f64(&r, "number_value"))
            } else {
                r.get("string_value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_end_matches(".0000")
                    .to_string()
            }
        } else if dt == data_type::DATE {
            format_ts_secs_tz(r.get("date_value"), &q.timezone)
        } else {
            r.get("string_value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        if !val.is_empty() {
            *counts.entry(val).or_insert(0) += 1;
        }
    }
    let mut list: Vec<(String, i64)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list.truncate(100);
    Ok(list
        .into_iter()
        .map(|(v, c)| json!({ "value": v, "total": c }))
        .collect())
}

// ---- Event Data Pivot & Series ----

pub async fn get_event_data_pivot(
    db: &DbPools,
    website_id: Uuid,
    event_name: &str,
    q: &QueryFilters,
    event_filters: &[PropertyFilter],
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_en = sb.bind_str(event_name);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let mut pf_sql = String::new();
    for pf in event_filters {
        if let Some(sub) = build_prop_exists(
            &mut sb,
            website_id,
            q.start_date,
            q.end_date,
            pf,
            "event_data",
            "e",
        ) {
            pf_sql.push_str(" AND ");
            pf_sql.push_str(&sub);
        }
    }

    let csql = format!(
        "SELECT COUNT(DISTINCT e.event_id) AS cnt \
         FROM website_event e \
         INNER JOIN event_data ed ON ed.website_event_id = e.event_id \
           AND ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
         {join_sess} \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_name = {p_en} {extra} {pf_sql}"
    );
    let count = query_maps(db, &csql, &sb.args)
        .await?
        .first()
        .map(|r| val_i64(r, "cnt"))
        .unwrap_or(0);

    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(q.page_size));
    let p_off = sb.bind_i64(umami_db::crud_util::page_offset(q.page, q.page_size));

    let sql = format!(
        "WITH paged_events AS ( \
           SELECT e.event_id, MAX(e.created_at) AS sort_ca \
           FROM website_event e \
           INNER JOIN event_data ed ON ed.website_event_id = e.event_id \
             AND ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
           {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_name = {p_en} {extra} {pf_sql} \
           GROUP BY e.event_id \
           ORDER BY MAX(e.created_at) DESC \
           LIMIT {p_lim} OFFSET {p_off} \
         ) \
         SELECT e.event_id, e.session_id, e.event_name, e.url_path, e.created_at, \
           ed.data_key, ed.data_type, ed.string_value, ed.number_value, ed.date_value \
         FROM event_data ed \
         INNER JOIN website_event e ON e.event_id = ed.website_event_id AND e.website_id = {p_wid} \
         INNER JOIN paged_events pe ON pe.event_id = ed.website_event_id \
         WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
         ORDER BY pe.sort_ca DESC, e.event_id, ed.data_key ASC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let mut order: Vec<String> = Vec::new();
    type PivotEvent = (String, String, String, Value, BTreeMap<String, String>);
    let mut map: HashMap<String, PivotEvent> = HashMap::new();
    for r in rows {
        let eid = r
            .get("event_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let entry = map.entry(eid.clone()).or_insert_with(|| {
            order.push(eid.clone());
            (
                r.get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                r.get("event_name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                r.get("url_path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                format_ts_val(r.get("created_at")),
                BTreeMap::new(),
            )
        });
        if let Some(dk) = r.get("data_key").and_then(Value::as_str) {
            entry
                .4
                .insert(dk.to_string(), format_prop_value_str(&r, &q.timezone));
        }
    }
    let data: Vec<Value> = order
        .into_iter()
        .filter_map(|eid| {
            map.remove(&eid).map(|(sid, en, up, ca, kvs)| {
                let keys: Vec<String> = kvs.keys().cloned().collect();
                let vals: Vec<String> = kvs.into_values().collect();
                json!({
                    "eventId": eid,
                    "sessionId": sid,
                    "eventName": en,
                    "urlPath": up,
                    "createdAt": ca,
                    "propertyKeys": keys,
                    "propertyValues": vals,
                })
            })
        })
        .collect();
    Ok(paged(data, count, q))
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keep the existing typed call interface"
)]
pub async fn get_event_data_series(
    db: &DbPools,
    website_id: Uuid,
    event_name: &str,
    property_name: &str,
    q: &QueryFilters,
    event_filters: &[PropertyFilter],
    kind: &str,
    metric: Option<&str>,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let bucket = sb.date_bucket("e.created_at", q.unit.as_pg_str(), &q.timezone);
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_en = sb.bind_str(event_name);
    let p_key = sb.bind_str(property_name);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let mut pf_sql = String::new();
    for pf in event_filters {
        if let Some(sub) = build_prop_exists(
            &mut sb,
            website_id,
            q.start_date,
            q.end_date,
            pf,
            "event_data",
            "e",
        ) {
            pf_sql.push_str(" AND ");
            pf_sql.push_str(&sub);
        }
    }

    match kind {
        "numeric-stats" => {
            let sql = format!(
                "SELECT ed.number_value AS val FROM event_data ed \
                 INNER JOIN website_event e ON e.event_id = ed.website_event_id \
                   AND e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
                   AND e.event_type = 2 AND e.event_name = {p_en} \
                 {join_sess} \
                 WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
                   AND ed.data_key = {p_key} AND ed.data_type = {} AND ed.number_value IS NOT NULL \
                   {extra} {pf_sql}",
                data_type::NUMBER
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            let mut vals: Vec<f64> = rows.iter().map(|r| val_f64(r, "val")).collect();
            if vals.is_empty() {
                return Ok(json!({ "min": 0, "max": 0, "average": 0, "median": 0, "total": 0 }));
            }
            let min = vals.iter().copied().fold(f64::INFINITY, f64::min);
            let max = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let total: f64 = vals.iter().sum();
            let average = total / (vals.len() as f64);
            let median = compute_median(&mut vals);
            Ok(
                json!({ "min": min, "max": max, "average": average, "median": median, "total": total }),
            )
        }
        "numeric-series" => {
            let agg = match metric.unwrap_or("sum") {
                "avg" => "AVG(ed.number_value)",
                "count" => "COUNT(*)",
                _ => "SUM(ed.number_value)",
            };
            let sql = format!(
                "SELECT {bucket} AS t, {agg} AS y FROM event_data ed \
                 INNER JOIN website_event e ON e.event_id = ed.website_event_id \
                   AND e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
                   AND e.event_type = 2 AND e.event_name = {p_en} \
                 {join_sess} \
                 WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
                   AND ed.data_key = {p_key} AND ed.data_type = {} AND ed.number_value IS NOT NULL \
                   {extra} {pf_sql} \
                 GROUP BY 1 ORDER BY 1 ASC",
                data_type::NUMBER
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            Ok(Value::Array(
                rows.into_iter()
                    .map(|r| {
                        json!({
                            "t": r.get("t").cloned().unwrap_or(Value::Null),
                            "y": val_f64(&r, "y"),
                        })
                    })
                    .collect(),
            ))
        }
        "date-series" => {
            let sql = format!(
                "SELECT ed.date_value AS dv FROM event_data ed \
                 INNER JOIN website_event e ON e.event_id = ed.website_event_id \
                   AND e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
                   AND e.event_type = 2 AND e.event_name = {p_en} \
                 {join_sess} \
                 WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
                   AND ed.data_key = {p_key} AND ed.data_type = {} AND ed.date_value IS NOT NULL \
                   {extra} {pf_sql}",
                data_type::DATE
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            let mut counts: BTreeMap<String, i64> = BTreeMap::new();
            for r in rows {
                let ts = format_ts_secs_tz(r.get("dv"), &q.timezone);
                if !ts.is_empty() {
                    *counts.entry(ts).or_insert(0) += 1;
                }
            }
            Ok(Value::Array(
                counts
                    .into_iter()
                    .map(|(t, y)| json!({ "t": t, "y": y }))
                    .collect(),
            ))
        }
        "array-series" => {
            let sql = format!(
                "SELECT {bucket} AS t, ed.string_value AS sv FROM event_data ed \
                 INNER JOIN website_event e ON e.event_id = ed.website_event_id \
                   AND e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
                   AND e.event_type = 2 AND e.event_name = {p_en} \
                 {join_sess} \
                 WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
                   AND ed.data_key = {p_key} AND ed.data_type = {} \
                   {extra} {pf_sql}",
                data_type::ARRAY
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            let mut counts: BTreeMap<(String, String), i64> = BTreeMap::new();
            for r in rows {
                let t = r.get("t").and_then(Value::as_str).unwrap_or("").to_string();
                if let Some(sv) = r.get("sv").and_then(Value::as_str)
                    && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(sv)
                {
                    for item in arr {
                        let x = match item {
                            Value::String(s) => s,
                            other => other.to_string(),
                        };
                        *counts.entry((t.clone(), x)).or_insert(0) += 1;
                    }
                }
            }
            Ok(Value::Array(
                counts
                    .into_iter()
                    .map(|((t, x), y)| json!({ "x": x, "t": t, "y": y }))
                    .collect(),
            ))
        }
        _ => {
            // property-series
            let sql = format!(
                "SELECT {bucket} AS t, ed.data_type, ed.string_value, ed.number_value, ed.date_value \
                 FROM event_data ed \
                 INNER JOIN website_event e ON e.event_id = ed.website_event_id \
                   AND e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
                   AND e.event_type = 2 AND e.event_name = {p_en} \
                 {join_sess} \
                 WHERE ed.website_id = {p_wid} AND ed.created_at BETWEEN {p_s} AND {p_e} \
                   AND ed.data_key = {p_key} \
                   {extra} {pf_sql}"
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            let mut counts: BTreeMap<(String, String), i64> = BTreeMap::new();
            for r in rows {
                let t = r.get("t").and_then(Value::as_str).unwrap_or("").to_string();
                let x = format_prop_value_str(&r, &q.timezone);
                *counts.entry((t, x)).or_insert(0) += 1;
            }
            Ok(Value::Array(
                counts
                    .into_iter()
                    .map(|((t, x), y)| json!({ "x": x, "t": t, "y": y }))
                    .collect(),
            ))
        }
    }
}

// ---- Session Data Pivot, Stats, Properties, Values & Series ----

pub async fn get_session_data_properties(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
    pf_filters: &[PropertyFilter],
    property_name: Option<&str>,
) -> Result<Vec<Value>, DbError> {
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
    let mut pf_sql = String::new();
    for pf in pf_filters {
        if let Some(sub) = build_prop_exists(
            &mut sb,
            website_id,
            q.start_date,
            q.end_date,
            pf,
            "session_data",
            "e",
        ) {
            pf_sql.push_str(" AND ");
            pf_sql.push_str(&sub);
        }
    }
    let prop_where = if let Some(pn) = property_name {
        format!("WHERE sd.data_key = {}", sb.bind_str(pn))
    } else {
        String::new()
    };
    let sql = format!(
        "WITH filtered_sessions AS ( \
           SELECT DISTINCT e.session_id, e.website_id \
           FROM website_event e {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_type != {} {extra} {pf_sql} \
         ), \
         selected_property_sessions AS ( \
           SELECT DISTINCT sd.session_id, sd.website_id \
           FROM session_data sd \
           INNER JOIN filtered_sessions fs ON fs.session_id = sd.session_id AND fs.website_id = sd.website_id \
           {prop_where} \
         ) \
         SELECT sd.data_key AS \"propertyName\", sd.data_type AS \"dataType\", \
           COUNT(DISTINCT sd.session_id) AS total \
         FROM selected_property_sessions sps \
         INNER JOIN session_data sd ON sd.session_id = sps.session_id AND sd.website_id = sps.website_id \
         GROUP BY 1, 2 ORDER BY 3 DESC, 1 ASC LIMIT 500",
        event_type::PERFORMANCE
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "propertyName": r.get("propertyName").cloned().unwrap_or(Value::Null),
                "dataType": val_i64(&r, "dataType"),
                "total": val_i64(&r, "total"),
            })
        })
        .collect())
}

pub async fn get_session_data_values(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
    property_name: &str,
    dt_filter: Option<i32>,
) -> Result<Vec<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_key = sb.bind_str(property_name);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let dt_cond = if let Some(dt) = dt_filter {
        format!("AND sd.data_type = {}", sb.bind_i32(dt))
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT sd.data_type, sd.string_value, sd.number_value, sd.date_value \
         FROM website_event e {join_sess} \
         INNER JOIN session_data sd ON sd.session_id = e.session_id AND sd.website_id = e.website_id \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
           AND e.event_type != {} AND sd.data_key = {p_key} {dt_cond} {extra}",
        event_type::PERFORMANCE
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let mut counts: HashMap<String, i64> = HashMap::new();
    for r in rows {
        let dt = val_i64(&r, "data_type") as i32;
        if (dt_filter == Some(data_type::ARRAY) || dt == data_type::ARRAY)
            && let Some(s) = r.get("string_value").and_then(Value::as_str)
            && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(s)
        {
            for item in arr {
                let k = match item {
                    Value::String(x) => x,
                    other => other.to_string(),
                };
                *counts.entry(k).or_insert(0) += 1;
            }
            continue;
        }
        let val = if dt == data_type::NUMBER {
            if r.get("number_value").map(|v| !v.is_null()).unwrap_or(false) {
                fmt_num_clean(val_f64(&r, "number_value"))
            } else {
                r.get("string_value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_end_matches(".0000")
                    .to_string()
            }
        } else if dt == data_type::DATE {
            format_ts_secs_tz(r.get("date_value"), &q.timezone)
        } else {
            r.get("string_value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        if !val.is_empty() {
            *counts.entry(val).or_insert(0) += 1;
        }
    }
    let mut list: Vec<(String, i64)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list.truncate(500);
    Ok(list
        .into_iter()
        .map(|(v, c)| json!({ "value": v, "total": c }))
        .collect())
}

pub async fn get_session_data_activity_stats(
    db: &DbPools,
    website_id: Uuid,
    property_name: &str,
    q: &QueryFilters,
    pf_filters: &[PropertyFilter],
) -> Result<Vec<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_key = sb.bind_str(property_name);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let mut pf_sql = String::new();
    for pf in pf_filters {
        if let Some(sub) = build_prop_exists(
            &mut sb,
            website_id,
            q.start_date,
            q.end_date,
            pf,
            "session_data",
            "e",
        ) {
            pf_sql.push_str(" AND ");
            pf_sql.push_str(&sub);
        }
    }
    let sql = format!(
        "WITH filtered_sessions AS ( \
           SELECT DISTINCT e.session_id, e.website_id \
           FROM website_event e {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_type != {} {extra} {pf_sql} \
         ), \
         session_rollup AS ( \
           SELECT e.session_id, e.visit_id, COUNT(*) AS activity, \
             SUM(CASE WHEN e.event_type = 1 THEN 1 ELSE 0 END) AS views, \
             SUM(CASE WHEN e.event_type = 2 THEN 1 ELSE 0 END) AS events \
           FROM website_event e \
           INNER JOIN filtered_sessions fs ON fs.session_id = e.session_id AND fs.website_id = e.website_id \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_type != {} \
           GROUP BY e.session_id, e.visit_id \
         ), \
         session_stats AS ( \
           SELECT session_id, COUNT(*) AS visits, SUM(activity) AS activity, \
             SUM(views) AS views, SUM(events) AS events \
           FROM session_rollup GROUP BY session_id \
         ), \
         property_values AS ( \
           SELECT sd.session_id, sd.string_value AS value \
           FROM session_data sd \
           INNER JOIN filtered_sessions fs ON fs.session_id = sd.session_id AND fs.website_id = sd.website_id \
           WHERE sd.website_id = {p_wid} AND sd.data_key = {p_key} \
             AND sd.data_type = {} AND COALESCE(sd.string_value, '') != '' \
         ) \
         SELECT pv.value AS label, \
           COALESCE(SUM(ss.activity), 0) AS activity, \
           COUNT(DISTINCT pv.session_id) AS sessions, \
           COALESCE(SUM(ss.visits), 0) AS visits, \
           COALESCE(SUM(ss.views), 0) AS views, \
           COALESCE(SUM(ss.events), 0) AS events \
         FROM property_values pv \
         INNER JOIN session_stats ss ON ss.session_id = pv.session_id \
         GROUP BY pv.value \
         ORDER BY activity DESC, pv.value ASC LIMIT 100",
        event_type::PERFORMANCE,
        event_type::PERFORMANCE,
        data_type::STRING
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "label": r.get("label").cloned().unwrap_or(Value::Null),
                "activity": val_i64(&r, "activity"),
                "sessions": val_i64(&r, "sessions"),
                "visits": val_i64(&r, "visits"),
                "views": val_i64(&r, "views"),
                "events": val_i64(&r, "events"),
            })
        })
        .collect())
}

pub async fn get_session_data_pivot(
    db: &DbPools,
    website_id: Uuid,
    property_name: &str,
    q: &QueryFilters,
    pf_filters: &[PropertyFilter],
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_key = sb.bind_str(property_name);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let mut pf_sql = String::new();
    for pf in pf_filters {
        if let Some(sub) = build_prop_exists(
            &mut sb,
            website_id,
            q.start_date,
            q.end_date,
            pf,
            "session_data",
            "e",
        ) {
            pf_sql.push_str(" AND ");
            pf_sql.push_str(&sub);
        }
    }

    let csql = format!(
        "WITH filtered_sessions AS ( \
           SELECT DISTINCT e.session_id FROM website_event e {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_type != {} {extra} {pf_sql} \
         ) \
         SELECT COUNT(DISTINCT sd.session_id) AS cnt \
         FROM session_data sd \
         INNER JOIN filtered_sessions fs ON fs.session_id = sd.session_id \
         WHERE sd.website_id = {p_wid} AND sd.data_key = {p_key}",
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
        "WITH filtered_sessions AS ( \
           SELECT DISTINCT e.session_id FROM website_event e {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_type != {} {extra} {pf_sql} \
         ), \
         latest_props AS ( \
           SELECT r.session_id, r.distinct_id, r.created_at, r.data_key, r.data_type, \
             r.string_value, r.number_value, r.date_value \
           FROM ( \
             SELECT sd.session_id, sd.distinct_id, sd.created_at, sd.data_key, sd.data_type, \
               sd.string_value, sd.number_value, sd.date_value, \
               ROW_NUMBER() OVER (PARTITION BY sd.session_id, sd.data_key ORDER BY sd.created_at DESC, sd.session_data_id DESC) AS rn \
             FROM session_data sd \
             INNER JOIN filtered_sessions fs ON fs.session_id = sd.session_id \
             WHERE sd.website_id = {p_wid} \
           ) r WHERE r.rn = 1 \
         ), \
         paged_sessions AS ( \
           SELECT session_id, created_at AS sort_ca FROM latest_props \
           WHERE data_key = {p_key} \
           ORDER BY created_at DESC, session_id ASC \
           LIMIT {p_lim} OFFSET {p_off} \
         ) \
         SELECT lp.session_id, COALESCE(lp.distinct_id, '') AS distinct_id, lp.created_at, \
           lp.data_key, lp.data_type, lp.string_value, lp.number_value, lp.date_value, ps.sort_ca \
         FROM latest_props lp \
         INNER JOIN paged_sessions ps ON ps.session_id = lp.session_id \
         ORDER BY ps.sort_ca DESC, lp.session_id ASC, lp.data_key ASC",
        event_type::PERFORMANCE
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, (String, Value, BTreeMap<String, String>)> = HashMap::new();
    for r in rows {
        let sid = r
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let did = r
            .get("distinct_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let entry = map.entry(sid.clone()).or_insert_with(|| {
            order.push(sid.clone());
            (
                did.clone(),
                format_ts_val(r.get("created_at")),
                BTreeMap::new(),
            )
        });
        if entry.0.is_empty() && !did.is_empty() {
            entry.0 = did;
        }
        if let Some(dk) = r.get("data_key").and_then(Value::as_str) {
            entry
                .2
                .insert(dk.to_string(), format_prop_value_str(&r, &q.timezone));
        }
    }
    let data: Vec<Value> = order
        .into_iter()
        .filter_map(|sid| {
            map.remove(&sid).map(|(did, ca, kvs)| {
                let keys: Vec<String> = kvs.keys().cloned().collect();
                let vals: Vec<String> = kvs.into_values().collect();
                json!({
                    "sessionId": sid,
                    "distinctId": did,
                    "createdAt": ca,
                    "propertyKeys": keys,
                    "propertyValues": vals,
                })
            })
        })
        .collect();
    Ok(paged(data, count, q))
}

pub async fn get_session_data_series(
    db: &DbPools,
    website_id: Uuid,
    property_name: &str,
    q: &QueryFilters,
    pf_filters: &[PropertyFilter],
    kind: &str,
    metric: Option<&str>,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let bucket = sb.date_bucket("sd.created_at", q.unit.as_pg_str(), &q.timezone);
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let p_key = sb.bind_str(property_name);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let join_sess = if q.needs_session_join(None) {
        "INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id"
    } else {
        ""
    };
    let mut pf_sql = String::new();
    for pf in pf_filters {
        if let Some(sub) = build_prop_exists(
            &mut sb,
            website_id,
            q.start_date,
            q.end_date,
            pf,
            "session_data",
            "e",
        ) {
            pf_sql.push_str(" AND ");
            pf_sql.push_str(&sub);
        }
    }
    let filtered_cte = format!(
        "WITH filtered_sessions AS ( \
           SELECT DISTINCT e.session_id FROM website_event e {join_sess} \
           WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} \
             AND e.event_type != {} {extra} {pf_sql} \
         )",
        event_type::PERFORMANCE
    );

    match kind {
        "numeric-stats" => {
            let sql = format!(
                "{filtered_cte} SELECT sd.number_value AS val FROM session_data sd \
                 INNER JOIN filtered_sessions fs ON fs.session_id = sd.session_id \
                 WHERE sd.website_id = {p_wid} AND sd.data_key = {p_key} \
                   AND sd.data_type = {} AND sd.number_value IS NOT NULL",
                data_type::NUMBER
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            let mut vals: Vec<f64> = rows.iter().map(|r| val_f64(r, "val")).collect();
            if vals.is_empty() {
                return Ok(json!({ "min": 0, "max": 0, "average": 0, "median": 0, "total": 0 }));
            }
            let min = vals.iter().copied().fold(f64::INFINITY, f64::min);
            let max = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let total: f64 = vals.iter().sum();
            let average = total / (vals.len() as f64);
            let median = compute_median(&mut vals);
            Ok(
                json!({ "min": min, "max": max, "average": average, "median": median, "total": total }),
            )
        }
        "numeric-series" => {
            let agg = match metric.unwrap_or("sum") {
                "avg" => "AVG(sd.number_value)",
                "count" => "COUNT(DISTINCT sd.session_id)",
                _ => "SUM(sd.number_value)",
            };
            let sql = format!(
                "{filtered_cte} SELECT {bucket} AS t, {agg} AS y FROM session_data sd \
                 INNER JOIN filtered_sessions fs ON fs.session_id = sd.session_id \
                 WHERE sd.website_id = {p_wid} AND sd.data_key = {p_key} \
                   AND sd.data_type = {} AND sd.number_value IS NOT NULL \
                 GROUP BY 1 ORDER BY 1 ASC",
                data_type::NUMBER
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            Ok(Value::Array(
                rows.into_iter()
                    .map(|r| json!({ "t": r.get("t").cloned().unwrap_or(Value::Null), "y": val_f64(&r, "y") }))
                    .collect(),
            ))
        }
        "date-series" => {
            let sql = format!(
                "{filtered_cte} SELECT sd.session_id, sd.date_value AS dv FROM session_data sd \
                 INNER JOIN filtered_sessions fs ON fs.session_id = sd.session_id \
                 WHERE sd.website_id = {p_wid} AND sd.data_key = {p_key} \
                   AND sd.data_type = {} AND sd.date_value IS NOT NULL",
                data_type::DATE
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            let mut by_ts: BTreeMap<String, std::collections::HashSet<String>> = BTreeMap::new();
            for r in rows {
                let ts = format_ts_secs_tz(r.get("dv"), &q.timezone);
                let sid = r
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !ts.is_empty() {
                    by_ts.entry(ts).or_default().insert(sid);
                }
            }
            Ok(Value::Array(
                by_ts
                    .into_iter()
                    .map(|(t, s)| json!({ "t": t, "y": s.len() as i64 }))
                    .collect(),
            ))
        }
        "array-series" => {
            let sql = format!(
                "{filtered_cte} SELECT {bucket} AS t, sd.session_id, sd.string_value AS sv FROM session_data sd \
                 INNER JOIN filtered_sessions fs ON fs.session_id = sd.session_id \
                 WHERE sd.website_id = {p_wid} AND sd.data_key = {p_key} \
                   AND sd.data_type = {}",
                data_type::ARRAY
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            let mut counts: BTreeMap<(String, String), std::collections::HashSet<String>> =
                BTreeMap::new();
            for r in rows {
                let t = r.get("t").and_then(Value::as_str).unwrap_or("").to_string();
                let sid = r
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(sv) = r.get("sv").and_then(Value::as_str)
                    && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(sv)
                {
                    for item in arr {
                        let x = match item {
                            Value::String(s) => s,
                            other => other.to_string(),
                        };
                        counts
                            .entry((t.clone(), x))
                            .or_default()
                            .insert(sid.clone());
                    }
                }
            }
            Ok(Value::Array(
                counts
                    .into_iter()
                    .map(|((t, x), s)| json!({ "x": x, "t": t, "y": s.len() as i64 }))
                    .collect(),
            ))
        }
        _ => {
            // property-series
            let sql = format!(
                "{filtered_cte} SELECT {bucket} AS t, sd.session_id, sd.data_type, sd.string_value, sd.number_value, sd.date_value \
                 FROM session_data sd \
                 INNER JOIN filtered_sessions fs ON fs.session_id = sd.session_id \
                 WHERE sd.website_id = {p_wid} AND sd.data_key = {p_key}"
            );
            let rows = query_maps(db, &sql, &sb.args).await?;
            let mut counts: BTreeMap<(String, String), std::collections::HashSet<String>> =
                BTreeMap::new();
            for r in rows {
                let t = r.get("t").and_then(Value::as_str).unwrap_or("").to_string();
                let sid = r
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let x = format_prop_value_str(&r, &q.timezone);
                counts.entry((t, x)).or_default().insert(sid);
            }
            Ok(Value::Array(
                counts
                    .into_iter()
                    .map(|((t, x), s)| json!({ "x": x, "t": t, "y": s.len() as i64 }))
                    .collect(),
            ))
        }
    }
}

// ---- Sessions ----

pub async fn get_website_sessions(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let search_cond = if let Some(ref srch) = q.search {
        let a = sb.ilike("s.city", &format!("%{srch}%"));
        let b = sb.ilike("s.country", &format!("%{srch}%"));
        let c = sb.ilike("s.browser", &format!("%{srch}%"));
        let d = sb.ilike("s.os", &format!("%{srch}%"));
        let e = sb.ilike("s.device", &format!("%{srch}%"));
        let f = sb.ilike("s.distinct_id", &format!("%{srch}%"));
        format!("AND ({a} OR {b} OR {c} OR {d} OR {e} OR {f})")
    } else {
        String::new()
    };

    let csql = format!(
        "SELECT COUNT(DISTINCT s.session_id) AS cnt \
         FROM website_event e INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} AND e.event_type != 5 \
         {extra} {search_cond}"
    );
    let count = query_maps(db, &csql, &sb.args)
        .await?
        .first()
        .map(|r| val_i64(r, "cnt"))
        .unwrap_or(0);

    let p_lim = sb.bind_i64(umami_db::crud_util::page_limit(q.page_size));
    let p_off = sb.bind_i64(umami_db::crud_util::page_offset(q.page, q.page_size));
    let sql = format!(
        "SELECT s.session_id AS id, s.website_id AS \"websiteId\", \
           MAX(e.hostname) AS hostname, s.browser, s.os, s.device, \
           s.screen, s.language, s.country, s.region, s.city, \
           MIN(e.created_at) AS \"firstAt\", MAX(e.created_at) AS \"lastAt\", \
           COUNT(DISTINCT e.visit_id) AS visits, \
           SUM(CASE WHEN e.event_type = 1 THEN 1 ELSE 0 END) AS views, \
           SUM(CASE WHEN e.event_type = 2 THEN 1 ELSE 0 END) AS events, \
           MAX(e.created_at) AS \"createdAt\" \
         FROM website_event e INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} AND e.event_type != 5 \
         {extra} {search_cond} \
         GROUP BY s.session_id, s.website_id, s.browser, s.os, s.device, s.screen, s.language, s.country, s.region, s.city \
         ORDER BY MAX(e.created_at) DESC, s.session_id ASC \
         LIMIT {p_lim} OFFSET {p_off}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let data = rows
        .into_iter()
        .map(|mut r| {
            let fa = format_ts_val(r.get("firstAt"));
            let la = format_ts_val(r.get("lastAt"));
            let ca = format_ts_val(r.get("createdAt"));
            r.insert("firstAt".into(), fa);
            r.insert("lastAt".into(), la);
            r.insert("createdAt".into(), ca);
            r.insert("visits".into(), json!(val_i64(&r, "visits")));
            r.insert("views".into(), json!(val_i64(&r, "views")));
            r.insert("events".into(), json!(val_i64(&r, "events")));
            Value::Object(r)
        })
        .collect();
    Ok(paged(data, count, q))
}

pub async fn get_website_session_stats(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let sql = format!(
        "SELECT COUNT(DISTINCT e.session_id) AS visitors, \
           COUNT(DISTINCT e.visit_id) AS visits, \
           SUM(CASE WHEN e.event_type NOT IN (2, 5) THEN 1 ELSE 0 END) AS views, \
           COUNT(DISTINCT s.country) AS countries, \
           SUM(CASE WHEN e.event_type = 2 THEN 1 ELSE 0 END) AS events \
         FROM website_event e INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} AND e.event_type != 5 {extra}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let r = rows.first();
    Ok(json!({
        "pageviews": { "value": r.map(|m| val_i64(m, "views")).unwrap_or(0) },
        "visitors": { "value": r.map(|m| val_i64(m, "visitors")).unwrap_or(0) },
        "visits": { "value": r.map(|m| val_i64(m, "visits")).unwrap_or(0) },
        "countries": { "value": r.map(|m| val_i64(m, "countries")).unwrap_or(0) },
        "events": { "value": r.map(|m| val_i64(m, "events")).unwrap_or(0) },
    }))
}

pub async fn get_weekly_traffic(
    db: &DbPools,
    website_id: Uuid,
    q: &QueryFilters,
) -> Result<Value, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let dow = sb.dow_expr("e.created_at", &q.timezone);
    let hr = sb.hour_expr("e.created_at", &q.timezone);
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let extra = q.push_where_clauses(&mut sb, website_id, "e", "s");
    let sql = format!(
        "SELECT {dow} AS dow, {hr} AS hr, COUNT(DISTINCT e.session_id) AS cnt \
         FROM website_event e INNER JOIN session s ON s.session_id = e.session_id AND s.website_id = e.website_id \
         WHERE e.website_id = {p_wid} AND e.created_at BETWEEN {p_s} AND {p_e} AND e.event_type NOT IN (2, 5) {extra} \
         GROUP BY 1, 2"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let mut matrix = vec![vec![0i64; 24]; 7];
    for r in rows {
        let d = val_i64(&r, "dow") as usize;
        let h = val_i64(&r, "hr") as usize;
        if d < 7 && h < 24 {
            matrix[d][h] = val_i64(&r, "cnt");
        }
    }
    Ok(json!(matrix))
}

pub async fn get_linked_distinct_ids(
    db: &DbPools,
    website_id: Uuid,
    session_id: Uuid,
) -> Result<Vec<String>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_sid = sb.bind_uuid(session_id);
    let sql = format!(
        "SELECT DISTINCT distinct_id FROM session_link WHERE website_id = {p_wid} AND session_id = {p_sid} ORDER BY distinct_id ASC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            r.get("distinct_id")
                .and_then(Value::as_str)
                .map(String::from)
        })
        .collect())
}

pub async fn get_linked_session_ids(
    db: &DbPools,
    website_id: Uuid,
    distinct_id: &str,
) -> Result<Vec<Uuid>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_did = sb.bind_str(distinct_id);
    let sql = format!(
        "SELECT DISTINCT session_id FROM session_link WHERE website_id = {p_wid} AND distinct_id = {p_did}"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            r.get("session_id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        .collect())
}

pub async fn get_website_session_detail(
    db: &DbPools,
    website_id: Uuid,
    session_id: Uuid,
    can_delete: bool,
) -> Result<Option<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_sid = sb.bind_uuid(session_id);
    let sql = format!(
        "SELECT s.session_id AS id, s.website_id AS \"websiteId\", s.browser, s.os, s.device, \
           s.screen, s.language, s.country, s.region, s.city, s.distinct_id AS \"distinctId\", \
           MIN(e.created_at) AS \"firstAt\", MAX(e.created_at) AS \"lastAt\", \
           COUNT(DISTINCT e.visit_id) AS visits, \
           SUM(CASE WHEN e.event_type NOT IN (2, 5) THEN 1 ELSE 0 END) AS views, \
           SUM(CASE WHEN e.event_type = 2 THEN 1 ELSE 0 END) AS events \
         FROM session s \
         LEFT JOIN website_event e ON e.session_id = s.session_id AND e.website_id = s.website_id \
         WHERE s.website_id = {p_wid} AND s.session_id = {p_sid} \
         GROUP BY s.session_id, s.website_id, s.browser, s.os, s.device, s.screen, s.language, s.country, s.region, s.city, s.distinct_id"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    let Some(mut r) = rows.into_iter().next() else {
        return Ok(None);
    };
    let linked_dids = get_linked_distinct_ids(db, website_id, session_id).await?;
    let distinct_ids = if !linked_dids.is_empty() {
        linked_dids
    } else if let Some(d) = r
        .get("distinctId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        vec![d.to_string()]
    } else {
        Vec::new()
    };
    let distinct_id = if distinct_ids.len() == 1 {
        Some(distinct_ids[0].clone())
    } else {
        None
    };
    let mut stitched: std::collections::HashSet<Uuid> = [session_id].into_iter().collect();
    if let Some(ref did) = distinct_id {
        for lid in get_linked_session_ids(db, website_id, did).await? {
            stitched.insert(lid);
        }
    }

    let fa = format_ts_val(r.get("firstAt"));
    let la = format_ts_val(r.get("lastAt"));
    r.insert("firstAt".into(), fa);
    r.insert("lastAt".into(), la);
    r.insert("visits".into(), json!(val_i64(&r, "visits")));
    r.insert("views".into(), json!(val_i64(&r, "views")));
    r.insert("events".into(), json!(val_i64(&r, "events")));
    if let Some(d) = distinct_id {
        r.insert("distinctId".into(), json!(d));
    } else {
        r.remove("distinctId");
    }
    r.insert("distinctIds".into(), json!(distinct_ids));
    r.insert("stitchedSessionCount".into(), json!(stitched.len() as i64));
    r.insert("canDelete".into(), json!(can_delete));
    Ok(Some(Value::Object(r)))
}

pub async fn delete_website_session(
    db: &DbPools,
    website_id: Uuid,
    session_id: Uuid,
) -> Result<bool, DbError> {
    match db {
        DbPools::Sqlite { write_pool, .. } => {
            let mut tx = write_pool.begin_with("BEGIN IMMEDIATE").await?;
            let wid = website_id.to_string();
            let sid = session_id.to_string();
            // Delete event_data BEFORE website_event because event_data has no session_id column
            if sqlx::query("SELECT 1 FROM session WHERE website_id=?1 AND session_id=?2")
                .bind(&wid)
                .bind(&sid)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
            {
                tx.rollback().await?;
                return Ok(false);
            }
            sqlx::query(
                "DELETE FROM session_replay_saved WHERE website_id=?1 AND visit_id IN
                (SELECT visit_id FROM session_replay WHERE website_id=?1 AND session_id=?2)",
            )
            .bind(&wid)
            .bind(&sid)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "DELETE FROM event_data WHERE website_id = ? AND website_event_id IN \
                 (SELECT event_id FROM website_event WHERE website_id = ? AND session_id = ?)",
            )
            .bind(&wid)
            .bind(&wid)
            .bind(&sid)
            .execute(&mut *tx)
            .await?;
            for tbl in [
                "revenue",
                "heatmap_event",
                "session_replay",
                "session_data",
                "session_link",
                "website_event",
            ] {
                let sql = format!("DELETE FROM {tbl} WHERE website_id = ? AND session_id = ?");
                sqlx::query(&sql)
                    .bind(&wid)
                    .bind(&sid)
                    .execute(&mut *tx)
                    .await?;
            }
            let affected =
                sqlx::query("DELETE FROM session WHERE website_id = ? AND session_id = ?")
                    .bind(&wid)
                    .bind(&sid)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
            tx.commit().await?;
            Ok(affected > 0)
        }
        DbPools::Postgres { pool } => {
            let mut tx = pool.begin().await?;
            if sqlx::query("SELECT 1 FROM session WHERE website_id=$1 AND session_id=$2 FOR UPDATE")
                .bind(website_id)
                .bind(session_id)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
            {
                tx.rollback().await?;
                return Ok(false);
            }
            sqlx::query(
                "DELETE FROM session_replay_saved WHERE website_id=$1 AND visit_id IN
                (SELECT visit_id FROM session_replay WHERE website_id=$1 AND session_id=$2)",
            )
            .bind(website_id)
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "DELETE FROM event_data WHERE website_id = $1 AND website_event_id IN \
                 (SELECT event_id FROM website_event WHERE website_id = $1 AND session_id = $2)",
            )
            .bind(website_id)
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
            for tbl in [
                "revenue",
                "heatmap_event",
                "session_replay",
                "session_data",
                "session_link",
                "website_event",
            ] {
                let sql = format!("DELETE FROM {tbl} WHERE website_id = $1 AND session_id = $2");
                sqlx::query(&sql)
                    .bind(website_id)
                    .bind(session_id)
                    .execute(&mut *tx)
                    .await?;
            }
            let affected =
                sqlx::query("DELETE FROM session WHERE website_id = $1 AND session_id = $2")
                    .bind(website_id)
                    .bind(session_id)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
            tx.commit().await?;
            Ok(affected > 0)
        }
    }
}

pub async fn get_session_activity(
    db: &DbPools,
    website_id: Uuid,
    session_ids: &[Uuid],
    q: &QueryFilters,
) -> Result<Vec<Value>, DbError> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_s = sb.bind_dt(q.start_date);
    let p_e = sb.bind_dt(q.end_date);
    let sid_ph: Vec<String> = session_ids.iter().map(|id| sb.bind_uuid(*id)).collect();
    let in_list = sid_ph.join(", ");
    let pw2 = sb.bind_uuid(website_id);
    let ps2 = sb.bind_dt(q.start_date);
    let pe2 = sb.bind_dt(q.end_date);
    let sql = format!(
        "SELECT e.event_id AS \"eventId\", e.created_at AS \"createdAt\", e.url_path AS \"urlPath\", \
           e.url_query AS \"urlQuery\", e.referrer_domain AS \"referrerDomain\", \
           e.page_title AS \"pageTitle\", e.event_type AS \"eventType\", \
           e.event_name AS \"eventName\", e.visit_id AS \"visitId\", e.hostname, \
           (CASE WHEN EXISTS (SELECT 1 FROM event_data d WHERE d.website_event_id = e.event_id \
             AND d.website_id = {pw2} AND d.created_at BETWEEN {ps2} AND {pe2}) THEN 1 ELSE 0 END) AS \"hasData\" \
         FROM website_event e \
         WHERE e.website_id = {p_wid} AND e.session_id IN ({in_list}) \
           AND e.event_type != {} AND e.created_at BETWEEN {p_s} AND {p_e} \
         ORDER BY e.created_at DESC LIMIT 500",
        event_type::PERFORMANCE
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|mut r| {
            let ca = format_ts_val(r.get("createdAt"));
            let hd = val_i64(&r, "hasData") > 0;
            r.insert("createdAt".into(), ca);
            r.insert("hasData".into(), json!(hd));
            Value::Object(r)
        })
        .collect())
}

pub async fn get_session_properties(
    db: &DbPools,
    website_id: Uuid,
    session_id: Uuid,
) -> Result<Vec<Value>, DbError> {
    let mut sb = SqlBuilder::new(db.kind());
    let p_wid = sb.bind_uuid(website_id);
    let p_sid = sb.bind_uuid(session_id);
    let sql = format!(
        "SELECT website_id AS \"websiteId\", session_id AS \"sessionId\", data_key AS \"dataKey\", \
           string_value AS \"stringValue\", number_value AS \"numberValue\", date_value AS \"dateValue\", \
           data_type AS \"dataType\", created_at AS \"createdAt\" \
         FROM session_data \
         WHERE website_id = {p_wid} AND session_id = {p_sid} ORDER BY data_key ASC"
    );
    let rows = query_maps(db, &sql, &sb.args).await?;
    Ok(rows
        .into_iter()
        .map(|mut r| {
            let ca = format_ts_val(r.get("createdAt"));
            let dv = format_ts_val(r.get("dateValue"));
            r.insert("createdAt".into(), ca);
            r.insert("dateValue".into(), dv);
            Value::Object(r)
        })
        .collect())
}
