use serde_json::{Map, Value};
use uuid::Uuid;

pub fn new_uuid(use_v7: bool) -> Uuid {
    if use_v7 {
        Uuid::now_v7()
    } else {
        Uuid::new_v4()
    }
}

/// Normalizes Umami board types (`"open"` -> `"mixed"`).
pub fn normalize_board_type(t: &str) -> Option<&'static str> {
    match t {
        "dashboard" => Some("dashboard"),
        "mixed" | "open" => Some("mixed"),
        "website" => Some("website"),
        "pixel" => Some("pixel"),
        "link" => Some("link"),
        _ => None,
    }
}

/// Extracts all referenced entity IDs from a board's `type` and `parameters` (`src/lib/boards.ts`).
#[derive(Debug, Default, Clone)]
pub struct BoardEntityIds {
    pub website_ids: Vec<Uuid>,
    pub pixel_ids: Vec<Uuid>,
    pub link_ids: Vec<Uuid>,
}

pub fn get_board_entity_ids(board_type: &str, params: &Value) -> BoardEntityIds {
    use std::collections::HashSet;
    let mut website_ids = HashSet::new();
    let mut pixel_ids = HashSet::new();
    let mut link_ids = HashSet::new();

    let add_typed = |entity_type: Option<&str>,
                     entity_id: Option<&str>,
                     ws: &mut HashSet<Uuid>,
                     px: &mut HashSet<Uuid>,
                     lk: &mut HashSet<Uuid>| {
        let Some(id_str) = entity_id else { return };
        let Ok(id) = Uuid::parse_str(id_str) else {
            return;
        };
        match entity_type {
            Some("website") => {
                ws.insert(id);
            }
            Some("pixel") => {
                px.insert(id);
            }
            Some("link") => {
                lk.insert(id);
            }
            _ => {}
        }
    };

    if let Some(obj) = params.as_object() {
        let ws_top = obj.get("websiteId").and_then(Value::as_str);
        let px_top = obj.get("pixelId").and_then(Value::as_str);
        let lk_top = obj.get("linkId").and_then(Value::as_str);

        match normalize_board_type(board_type) {
            Some("website") => add_typed(
                Some("website"),
                ws_top,
                &mut website_ids,
                &mut pixel_ids,
                &mut link_ids,
            ),
            Some("pixel") => add_typed(
                Some("pixel"),
                px_top,
                &mut website_ids,
                &mut pixel_ids,
                &mut link_ids,
            ),
            Some("link") => add_typed(
                Some("link"),
                lk_top,
                &mut website_ids,
                &mut pixel_ids,
                &mut link_ids,
            ),
            _ => {}
        }
        add_typed(
            Some("website"),
            ws_top,
            &mut website_ids,
            &mut pixel_ids,
            &mut link_ids,
        );
        add_typed(
            Some("pixel"),
            px_top,
            &mut website_ids,
            &mut pixel_ids,
            &mut link_ids,
        );
        add_typed(
            Some("link"),
            lk_top,
            &mut website_ids,
            &mut pixel_ids,
            &mut link_ids,
        );

        if let Some(rows) = obj.get("rows").and_then(Value::as_array) {
            for row in rows {
                if let Some(cols) = row.get("columns").and_then(Value::as_array) {
                    for col in cols {
                        if let Some(comp) = col.get("component").and_then(Value::as_object) {
                            let et = comp.get("entityType").and_then(Value::as_str);
                            let eid = comp.get("entityId").and_then(Value::as_str);
                            if et.is_some() && eid.is_some() {
                                add_typed(et, eid, &mut website_ids, &mut pixel_ids, &mut link_ids);
                            } else if let Some(wid) = comp.get("websiteId").and_then(Value::as_str)
                            {
                                add_typed(
                                    Some("website"),
                                    Some(wid),
                                    &mut website_ids,
                                    &mut pixel_ids,
                                    &mut link_ids,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    BoardEntityIds {
        website_ids: website_ids.into_iter().collect(),
        pixel_ids: pixel_ids.into_iter().collect(),
        link_ids: link_ids.into_iter().collect(),
    }
}

/// Extracts `replayConfig` normalized fields matching `src/lib/recorder.ts`.
pub fn normalize_recorder_config(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return Value::Object(Map::new());
    };
    let mut out = Map::new();
    if obj.get("replayEnabled").and_then(Value::as_bool) == Some(true) {
        out.insert("replayEnabled".into(), Value::Bool(true));
    }
    if obj.get("heatmapEnabled").and_then(Value::as_bool) == Some(true) {
        out.insert("heatmapEnabled".into(), Value::Bool(true));
    }
    if let Some(v) = obj.get("sampleRate").and_then(Value::as_f64)
        && let Some(n) = serde_json::Number::from_f64(v)
    {
        out.insert("sampleRate".into(), Value::Number(n));
    }
    if let Some(v) = obj.get("heatmapSampleRate").and_then(Value::as_f64)
        && let Some(n) = serde_json::Number::from_f64(v)
    {
        out.insert("heatmapSampleRate".into(), Value::Number(n));
    }
    if let Some(s) = obj.get("maskLevel").and_then(Value::as_str)
        && (s == "strict" || s == "moderate")
    {
        out.insert("maskLevel".into(), Value::String(s.to_string()));
    }
    if let Some(v) = obj.get("maxDuration").and_then(Value::as_f64)
        && v.is_finite()
    {
        out.insert(
            "maxDuration".into(),
            Value::Number((v.round() as i64).into()),
        );
    }
    if let Some(s) = obj.get("blockSelector").and_then(Value::as_str) {
        out.insert("blockSelector".into(), Value::String(s.to_string()));
    }
    Value::Object(out)
}

pub fn is_recorder_enabled(config: &Value) -> bool {
    let c = normalize_recorder_config(config);
    c.get("replayEnabled").and_then(Value::as_bool) == Some(true)
        || c.get("heatmapEnabled").and_then(Value::as_bool) == Some(true)
}

/// Validates redirect/link URLs (`isValidLinkUrl` in `src/lib/url.ts`).
pub fn is_valid_link_url(raw: &str, cloud_mode: bool) -> bool {
    validated_link_url(raw, cloud_mode).is_some()
}

pub fn validated_link_url(raw: &str, cloud_mode: bool) -> Option<url::Url> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    // The URL parser discards an empty userinfo marker when canonicalizing.
    let (_, tail) = raw.trim().split_once(':')?;
    let authority = tail
        .trim_start_matches(['/', '\\'])
        .split(['/', '\\', '?', '#'])
        .next()?;
    if authority.contains('@') {
        return None;
    }
    let url = url::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    if cloud_mode && !matches!(url.host(), Some(url::Host::Domain(host)) if host != "localhost") {
        return None;
    }
    Some(url)
}

#[test]
fn short_links_reject_userinfo_and_controls_and_use_canonical_destinations() {
    for raw in [
        "https://@example.com",
        "https://user:pass@example.com",
        "https://example.com/\n",
    ] {
        assert!(validated_link_url(raw, false).is_none());
    }
    assert_eq!(
        validated_link_url("https://EXAMPLE.com/a b?contact=a@b", false)
            .unwrap()
            .as_str(),
        "https://example.com/a%20b?contact=a@b"
    );
}
