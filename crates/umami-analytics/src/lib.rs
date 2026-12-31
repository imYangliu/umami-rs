//! Dynamic OLAP query engine (`QueryFilters` -> dual-dialect SQLite/PostgreSQL report queries).

pub mod core_stats;
pub mod events_sessions;
pub mod filters;
pub mod replays_errors;
pub mod reports;
pub mod sql_exec;

use chrono::{DateTime, Utc};
use umami_core::timezone::TimeUnit;

#[derive(Debug, Clone)]
pub struct DateRangeFilter {
    pub start_date: DateTime<Utc>,
    pub end_date: DateTime<Utc>,
    pub unit: TimeUnit,
    pub timezone: String,
}
