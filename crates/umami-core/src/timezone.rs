use std::str::FromStr;

use chrono::{DateTime, Datelike, Timelike, Utc};
use chrono_tz::Tz;

use crate::constants::TIMEZONE_LEGACY;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeUnit {
    Minute,
    Hour,
    Day,
    Month,
    Year,
}

impl TimeUnit {
    pub fn parse(unit: &str) -> Option<Self> {
        match unit.trim().to_ascii_lowercase().as_str() {
            "minute" => Some(Self::Minute),
            "hour" => Some(Self::Hour),
            "day" => Some(Self::Day),
            "month" => Some(Self::Month),
            "year" => Some(Self::Year),
            _ => None,
        }
    }

    pub fn as_pg_str(self) -> &'static str {
        match self {
            Self::Minute => "minute",
            Self::Hour => "hour",
            Self::Day => "day",
            Self::Month => "month",
            Self::Year => "year",
        }
    }
}

/// Resolves IANA timezone names including Umami's legacy timezone map (`TIMEZONE_LEGACY`),
/// falling back to `Tz::UTC` if unrecognized.
pub fn resolve_timezone(tz_name: &str) -> Tz {
    let trimmed = tz_name.trim();
    if trimmed.is_empty() {
        return Tz::UTC;
    }
    if let Ok(tz) = Tz::from_str(trimmed) {
        return tz;
    }
    for (legacy, modern) in TIMEZONE_LEGACY {
        if legacy.eq_ignore_ascii_case(trimmed)
            && let Ok(tz) = Tz::from_str(modern)
        {
            return tz;
        }
    }
    Tz::UTC
}

/// Truncates a UTC millisecond timestamp into a wall-clock time bucket string
/// (`YYYY-MM-DDTHH:MM:SSZ`) in the requested IANA timezone, matching PostgreSQL's
/// `DATE_FORMATS` in `src/lib/prisma.ts`.
pub fn format_tz_bucket(ts_ms: i64, unit: TimeUnit, tz: Tz) -> Option<String> {
    let utc_dt = DateTime::<Utc>::from_timestamp_millis(ts_ms)?;
    let local = utc_dt.with_timezone(&tz);

    let (y, m, d, hh, mm) = match unit {
        TimeUnit::Year => (local.year(), 1, 1, 0, 0),
        TimeUnit::Month => (local.year(), local.month(), 1, 0, 0),
        TimeUnit::Day => (local.year(), local.month(), local.day(), 0, 0),
        TimeUnit::Hour => (local.year(), local.month(), local.day(), local.hour(), 0),
        TimeUnit::Minute => (
            local.year(),
            local.month(),
            local.day(),
            local.hour(),
            local.minute(),
        ),
    };

    Some(format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:00Z"))
}

/// Day of week `0..=6` (`0 = Sunday`, matching PostgreSQL `EXTRACT(DOW FROM ts AT TIME ZONE tz)`).
pub fn tz_day_of_week(ts_ms: i64, tz: Tz) -> Option<i64> {
    let utc_dt = DateTime::<Utc>::from_timestamp_millis(ts_ms)?;
    let local = utc_dt.with_timezone(&tz);
    Some(local.weekday().num_days_from_sunday() as i64)
}

/// Hour of day `0..=23` in the given timezone (`EXTRACT(HOUR FROM ts AT TIME ZONE tz)`).
pub fn tz_hour_of_day(ts_ms: i64, tz: Tz) -> Option<i64> {
    let utc_dt = DateTime::<Utc>::from_timestamp_millis(ts_ms)?;
    let local = utc_dt.with_timezone(&tz);
    Some(local.hour() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn shanghai_day_bucket_crosses_utc_midnight_correctly() {
        // 2026-01-01 18:30:00 UTC == 2026-01-02 02:30:00 Asia/Shanghai
        let ts_ms = Utc
            .with_ymd_and_hms(2026, 1, 1, 18, 30, 0)
            .unwrap()
            .timestamp_millis();
        // Also tests legacy alias "Asia/Chongqing" -> "Asia/Shanghai"
        let tz = resolve_timezone("Asia/Chongqing");
        assert_eq!(
            format_tz_bucket(ts_ms, TimeUnit::Day, tz).as_deref(),
            Some("2026-01-02T00:00:00Z")
        );
        assert_eq!(
            format_tz_bucket(ts_ms, TimeUnit::Hour, tz).as_deref(),
            Some("2026-01-02T02:00:00Z")
        );
        assert_eq!(tz_hour_of_day(ts_ms, tz), Some(2));
    }
}
