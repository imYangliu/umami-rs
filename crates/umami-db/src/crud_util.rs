use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

use crate::pool::DbError;

pub fn parse_uuid(s: &str) -> Result<Uuid, DbError> {
    Uuid::parse_str(s).map_err(|e| DbError::Data(format!("invalid uuid '{s}': {e}")))
}

pub fn ms_to_dt(ms: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

pub fn dt_to_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn parse_json_str(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| Value::Object(Default::default()))
}

pub fn opt_json_str(s: Option<String>) -> Value {
    s.and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or(Value::Null)
}

pub fn is_unique_violation(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db_err) => {
            if let Some(code) = db_err.code()
                && (code == "23505" || code == "2067" || code == "1555")
            {
                return true;
            }
            let msg = db_err.message().to_ascii_lowercase();
            msg.contains("unique constraint") || msg.contains("duplicate key")
        }
        _ => false,
    }
}

pub fn sql_like_escape(s: &str) -> String {
    format!("%{s}%")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageResult<T> {
    pub data: Vec<T>,
    pub count: i64,
    pub page: u64,
    pub page_size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ListQuery {
    pub page: u64,
    pub page_size: u64,
    pub search: Option<String>,
    pub order_by: Option<String>,
    pub sort_descending: bool,
}

impl ListQuery {
    pub fn normalized(
        page: Option<u64>,
        page_size: Option<u64>,
        search: Option<String>,
        order_by: Option<String>,
        sort_descending: bool,
        allowed_sort: &[&str],
        default_order: &str,
    ) -> Self {
        let page = page.unwrap_or(1).max(1);
        let page_size = page_size
            .unwrap_or(umami_core::constants::DEFAULT_PAGE_SIZE)
            .min(umami_core::constants::MAX_PAGING_RESULTS);
        let order_by = order_by
            .filter(|o| allowed_sort.contains(&o.as_str()))
            .or_else(|| Some(default_order.to_string()));
        Self {
            page,
            page_size,
            search: search.filter(|s| !s.is_empty()),
            order_by,
            sort_descending,
        }
    }

    pub fn offset(&self) -> i64 {
        page_offset(self.page, self.page_size)
    }

    pub fn limit(&self) -> i64 {
        page_limit(self.page_size)
    }
}

pub fn row_str_opt(r: &sqlx::sqlite::SqliteRow, col: &str) -> Option<String> {
    r.try_get::<Option<String>, _>(col).ok().flatten()
}

pub fn row_pg_str_opt(r: &sqlx::postgres::PgRow, col: &str) -> Option<String> {
    r.try_get::<Option<String>, _>(col).ok().flatten()
}

#[derive(Debug, Clone)]
pub struct EntityOwner {
    pub id: Uuid,
    pub kind: &'static str, // "website" | "link" | "pixel" | "board"
    pub user_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
}

pub fn page_limit(size: u64) -> i64 {
    i64::try_from(size.min(umami_core::constants::MAX_PAGING_RESULTS)).unwrap_or(i64::MAX)
}

pub fn page_offset(page: u64, size: u64) -> i64 {
    page.saturating_sub(1)
        .checked_mul(size.min(umami_core::constants::MAX_PAGING_RESULTS))
        .and_then(|offset| i64::try_from(offset).ok())
        .unwrap_or(i64::MAX)
}
