use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use uuid::Uuid;

use crate::data_flatten::truncate;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorFrame {
    pub filename: String,
    pub function: String,
    pub line: i64,
    pub column: i64,
}

pub struct NormalizedError {
    pub issue_id: Uuid,
    pub fingerprint: String,
    pub name: String,
    pub message: String,
    pub stack: String,
    pub frames: Vec<ErrorFrame>,
    pub tags: Map<String, Value>,
    pub url_path: String,
    pub release: String,
    pub environment: String,
}

pub fn scrub_error_text(value: &str, limit: usize) -> String {
    static URL_RE: OnceLock<Regex> = OnceLock::new();
    static EMAIL_RE: OnceLock<Regex> = OnceLock::new();
    static JWT_RE: OnceLock<Regex> = OnceLock::new();
    static SECRET_RE: OnceLock<Regex> = OnceLock::new();

    static HEADER_RE: OnceLock<Regex> = OnceLock::new();
    let s = HEADER_RE
        .get_or_init(|| {
            Regex::new(r"(?i)\b(authorization|(?:set-)?cookie)\s*[:=][^\r\n]*").unwrap()
        })
        .replace_all(value, "$1=[redacted]");
    let s = URL_RE
        .get_or_init(|| Regex::new(r"https?://[^\s)]+").unwrap())
        .replace_all(&s, |caps: &regex::Captures| {
            let u = &caps[0];
            static LOC_RE: OnceLock<Regex> = OnceLock::new();
            let loc_m = LOC_RE
                .get_or_init(|| Regex::new(r":\d+:\d+$").unwrap())
                .find(u);
            let loc = loc_m.map(|m| m.as_str()).unwrap_or("");
            let base = if let Some(m) = loc_m {
                &u[..m.start()]
            } else {
                u
            };
            if let Ok(parsed) = url::Url::parse(base) {
                let origin = parsed.origin().ascii_serialization();
                format!("{origin}{}{loc}", parsed.path())
            } else {
                "[url]".to_string()
            }
        });
    let s = EMAIL_RE
        .get_or_init(|| Regex::new(r"(?i)[\w.+-]+@[\w.-]+\.[a-z]{2,}").unwrap())
        .replace_all(&s, "[email]");
    let s = JWT_RE
        .get_or_init(|| Regex::new(r"\beyJ[\w-]+\.[\w-]+\.[\w-]+\b").unwrap())
        .replace_all(&s, "[token]");
    let s = SECRET_RE
        .get_or_init(|| {
            Regex::new(r"(?i)\b(password|secret|token|authorization|api[_-]?key)\s*[:=]\s*[^\s,;]+")
                .unwrap()
        })
        .replace_all(&s, "$1=[redacted]");
    truncate(&s, limit).to_string()
}

pub fn error_page_path(value: &str) -> String {
    if let Ok(parsed) = url::Url::parse(value) {
        return scrub_error_text(parsed.path(), 500);
    }
    let base = url::Url::parse("https://localhost").unwrap();
    if let Ok(parsed) = base.join(value) {
        return scrub_error_text(parsed.path(), 500);
    }
    "/".to_string()
}

fn scrub_nested_tag(value: &Value, bad: &Regex) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| !bad.is_match(k))
                .map(|(k, v)| (scrub_error_text(k, 50), scrub_nested_tag(v, bad)))
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| scrub_nested_tag(v, bad)).collect())
        }
        Value::String(s) => Value::String(scrub_error_text(s, 200)),
        other => other.clone(),
    }
}

pub fn scrub_error_tags(tags: &Map<String, Value>) -> Map<String, Value> {
    static BAD_KEY_RE: OnceLock<Regex> = OnceLock::new();
    let bad = BAD_KEY_RE.get_or_init(|| {
        Regex::new(r"(?i)password|secret|token|authorization|cookie|email|api.?key").unwrap()
    });
    let mut out = Map::new();
    for (k, v) in tags.iter().take(20) {
        if bad.is_match(k) {
            continue;
        }
        let val_str = match v {
            Value::String(s) => scrub_error_text(s, 200),
            other => truncate(&scrub_nested_tag(other, bad).to_string(), 200).to_owned(),
        };
        out.insert(scrub_error_text(k, 50), Value::String(val_str));
    }
    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keep the existing typed call interface"
)]
pub fn normalize_error(
    website_id: Uuid,
    name: &str,
    message: &str,
    stack: &str,
    url_raw: &str,
    release: &str,
    environment: &str,
    tags: &Map<String, Value>,
    custom_fingerprint: Option<&[String]>,
) -> NormalizedError {
    static FRAME_RE: OnceLock<Regex> = OnceLock::new();
    static HASH_RE: OnceLock<Regex> = OnceLock::new();
    static UUID_RE: OnceLock<Regex> = OnceLock::new();
    static NUM_RE: OnceLock<Regex> = OnceLock::new();

    let clean_stack = scrub_error_text(stack, 16_000);
    let frame_re = FRAME_RE.get_or_init(|| {
        Regex::new(
            r"^(?:at\s+)?(?:(.*?)\s*[@(])?((?:https?://|/|webpack:|file:)[^\s]*?):(\d+):(\d+)\)?$",
        )
        .unwrap()
    });
    let mut frames = Vec::new();
    for line in clean_stack.lines().take(51) {
        if let Some(caps) = frame_re.captures(line.trim()) {
            let line_num = caps.get(3).and_then(|m| m.as_str().parse::<i64>().ok());
            let col_num = caps.get(4).and_then(|m| m.as_str().parse::<i64>().ok());
            if let (Some(l), Some(c)) = (line_num, col_num) {
                frames.push(ErrorFrame {
                    filename: caps[2].to_string(),
                    function: caps
                        .get(1)
                        .map(|m| m.as_str().trim().to_string())
                        .unwrap_or_default(),
                    line: l,
                    column: c,
                });
                if frames.len() == 50 {
                    break;
                }
            }
        }
    }

    let clean_name = scrub_error_text(name, 200);
    let clean_message = scrub_error_text(message, 2000);

    let components: Value = if let Some(fp) = custom_fingerprint {
        let mut arr = vec![json!("custom")];
        for v in fp {
            arr.push(json!(scrub_error_text(v, 200)));
        }
        Value::Array(arr)
    } else if !frames.is_empty() {
        let hash_re = HASH_RE.get_or_init(|| Regex::new(r"(?i)[.-][a-f\d]{8,}(?:\.)").unwrap());
        let mut arr = vec![json!(clean_name)];
        for f in frames.iter().take(10) {
            let stripped = hash_re.replace_all(&f.filename, ".");
            arr.push(json!([stripped, f.function, f.line, f.column]));
        }
        Value::Array(arr)
    } else {
        let m1 = UUID_RE
            .get_or_init(|| Regex::new(r"(?i)\b[0-9a-f]{8}-[0-9a-f-]{27,}\b").unwrap())
            .replace_all(&clean_message, "<id>");
        let m2 = NUM_RE
            .get_or_init(|| Regex::new(r"\b\d+\b").unwrap())
            .replace_all(&m1, "<n>");
        json!([clean_name, m2])
    };

    let fp_input = json!([1, components]).to_string();
    let mut hasher = Sha256::new();
    hasher.update(fp_input.as_bytes());
    let fingerprint = hex::encode(hasher.finalize());
    let issue_id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("{website_id}:1:{fingerprint}").as_bytes(),
    );

    NormalizedError {
        issue_id,
        fingerprint,
        name: clean_name,
        message: clean_message,
        stack: clean_stack,
        frames,
        tags: scrub_error_tags(tags),
        url_path: error_page_path(url_raw),
        release: scrub_error_text(release, 100),
        environment: scrub_error_text(environment, 50),
    }
}

#[test]
fn scrubs_entire_headers_and_nested_tags_before_truncation() {
    let headers = "Authorization: Bearer private1\nCookie: sid=private2; key=private3\nSet-Cookie: sid=private4; Path=/";
    assert!(!scrub_error_text(headers, 200).contains("private"));
    let tags = json!({"request": [{"password":"private5","description":headers,"method":"POST"}]});
    let result = scrub_error_tags(tags.as_object().unwrap());
    let request = result["request"].as_str().unwrap();
    assert!(!request.contains("private"));
    assert!(request.contains("POST"));
}
