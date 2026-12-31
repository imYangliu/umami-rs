use std::net::IpAddr;
use std::path::Path;
use std::sync::OnceLock;

use http::HeaderMap;
use ipnet::IpNet;
use percent_encoding::percent_decode_str;
use regex::Regex;
use umami_core::AppConfig;

static BOT_RE: OnceLock<Regex> = OnceLock::new();

pub fn is_bot(ua: &str) -> bool {
    if ua.trim().is_empty() {
        return false;
    }
    let re = BOT_RE.get_or_init(|| {
        Regex::new(r"(?i)(bot|crawl|spider|slurp|mediapartners|facebookexternalhit|bingpreview|lighthouse|pingdom|headlesschrome|phantomjs|puppeteer|playwright|curl/|wget/|python-requests|go-http-client|java/|apache-httpclient|okhttp|postman|insomnia|uptime|monitor|check|preview|scanner|scraper|wget|fetch|httpie)").unwrap()
    });
    re.is_match(ua)
}

const IP_HEADERS: &[&str] = &[
    "true-client-ip",
    "cf-connecting-ip",
    "fastly-client-ip",
    "x-nf-client-connection-ip",
    "do-connecting-ip",
    "x-real-ip",
    "x-appengine-user-ip",
    "x-forwarded-for",
    "forwarded",
    "x-client-ip",
    "x-cluster-client-ip",
    "x-forwarded",
];

pub fn strip_port(ip: &str) -> &str {
    let ip = ip.trim();
    if ip.starts_with('[')
        && let Some(end) = ip.find(']')
    {
        return &ip[1..end];
    }
    // IPv4:port
    if ip.matches(':').count() == 1
        && let Some(idx) = ip.rfind(':')
    {
        return &ip[..idx];
    }
    ip
}

fn normalize_ip(raw: &str) -> String {
    let s = strip_port(raw);
    if let Ok(addr) = s.parse::<IpAddr>() {
        if let IpAddr::V6(v6) = addr
            && let Some(v4) = v6.to_ipv4_mapped()
        {
            return v4.to_string();
        }
        return addr.to_string();
    }
    s.to_string()
}

fn parse_ip_header_value(name_lower: &str, val: &str) -> Option<String> {
    let val = val.trim();
    if val.is_empty() {
        return None;
    }
    if name_lower == "x-forwarded-for" {
        val.split(',')
            .map(str::trim)
            .find(|s| !s.is_empty())
            .map(normalize_ip)
    } else if name_lower == "forwarded" {
        for elem in val.split(',') {
            for param in elem.split(';') {
                let p = param.trim();
                if p.len() > 4 && p[..4].eq_ignore_ascii_case("for=") {
                    let node = p[4..].trim().trim_matches('"');
                    if !node.is_empty()
                        && !node.eq_ignore_ascii_case("unknown")
                        && !node.starts_with('_')
                    {
                        return Some(normalize_ip(node));
                    }
                }
            }
        }
        None
    } else {
        Some(normalize_ip(val))
    }
}

pub fn get_ip_address(
    headers: &HeaderMap,
    cloud_mode: bool,
    client_ip_header: Option<&str>,
) -> String {
    if let Some(custom) = client_ip_header.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = custom.to_ascii_lowercase();
        if let Some(v) = headers.get(lower.as_str()).and_then(|h| h.to_str().ok())
            && let Some(ip) = parse_ip_header_value(&lower, v)
        {
            return ip;
        }
    }
    if cloud_mode
        && let Some(v) = headers
            .get("x-umami-client-ip")
            .and_then(|h| h.to_str().ok())
        && let Some(ip) = parse_ip_header_value("x-umami-client-ip", v)
    {
        return ip;
    }
    for name in IP_HEADERS {
        let Some(val) = headers.get(*name).and_then(|h| h.to_str().ok()) else {
            continue;
        };
        if let Some(ip) = parse_ip_header_value(name, val) {
            return ip;
        }
    }
    String::new()
}

fn is_local_or_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

pub fn is_blocked_ip(ip: &str, config: &AppConfig) -> bool {
    if ip.is_empty() || config.ignore_ip.is_empty() {
        return false;
    }
    let clean = strip_port(ip);
    let parsed_client = clean.parse::<IpAddr>().ok();
    for entry in &config.ignore_ip {
        if entry == ip || entry == clean {
            return true;
        }
        if let (Some(addr), Ok(net)) = (parsed_client, entry.parse::<IpNet>())
            && net.contains(&addr)
        {
            return true;
        }
    }
    false
}

fn decode_component_opt(s: Option<String>) -> Option<String> {
    s.map(|v| {
        percent_decode_str(&v)
            .decode_utf8()
            .map(|c| c.into_owned())
            .unwrap_or(v)
    })
}

fn region_code(country: Option<&str>, region: Option<&str>) -> Option<String> {
    let (Some(c), Some(r)) = (country, region) else {
        return None;
    };
    if c.is_empty() || r.is_empty() {
        return None;
    }
    if r.contains('-') {
        Some(r.to_string())
    } else {
        Some(format!("{c}-{r}"))
    }
}

pub struct GeoLocation {
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
}

pub fn lookup_location(
    ip: &str,
    headers: &HeaderMap,
    skip_headers: bool,
    config: &AppConfig,
    geo_reader: Option<&maxminddb::Reader<Vec<u8>>>,
) -> Option<GeoLocation> {
    let clean = strip_port(ip);
    let addr: IpAddr = clean.parse().ok()?;
    if is_local_or_private(addr) {
        return None;
    }

    if !skip_headers && !config.skip_location_headers {
        let mut providers: Vec<(&str, &str, &str)> = Vec::with_capacity(5);
        if config.cloud_mode {
            providers.push((
                "x-umami-client-country",
                "x-umami-client-region",
                "x-umami-client-city",
            ));
        }
        providers.extend_from_slice(&[
            ("cf-ipcountry", "cf-region-code", "cf-ipcity"),
            (
                "x-vercel-ip-country",
                "x-vercel-ip-country-region",
                "x-vercel-ip-city",
            ),
            (
                "cloudfront-viewer-country",
                "cloudfront-viewer-country-region",
                "cloudfront-viewer-city",
            ),
            ("eo-ipcountry", "eo-region-code", "eo-ipcity"),
        ]);

        for (ch, rh, cih) in providers {
            if let Some(country) = headers
                .get(ch)
                .and_then(|h| h.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let region_raw = headers
                    .get(rh)
                    .and_then(|h| h.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let city_raw = headers
                    .get(cih)
                    .and_then(|h| h.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                return Some(GeoLocation {
                    country: decode_component_opt(Some(country.to_string())),
                    region: decode_component_opt(region_code(Some(country), region_raw)),
                    city: decode_component_opt(city_raw.map(ToString::to_string)),
                });
            }
        }
    }

    if let Some(reader) = geo_reader
        && let Ok(city_rec) = reader.lookup::<maxminddb::geoip2::City>(addr)
    {
        let country = city_rec
            .country
            .and_then(|c| c.iso_code)
            .or_else(|| city_rec.registered_country.and_then(|c| c.iso_code))
            .map(ToString::to_string);
        let region = city_rec
            .subdivisions
            .and_then(|subs| subs.into_iter().next())
            .and_then(|s| s.iso_code)
            .map(ToString::to_string);
        let city = city_rec
            .city
            .and_then(|c| c.names)
            .and_then(|m| m.get("en").copied())
            .map(ToString::to_string);
        let reg_code = region_code(country.as_deref(), region.as_deref());
        return Some(GeoLocation {
            country,
            region: reg_code,
            city,
        });
    }

    None
}

pub fn load_geo_reader(path: Option<&Path>) -> Option<maxminddb::Reader<Vec<u8>>> {
    let p = path?;
    if !p.exists() {
        return None;
    }
    maxminddb::Reader::open_readfile(p).ok()
}

/// Browser name detection aligned with `detect-browser` (`src/lib/constants.ts` `BROWSERS`).
pub fn detect_browser(ua: &str) -> Option<&'static str> {
    if ua.is_empty() {
        return None;
    }
    let u = ua.to_ascii_lowercase();
    if u.contains("edgios/") {
        return Some("edge-ios");
    }
    if u.contains("edga/") || u.contains("edg/") {
        return Some("edge-chromium");
    }
    if u.contains("edge/") {
        return Some("edge");
    }
    if u.contains("opr/") || u.contains("opera") {
        return Some("opera");
    }
    if u.contains("samsungbrowser/") {
        return Some("samsung");
    }
    if u.contains("yabrowser/") {
        return Some("yandexbrowser");
    }
    if u.contains("fxios/") {
        return Some("fxios");
    }
    if u.contains("firefox/") {
        return Some("firefox");
    }
    if u.contains("crios/") {
        return Some("crios");
    }
    if u.contains("instagram") {
        return Some("instagram");
    }
    if u.contains("fban/") || u.contains("fbav/") {
        return Some("facebook");
    }
    if u.contains("kakaotalk") {
        return Some("kakaotalk");
    }
    if u.contains("miuibrowser/") {
        return Some("miui");
    }
    if u.contains("chrome/") || u.contains("chromium/") {
        if u.contains("; wv)") || u.contains("webview") {
            return Some("chromium-webview");
        }
        return Some("chrome");
    }
    if u.contains("safari/") && !u.contains("android") {
        return Some("safari");
    }
    if u.contains("android") && u.contains("version/") {
        return Some("android");
    }
    if u.contains("iphone") || u.contains("ipad") {
        return Some("ios-webview");
    }
    if u.contains("trident/") || u.contains("msie ") {
        return Some("ie");
    }
    if u.contains("curl/") {
        return Some("curl");
    }
    None
}

/// OS detection aligned with `detect-browser` (`src/lib/detect.ts`).
pub fn detect_os(ua: &str) -> Option<&'static str> {
    if ua.is_empty() {
        return None;
    }
    let u = ua.to_ascii_lowercase();
    if u.contains("iphone") || u.contains("ipad") || u.contains("ipod") {
        return Some("iOS");
    }
    if u.contains("android") {
        return Some("Android OS");
    }
    if u.contains("cros") {
        return Some("Chrome OS");
    }
    if u.contains("windows nt 10") {
        return Some("Windows 10");
    }
    if u.contains("windows nt 6.3") {
        return Some("Windows 8.1");
    }
    if u.contains("windows nt 6.2") {
        return Some("Windows 8");
    }
    if u.contains("windows nt 6.1") {
        return Some("Windows 7");
    }
    if u.contains("windows") {
        return Some("Windows");
    }
    if u.contains("mac os x") || u.contains("macintosh") {
        return Some("Mac OS");
    }
    if u.contains("ubuntu") {
        return Some("Ubuntu");
    }
    if u.contains("fedora") {
        return Some("Fedora");
    }
    if u.contains("linux") {
        return Some("Linux");
    }
    None
}

/// Device detection matching `getDevice(userAgent, screen)` in `src/lib/detect.ts`.
pub fn detect_device(ua: &str, screen: Option<&str>) -> &'static str {
    let u = ua.to_ascii_lowercase();
    let dtype = if u.contains("ipad")
        || (u.contains("android") && !u.contains("mobile"))
        || u.contains("tablet")
    {
        "tablet"
    } else if u.contains("mobile")
        || u.contains("iphone")
        || u.contains("ipod")
        || u.contains("blackberry")
        || u.contains("iemobile")
    {
        "mobile"
    } else if u.contains("smart-tv") || u.contains("smarttv") || u.contains("appletv") {
        "smarttv"
    } else {
        "desktop"
    };

    if dtype == "desktop"
        && let Some(sc) = screen
        && let Some(w_str) = sc.split('x').next()
        && let Ok(w) = w_str.trim().parse::<u32>()
        && w > 0
        && w <= 1920
    {
        return "laptop";
    }
    dtype
}

pub struct ClientInfo {
    pub ip: String,
    pub user_agent: String,
    pub browser: Option<String>,
    pub os: Option<String>,
    pub device: Option<String>,
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keep the existing typed call interface"
)]
pub fn extract_client_info(
    headers: &HeaderMap,
    payload_ip: Option<&str>,
    payload_ua: Option<&str>,
    payload_browser: Option<&str>,
    payload_os: Option<&str>,
    payload_device: Option<&str>,
    payload_screen: Option<&str>,
    config: &AppConfig,
    geo_reader: Option<&maxminddb::Reader<Vec<u8>>>,
) -> ClientInfo {
    let ua = payload_ua
        .map(ToString::to_string)
        .or_else(|| {
            headers
                .get(http::header::USER_AGENT)
                .and_then(|h| h.to_str().ok())
                .map(ToString::to_string)
        })
        .unwrap_or_default();
    let ip = payload_ip.map(normalize_ip).unwrap_or_else(|| {
        get_ip_address(
            headers,
            config.cloud_mode,
            config.client_ip_header.as_deref(),
        )
    });
    let loc = lookup_location(&ip, headers, payload_ip.is_some(), config, geo_reader);
    let browser = payload_browser
        .map(ToString::to_string)
        .or_else(|| detect_browser(&ua).map(ToString::to_string));
    let os = payload_os
        .map(ToString::to_string)
        .or_else(|| detect_os(&ua).map(ToString::to_string));
    let device = payload_device
        .map(ToString::to_string)
        .or_else(|| Some(detect_device(&ua, payload_screen).to_string()));

    ClientInfo {
        ip,
        user_agent: ua,
        browser,
        os,
        device,
        country: loc.as_ref().and_then(|l| l.country.clone()),
        region: loc.as_ref().and_then(|l| l.region.clone()),
        city: loc.as_ref().and_then(|l| l.city.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn client_ip_header_takes_precedence_and_falls_back_when_blank() {
        let mut h = HeaderMap::new();
        h.insert("x-umami-client-ip", HeaderValue::from_static("1.2.3.4"));
        h.insert("x-real-ip", HeaderValue::from_static("9.8.7.6"));
        assert_eq!(
            get_ip_address(&h, false, Some("x-umami-client-ip")),
            "1.2.3.4"
        );
        assert_eq!(get_ip_address(&h, false, None), "9.8.7.6");

        h.insert("x-umami-client-ip", HeaderValue::from_static("   "));
        assert_eq!(
            get_ip_address(&h, false, Some("x-umami-client-ip")),
            "9.8.7.6"
        );
    }
}
