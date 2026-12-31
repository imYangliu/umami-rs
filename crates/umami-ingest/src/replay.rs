use std::collections::HashMap;
use std::io::{Read, Write};

use flate2::read::GzDecoder;
use serde_json::Value;

pub const RRWEB_EVENT_META: i64 = 4;
pub const RRWEB_EVENT_FULL_SNAPSHOT: i64 = 2;
pub const REPLAY_FRAGMENT_TYPE: &str = "umami:rrweb-event-fragment";

/// Compresses replay event JSON using Zstd (level 3, ~80%+ smaller than raw JSON).
pub fn compress_replay_events(events: &[Value]) -> Result<Vec<u8>, std::io::Error> {
    let raw = serde_json::to_vec(events)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut enc = zstd::Encoder::new(Vec::new(), 3)?;
    enc.write_all(&raw)?;
    enc.finish()
}

pub const MAX_DECOMPRESSED_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_RECORDING_BYTES: usize = 64 * 1024 * 1024;

pub fn decompress_replay_events(bytes: &[u8], remaining: &mut usize) -> Result<Vec<Value>, String> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let limit = MAX_DECOMPRESSED_BYTES.min(*remaining);
    let reader: Box<dyn Read + '_> = if bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        let mut decoder = zstd::Decoder::new(bytes).map_err(|e| e.to_string())?;
        decoder.window_log_max(23).map_err(|e| e.to_string())?;
        Box::new(decoder)
    } else if bytes.starts_with(&[0x1f, 0x8b]) {
        Box::new(GzDecoder::new(bytes))
    } else {
        Box::new(bytes)
    };
    let mut decoded = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut decoded)
        .map_err(|e| e.to_string())?;
    if decoded.len() > limit {
        return Err("Replay exceeds decoded byte limit".into());
    }
    *remaining -= decoded.len();
    serde_json::from_slice(&decoded).map_err(|e| e.to_string())
}

fn is_fragment(ev: &Value) -> Option<(&str, usize, usize, &str)> {
    if ev.get("type").and_then(Value::as_str) != Some(REPLAY_FRAGMENT_TYPE) {
        return None;
    }
    let data = ev.get("data")?.as_object()?;
    let id = data.get("id")?.as_str()?;
    let index = data.get("index")?.as_u64()? as usize;
    let total = data.get("total")?.as_u64()? as usize;
    let val = data.get("value")?.as_str()?;
    if total == 0 || index >= total {
        return None;
    }
    Some((id, index, total, val))
}

pub fn replay_event_count(events: &[Value]) -> i32 {
    events
        .iter()
        .map(|ev| match is_fragment(ev) {
            Some((_, 0, _, _)) => 1,
            Some(_) => 0,
            None => 1,
        })
        .sum()
}

pub fn has_full_snapshot(events: &[Value]) -> bool {
    events
        .iter()
        .any(|ev| ev.get("type").and_then(Value::as_i64) == Some(RRWEB_EVENT_FULL_SNAPSHOT))
}

pub fn get_replay_viewport(events: &[Value]) -> Option<(i32, i32)> {
    for ev in events {
        if ev.get("type").and_then(Value::as_i64) == Some(RRWEB_EVENT_META) {
            let w = ev
                .get("data")
                .and_then(|d| d.get("width"))
                .and_then(Value::as_f64);
            let h = ev
                .get("data")
                .and_then(|d| d.get("height"))
                .and_then(Value::as_f64);
            if let (Some(w), Some(h)) = (w, h)
                && w > 0.0
                && h > 0.0
                && w.is_finite()
                && h.is_finite()
            {
                return Some((w as i32, h as i32));
            }
        }
    }
    None
}

/// Restores fragmented rrweb events (`umami:rrweb-event-fragment`) matching `src/lib/replay.ts`.
pub fn restore_replay_fragments(events: Vec<Value>) -> Vec<Value> {
    let mut restored = Vec::with_capacity(events.len());
    let mut pending: HashMap<String, (usize, HashMap<usize, String>)> = HashMap::new();

    for ev in events {
        if let Some((id, index, total, val)) = is_fragment(&ev) {
            let entry = pending
                .entry(id.to_string())
                .or_insert_with(|| (total, HashMap::new()));
            if entry.0 != total {
                *entry = (total, HashMap::new());
            }
            entry.1.entry(index).or_insert_with(|| val.to_string());
            if entry.1.len() == total {
                let (_, parts) = pending.remove(id).unwrap();
                let mut combined = String::new();
                for i in 0..total {
                    if let Some(p) = parts.get(&i) {
                        combined.push_str(p);
                    }
                }
                if let Ok(parsed) = serde_json::from_str::<Value>(&combined) {
                    restored.push(parsed);
                }
            }
        } else {
            restored.push(ev);
        }
    }
    restored
}

pub fn normalize_replay_player_events(events: Vec<Value>) -> Vec<Value> {
    let mut valid: Vec<Value> = events
        .into_iter()
        .filter(|e| e.is_object() && e.get("type").map(|t| !t.is_null()).unwrap_or(false))
        .collect();

    let has_playable = valid.iter().any(|ev| {
        if ev.get("type").and_then(Value::as_i64) != Some(RRWEB_EVENT_FULL_SNAPSHOT) {
            return false;
        }
        let Some(node) = ev.get("data").and_then(|d| d.get("node")) else {
            return false;
        };
        node.get("type").and_then(Value::as_i64).is_some()
            && node.get("childNodes").and_then(Value::as_array).is_some()
    });
    if !has_playable {
        return Vec::new();
    }

    let first_ts = valid
        .iter()
        .find_map(|e| e.get("timestamp").and_then(Value::as_f64).map(|n| n as i64))
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    let mut last_ts = first_ts - 1;

    for ev in &mut valid {
        if let Some(ts) = ev.get("timestamp").and_then(Value::as_f64) {
            last_ts = ts as i64;
        } else {
            last_ts += 1;
            if let Some(obj) = ev.as_object_mut() {
                obj.insert("timestamp".into(), Value::Number(last_ts.into()));
            }
        }
    }

    if valid.len() == 1 {
        let mut dup = valid[0].clone();
        if let Some(obj) = dup.as_object_mut() {
            let ts = obj
                .get("timestamp")
                .and_then(Value::as_i64)
                .unwrap_or(last_ts);
            obj.insert("timestamp".into(), Value::Number((ts + 1).into()));
        }
        valid.push(dup);
    }
    valid
}

#[test]
fn replay_limits_apply_to_both_codecs_and_across_chunks() {
    let data = vec![b' '; MAX_DECOMPRESSED_BYTES + 1];
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(&data).unwrap();
    for bytes in [
        gzip.finish().unwrap(),
        zstd::encode_all(&data[..], 1).unwrap(),
    ] {
        let mut budget = MAX_RECORDING_BYTES;
        assert!(
            decompress_replay_events(&bytes, &mut budget)
                .unwrap_err()
                .contains("byte limit")
        );
    }
    let mut budget = 3;
    decompress_replay_events(b"[]", &mut budget).unwrap();
    assert!(decompress_replay_events(b"[]", &mut budget).is_err());
}
