use chrono::{DateTime, Utc};
use serde_json::{Map, Number, Value};
use sqlx::{Column, Row, TypeInfo, ValueRef};
use umami_core::DatabaseBackendKind;
use umami_db::{DbError, DbPools};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum SqlArg {
    Uuid(Uuid),
    Str(String),
    OptStr(Option<String>),
    I32(i32),
    I64(i64),
    F64(f64),
    Bool(bool),
    DateTime(DateTime<Utc>),
}

/// Dual-dialect parameterized SQL builder generating `?` for SQLite and `$1, $2, ...` for PostgreSQL.
#[derive(Debug, Clone)]
pub struct SqlBuilder {
    pub kind: DatabaseBackendKind,
    pub args: Vec<SqlArg>,
}

impl SqlBuilder {
    pub fn new(kind: DatabaseBackendKind) -> Self {
        Self {
            kind,
            args: Vec::new(),
        }
    }

    pub fn is_pg(&self) -> bool {
        self.kind == DatabaseBackendKind::Postgres
    }

    pub fn bind(&mut self, arg: SqlArg) -> String {
        self.args.push(arg);
        if self.is_pg() {
            format!("${}", self.args.len())
        } else {
            format!("?{}", self.args.len())
        }
    }

    pub fn bind_uuid(&mut self, id: Uuid) -> String {
        self.bind(SqlArg::Uuid(id))
    }

    pub fn bind_dt(&mut self, dt: DateTime<Utc>) -> String {
        self.bind(SqlArg::DateTime(dt))
    }

    pub fn bind_str(&mut self, s: impl Into<String>) -> String {
        self.bind(SqlArg::Str(s.into()))
    }

    pub fn bind_i64(&mut self, n: i64) -> String {
        self.bind(SqlArg::I64(n))
    }

    pub fn bind_i32(&mut self, n: i32) -> String {
        self.bind(SqlArg::I32(n))
    }

    /// Time bucket expression returning ISO `YYYY-MM-DDTHH:MM:SSZ` wall-clock bucket in `timezone`.
    pub fn date_bucket(&mut self, col: &str, unit: &str, timezone: &str) -> String {
        let tz = umami_core::timezone::resolve_timezone(timezone);
        let tz_name = tz.name();
        let norm_unit = match unit {
            "minute" | "hour" | "day" | "month" | "year" => unit,
            _ => "day",
        };
        if self.is_pg() {
            let fmt = match norm_unit {
                "minute" => r#"YYYY-MM-DD"T"HH24:MI:00"Z""#,
                "hour" => r#"YYYY-MM-DD"T"HH24:00:00"Z""#,
                "day" => r#"YYYY-MM-DD"T"00:00:00"Z""#,
                "month" => r#"YYYY-MM-01"T"00:00:00"Z""#,
                "year" => r#"YYYY-01-01"T"00:00:00"Z""#,
                _ => r#"YYYY-MM-DD"T"00:00:00"Z""#,
            };
            format!("to_char(date_trunc('{norm_unit}', {col} AT TIME ZONE '{tz_name}'), '{fmt}')")
        } else {
            let up = self.bind_str(norm_unit);
            let tp = self.bind_str(tz_name);
            format!("umami_tz_bucket({col}, {up}, {tp})")
        }
    }

    /// Case-insensitive substring match (`ILIKE` on PG, `LOWER(col) LIKE LOWER(?)` on SQLite).
    pub fn ilike(&mut self, col: &str, pattern: &str) -> String {
        let p = self.bind_str(pattern);
        if self.is_pg() {
            format!("{col} ILIKE {p}")
        } else {
            format!("LOWER(COALESCE({col}, '')) LIKE LOWER({p})")
        }
    }

    pub fn not_ilike(&mut self, col: &str, pattern: &str) -> String {
        let p = self.bind_str(pattern);
        if self.is_pg() {
            format!("COALESCE({col}, '') NOT ILIKE {p}")
        } else {
            format!("LOWER(COALESCE({col}, '')) NOT LIKE LOWER({p})")
        }
    }

    /// Case-insensitive regex match (`~*` on PG, native Rust `REGEXP` UDF on SQLite).
    pub fn regexp(&mut self, col: &str, pattern: &str) -> String {
        let p = self.bind_str(pattern);
        if self.is_pg() {
            format!("COALESCE({col}, '') ~* {p}")
        } else {
            format!("COALESCE({col}, '') REGEXP {p}")
        }
    }

    pub fn not_regexp(&mut self, col: &str, pattern: &str) -> String {
        let p = self.bind_str(pattern);
        if self.is_pg() {
            format!("COALESCE({col}, '') !~* {p}")
        } else {
            format!("NOT (COALESCE({col}, '') REGEXP {p})")
        }
    }

    /// Difference in whole seconds: `col_end - col_start`.
    pub fn ts_diff_secs(&self, col_start: &str, col_end: &str) -> String {
        if self.is_pg() {
            format!("FLOOR(EXTRACT(EPOCH FROM ({col_end} - {col_start})))")
        } else {
            format!("CAST(({col_end} - {col_start}) / 1000 AS INTEGER)")
        }
    }

    /// Strip leading `www.` from hostname column.
    pub fn strip_www(&self, col: &str) -> String {
        if self.is_pg() {
            format!("REGEXP_REPLACE(COALESCE({col}, ''), '^www\\.', '')")
        } else {
            format!(
                "CASE WHEN COALESCE({col}, '') LIKE 'www.%' THEN SUBSTR({col}, 5) ELSE COALESCE({col}, '') END"
            )
        }
    }

    /// Day-of-week `0..=6` (0 = Sunday) in `timezone`.
    pub fn dow_expr(&mut self, col: &str, timezone: &str) -> String {
        let tz = umami_core::timezone::resolve_timezone(timezone);
        let tz_name = tz.name();
        if self.is_pg() {
            format!("CAST(EXTRACT(DOW FROM ({col} AT TIME ZONE '{tz_name}')) AS INTEGER)")
        } else {
            let tp = self.bind_str(tz_name);
            format!("umami_tz_dow({col}, {tp})")
        }
    }

    /// Hour-of-day `0..=23` in `timezone`.
    pub fn hour_expr(&mut self, col: &str, timezone: &str) -> String {
        let tz = umami_core::timezone::resolve_timezone(timezone);
        let tz_name = tz.name();
        if self.is_pg() {
            format!("CAST(EXTRACT(HOUR FROM ({col} AT TIME ZONE '{tz_name}')) AS INTEGER)")
        } else {
            let tp = self.bind_str(tz_name);
            format!("umami_tz_hour({col}, {tp})")
        }
    }
}

pub async fn query_maps(
    db: &DbPools,
    sql: &str,
    args: &[SqlArg],
) -> Result<Vec<Map<String, Value>>, DbError> {
    match db {
        DbPools::Sqlite { read_pool, .. } => {
            let mut q = sqlx::query(sql);
            for arg in args {
                q = match arg {
                    SqlArg::Uuid(u) => q.bind(u.to_string()),
                    SqlArg::Str(s) => q.bind(s.clone()),
                    SqlArg::OptStr(s) => q.bind(s.clone()),
                    SqlArg::I32(n) => q.bind(*n),
                    SqlArg::I64(n) => q.bind(*n),
                    SqlArg::F64(f) => q.bind(*f),
                    SqlArg::Bool(b) => q.bind(i64::from(*b)),
                    SqlArg::DateTime(dt) => q.bind(dt.timestamp_millis()),
                };
            }
            let rows = q.fetch_all(read_pool).await?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let mut map = Map::new();
                for (i, col) in row.columns().iter().enumerate() {
                    let vref = row.try_get_raw(i)?;
                    let val = if vref.is_null() {
                        Value::Null
                    } else {
                        let tname = col.type_info().name();
                        match tname {
                            "INTEGER" | "INT" | "BIGINT" => row
                                .try_get::<i64, _>(i)
                                .map(|n| Value::Number(n.into()))
                                .unwrap_or(Value::Null),
                            "REAL" | "FLOAT" | "DOUBLE" | "NUMERIC" => Value::Number(
                                Number::from_f64(row.try_get::<f64, _>(i)?).ok_or_else(|| {
                                    DbError::Data("Invalid numeric result".into())
                                })?,
                            ),
                            "BOOLEAN" | "BOOL" => row
                                .try_get::<i64, _>(i)
                                .map(|n| Value::Bool(n != 0))
                                .unwrap_or(Value::Null),
                            _ => {
                                if let Ok(s) = row.try_get::<String, _>(i) {
                                    Value::String(s)
                                } else if let Ok(n) = row.try_get::<i64, _>(i) {
                                    Value::Number(n.into())
                                } else if let Ok(f) = row.try_get::<f64, _>(i) {
                                    Number::from_f64(f)
                                        .map(Value::Number)
                                        .unwrap_or(Value::Null)
                                } else {
                                    Value::Null
                                }
                            }
                        }
                    };
                    map.insert(col.name().to_string(), val);
                }
                out.push(map);
            }
            Ok(out)
        }
        DbPools::Postgres { pool } => {
            let mut q = sqlx::query(sql);
            for arg in args {
                q = match arg {
                    SqlArg::Uuid(u) => q.bind(*u),
                    SqlArg::Str(s) => q.bind(s.clone()),
                    SqlArg::OptStr(s) => q.bind(s.clone()),
                    SqlArg::I32(n) => q.bind(*n),
                    SqlArg::I64(n) => q.bind(*n),
                    SqlArg::F64(f) => q.bind(*f),
                    SqlArg::Bool(b) => q.bind(*b),
                    SqlArg::DateTime(dt) => q.bind(*dt),
                };
            }
            let rows = q.fetch_all(pool).await?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let mut map = Map::new();
                for (i, col) in row.columns().iter().enumerate() {
                    let vref = row.try_get_raw(i)?;
                    let val = if vref.is_null() {
                        Value::Null
                    } else {
                        let tname = col.type_info().name();
                        match tname {
                            "UUID" => row
                                .try_get::<Uuid, _>(i)
                                .map(|u| Value::String(u.to_string()))
                                .unwrap_or(Value::Null),
                            "INT2" => row
                                .try_get::<i16, _>(i)
                                .map(|n| Value::Number(i64::from(n).into()))
                                .unwrap_or(Value::Null),
                            "INT4" => row
                                .try_get::<i32, _>(i)
                                .map(|n| Value::Number(i64::from(n).into()))
                                .unwrap_or(Value::Null),
                            "INT8" => row
                                .try_get::<i64, _>(i)
                                .map(|n| Value::Number(n.into()))
                                .unwrap_or(Value::Null),
                            "FLOAT4" => row
                                .try_get::<f32, _>(i)
                                .ok()
                                .and_then(|f| Number::from_f64(f64::from(f)))
                                .map(Value::Number)
                                .unwrap_or(Value::Null),
                            "FLOAT8" => row
                                .try_get::<f64, _>(i)
                                .ok()
                                .and_then(Number::from_f64)
                                .map(Value::Number)
                                .unwrap_or(Value::Null),
                            "NUMERIC" => {
                                use rust_decimal::prelude::ToPrimitive;
                                let value = row.try_get::<rust_decimal::Decimal, _>(i)?;
                                Value::Number(
                                    value.to_f64().and_then(Number::from_f64).ok_or_else(|| {
                                        DbError::Data("Invalid numeric result".into())
                                    })?,
                                )
                            }
                            "BOOL" => row
                                .try_get::<bool, _>(i)
                                .map(Value::Bool)
                                .unwrap_or(Value::Null),
                            "TIMESTAMPTZ" => row
                                .try_get::<DateTime<Utc>, _>(i)
                                .map(|d| {
                                    Value::String(
                                        d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                                    )
                                })
                                .unwrap_or(Value::Null),
                            "JSONB" | "JSON" => row.try_get::<Value, _>(i).unwrap_or(Value::Null),
                            _ => row
                                .try_get::<String, _>(i)
                                .map(Value::String)
                                .unwrap_or(Value::Null),
                        }
                    };
                    map.insert(col.name().to_string(), val);
                }
                out.push(map);
            }
            Ok(out)
        }
    }
}

pub fn val_i64(m: &Map<String, Value>, k: &str) -> i64 {
    match m.get(k) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s
            .parse::<i64>()
            .or_else(|_| s.parse::<f64>().map(|f| f as i64))
            .unwrap_or(0),
        _ => 0,
    }
}

pub fn val_f64(m: &Map<String, Value>, k: &str) -> f64 {
    match m.get(k) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}
