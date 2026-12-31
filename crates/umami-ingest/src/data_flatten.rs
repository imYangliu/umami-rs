use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;
use umami_core::constants::data_type;

const MAX_DATA_DEPTH: usize = 32;
const MAX_DATA_NUMBER: f64 = 1e15;
const MAX_REVENUE: i64 = 100_000_000_000_000;
const MAX_KEY_LEN: usize = 500;
const MAX_STR_LEN: usize = 500;

static DATETIME_RE: OnceLock<Regex> = OnceLock::new();

pub fn is_valid_date_str(s: &str) -> bool {
    let re = DATETIME_RE.get_or_init(|| {
        Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{3})?(Z|\+[0-9]{2}:[0-9]{2})$").unwrap()
    });
    re.is_match(s) && DateTime::parse_from_rfc3339(s).is_ok()
}

pub fn has_formula_trigger(s: &str) -> bool {
    matches!(s.chars().next(), Some('=' | '+' | '-' | '@' | '\t' | '\r'))
}

pub fn validate_data_payload(
    value: &Value,
    depth: usize,
    in_array: bool,
) -> Result<(), &'static str> {
    match value {
        Value::Number(n) => {
            if !in_array
                && n.as_f64()
                    .is_none_or(|f| !f.is_finite() || f.abs() >= MAX_DATA_NUMBER)
            {
                return Err("Number is out of range.");
            }
            Ok(())
        }
        Value::Array(arr) => {
            if depth > MAX_DATA_DEPTH {
                return Err("Data must not be nested more than 32 levels.");
            }
            for item in arr {
                validate_data_payload(item, depth + 1, true)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            if depth > MAX_DATA_DEPTH {
                return Err("Data must not be nested more than 32 levels.");
            }
            for item in map.values() {
                validate_data_payload(item, depth + 1, in_array)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn is_revenue_out_of_range(data: &Map<String, Value>) -> bool {
    let Some(rev_v) = data.get("revenue") else {
        return false;
    };
    let Some(curr_s) = data.get("currency").and_then(Value::as_str) else {
        return false;
    };
    if curr_s.trim().is_empty() {
        return false;
    }
    if let Some(amount) = decimal_amount(rev_v) {
        return amount >= rust_decimal::Decimal::from(MAX_REVENUE);
    }
    // A numeric string may exceed Decimal's range. Never turn overflow into a missing sale.
    rev_v
        .as_str()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .is_some_and(|r| r >= MAX_REVENUE as f64)
}

fn decimal_amount(value: &Value) -> Option<rust_decimal::Decimal> {
    use rust_decimal::Decimal;
    let raw = match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_owned(),
        _ => return None,
    };
    Decimal::from_str_exact(&raw)
        .or_else(|_| Decimal::from_scientific(&raw))
        .ok()
}

pub fn extract_revenue(data: &Map<String, Value>) -> Option<(String, rust_decimal::Decimal)> {
    use rust_decimal::{Decimal, RoundingStrategy};
    let curr = data.get("currency")?.as_str()?.trim();
    if curr.is_empty() {
        return None;
    }
    let amount = decimal_amount(data.get("revenue")?)?;
    if amount <= Decimal::ZERO || amount >= Decimal::from(MAX_REVENUE) {
        return None;
    }
    Some((
        truncate(curr, 10).to_string(),
        amount.round_dp_with_strategy(4, RoundingStrategy::MidpointAwayFromZero),
    ))
}

pub fn truncate(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

#[derive(Debug, Clone)]
pub struct FlattenedKV {
    pub data_key: String,
    pub string_value: Option<String>,
    pub number_value: Option<f64>,
    pub date_value: Option<DateTime<Utc>>,
    pub data_type: i32,
}

/// Flattens nested JSON objects into dot-separated key-value rows matching `flattenJSON` in `src/lib/data.ts`.
pub fn flatten_json(map: &Map<String, Value>) -> Vec<FlattenedKV> {
    let mut out = Vec::new();
    flatten_into(map, "", &mut out);
    out
}

fn flatten_into(map: &Map<String, Value>, prefix: &str, out: &mut Vec<FlattenedKV>) {
    for (k, v) in map {
        let full_key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if let Value::Object(child) = v {
            flatten_into(child, &full_key, out);
            continue;
        }
        let dk = truncate(&full_key, MAX_KEY_LEN).to_string();
        let kv = match v {
            Value::Number(n) => {
                let f = n.as_f64().unwrap_or(0.0);
                FlattenedKV {
                    data_key: dk,
                    string_value: Some(truncate(&format!("{f:.4}"), MAX_STR_LEN).to_string()),
                    number_value: Some(f),
                    date_value: None,
                    data_type: data_type::NUMBER,
                }
            }
            Value::Bool(b) => FlattenedKV {
                data_key: dk,
                string_value: Some(if *b { "true" } else { "false" }.to_string()),
                number_value: None,
                date_value: None,
                data_type: data_type::BOOLEAN,
            },
            Value::String(s) => {
                if is_valid_date_str(s) {
                    let dt = DateTime::parse_from_rfc3339(s)
                        .ok()
                        .map(|d| d.with_timezone(&Utc));
                    let iso = dt
                        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                        .unwrap_or_else(|| s.clone());
                    FlattenedKV {
                        data_key: dk,
                        string_value: Some(truncate(&iso, MAX_STR_LEN).to_string()),
                        number_value: None,
                        date_value: dt,
                        data_type: data_type::DATE,
                    }
                } else {
                    FlattenedKV {
                        data_key: dk,
                        string_value: Some(truncate(s, MAX_STR_LEN).to_string()),
                        number_value: None,
                        date_value: None,
                        data_type: data_type::STRING,
                    }
                }
            }
            Value::Array(_) => {
                let s = v.to_string();
                let sv = if s.chars().count() > MAX_STR_LEN {
                    None
                } else {
                    Some(s)
                };
                FlattenedKV {
                    data_key: dk,
                    string_value: sv,
                    number_value: None,
                    date_value: None,
                    data_type: data_type::ARRAY,
                }
            }
            Value::Null => FlattenedKV {
                data_key: dk,
                string_value: None,
                number_value: None,
                date_value: None,
                data_type: data_type::STRING,
            },
            Value::Object(_) => unreachable!(),
        };
        out.push(kv);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn revenue_rounds_decimal_midpoints_and_checks_oversized_strings() {
        for (amount, expected) in [("1.2344499999999999999", "1.2344"), ("1.23445", "1.2345")] {
            let data = json!({"currency":"USD","revenue":amount});
            assert_eq!(
                extract_revenue(data.as_object().unwrap())
                    .unwrap()
                    .1
                    .to_string(),
                expected
            );
        }
        let huge = json!({"currency":"USD","revenue":"1e100"});
        assert!(is_revenue_out_of_range(huge.as_object().unwrap()));
    }
}
