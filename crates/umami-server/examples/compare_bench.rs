use std::process::Command;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Barrier;
use url::Url;
use uuid::Uuid;

const BENCH_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn sample_container_mem(container: Option<&str>) -> String {
    let Some(name) = container.filter(|s| !s.is_empty()) else {
        return "n/a".to_string();
    };
    Command::new("docker")
        .args(["stats", "--no-stream", "--format", "{{.MemUsage}}", name])
        .output()
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if s.is_empty() { "n/a".to_string() } else { s }
        })
        .unwrap_or_else(|_| "n/a".to_string())
}

struct TargetAddr {
    host: String,
    port: u16,
    connect_addr: String,
    host_header: String,
}

impl TargetAddr {
    fn parse(raw_url: &str) -> Self {
        let u = Url::parse(raw_url).expect("invalid BENCH_URL");
        let host = u.host_str().expect("BENCH_URL missing host").to_string();
        let port = u.port_or_known_default().expect("BENCH_URL missing port");
        let connect_addr = format!("{host}:{port}");
        let host_header =
            if (u.scheme() == "http" && port == 80) || (u.scheme() == "https" && port == 443) {
                host.clone()
            } else {
                format!("{host}:{port}")
            };
        Self {
            host,
            port,
            connect_addr,
            host_header,
        }
    }
}

struct KeepAliveClient {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl KeepAliveClient {
    async fn connect(addr: &str) -> Result<Self, String> {
        let stream = TcpStream::connect(addr)
            .await
            .map_err(|e| format!("connect: {e}"))?;
        let _ = stream.set_nodelay(true);
        Ok(Self {
            stream,
            buf: Vec::with_capacity(8192),
        })
    }

    async fn send(&mut self, req: &[u8]) -> Result<(u16, Vec<u8>), String> {
        self.stream
            .write_all(req)
            .await
            .map_err(|e| format!("write: {e}"))?;

        let header_end = loop {
            if let Some(pos) = find_subslice(&self.buf, b"\r\n\r\n") {
                break pos;
            }
            let mut tmp = [0u8; 4096];
            let n = self
                .stream
                .read(&mut tmp)
                .await
                .map_err(|e| format!("read header: {e}"))?;
            if n == 0 {
                return Err("eof before headers".to_string());
            }
            self.buf.extend_from_slice(&tmp[..n]);
        };

        let header_str = std::str::from_utf8(&self.buf[..header_end]).map_err(|e| e.to_string())?;
        let mut lines = header_str.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("bad status line: {status_line}"))?;

        let mut content_length: Option<usize> = None;
        let mut is_chunked = false;
        let mut close_conn = false;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                let val = v.trim();
                if key.eq_ignore_ascii_case("content-length") {
                    content_length = val.parse::<usize>().ok();
                } else if key.eq_ignore_ascii_case("transfer-encoding")
                    && val.to_ascii_lowercase().contains("chunked")
                {
                    is_chunked = true;
                } else if key.eq_ignore_ascii_case("connection")
                    && val.eq_ignore_ascii_case("close")
                {
                    close_conn = true;
                }
            }
        }

        let body_start = header_end + 4;
        self.buf.drain(..body_start);

        let body = if is_chunked {
            self.read_chunked_body().await?
        } else if let Some(len) = content_length {
            while self.buf.len() < len {
                let mut tmp = [0u8; 8192];
                let n = self
                    .stream
                    .read(&mut tmp)
                    .await
                    .map_err(|e| format!("read body: {e}"))?;
                if n == 0 {
                    return Err("eof before content-length".to_string());
                }
                self.buf.extend_from_slice(&tmp[..n]);
            }
            self.buf.drain(..len).collect()
        } else if close_conn {
            let mut out = std::mem::take(&mut self.buf);
            self.stream
                .read_to_end(&mut out)
                .await
                .map_err(|e| format!("read close body: {e}"))?;
            out
        } else {
            Vec::new()
        };

        if close_conn {
            return Err(format!("connection closed:{status}"));
        }
        Ok((status, body))
    }

    async fn read_chunked_body(&mut self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let line_end = loop {
                if let Some(pos) = find_subslice(&self.buf, b"\r\n") {
                    break pos;
                }
                let mut tmp = [0u8; 4096];
                let n = self
                    .stream
                    .read(&mut tmp)
                    .await
                    .map_err(|e| format!("read chunk size: {e}"))?;
                if n == 0 {
                    return Err("eof in chunk size".to_string());
                }
                self.buf.extend_from_slice(&tmp[..n]);
            };
            let size_line =
                std::str::from_utf8(&self.buf[..line_end]).map_err(|e| e.to_string())?;
            let hex_part = size_line.split(';').next().unwrap_or("").trim();
            let chunk_size =
                usize::from_str_radix(hex_part, 16).map_err(|e| format!("bad chunk size: {e}"))?;
            self.buf.drain(..line_end + 2);

            if chunk_size == 0 {
                while self.buf.len() < 2 {
                    let mut tmp = [0u8; 64];
                    let n = self
                        .stream
                        .read(&mut tmp)
                        .await
                        .map_err(|e| format!("read trailer: {e}"))?;
                    if n == 0 {
                        return Err("eof in chunk trailer".to_string());
                    }
                    self.buf.extend_from_slice(&tmp[..n]);
                }
                self.buf.drain(..2);
                break;
            }

            let need = chunk_size + 2;
            while self.buf.len() < need {
                let mut tmp = [0u8; 8192];
                let n = self
                    .stream
                    .read(&mut tmp)
                    .await
                    .map_err(|e| format!("read chunk data: {e}"))?;
                if n == 0 {
                    return Err("eof in chunk data".to_string());
                }
                self.buf.extend_from_slice(&tmp[..n]);
            }
            out.extend_from_slice(&self.buf[..chunk_size]);
            self.buf.drain(..need);
        }
        Ok(out)
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn build_request(
    host_header: &str,
    method: &str,
    path: &str,
    auth_token: Option<&str>,
    body: Option<&str>,
    user_agent: Option<&str>,
) -> Vec<u8> {
    let mut s = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: keep-alive\r\nAccept-Encoding: identity\r\n"
    );
    if let Some(ua) = user_agent {
        s.push_str(&format!("User-Agent: {ua}\r\n"));
    }
    if let Some(tok) = auth_token {
        s.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if let Some(b) = body {
        s.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}",
            b.len()
        ));
    } else {
        s.push_str("Content-Length: 0\r\n\r\n");
    }
    s.into_bytes()
}

#[derive(Debug, Clone)]
struct BenchResult {
    name: String,
    concurrency: usize,
    requests: usize,
    errors: usize,
    rps: f64,
    avg_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
    extra: String,
}

fn summarize(
    name: &str,
    concurrency: usize,
    duration: Duration,
    mut latencies_us: Vec<u64>,
    errors: usize,
    extra: String,
) -> BenchResult {
    latencies_us.sort_unstable();
    let requests = latencies_us.len();
    let duration_s = duration.as_secs_f64().max(1e-6);
    let rps = requests as f64 / duration_s;
    let avg_ms = if requests == 0 {
        0.0
    } else {
        latencies_us.iter().copied().sum::<u64>() as f64 / requests as f64 / 1000.0
    };
    let pct = |p: f64| -> f64 {
        if requests == 0 {
            return 0.0;
        }
        let idx = ((requests - 1) as f64 * p).round() as usize;
        latencies_us[idx.min(requests - 1)] as f64 / 1000.0
    };
    BenchResult {
        name: name.to_string(),
        concurrency,
        requests,
        errors,
        rps,
        avg_ms,
        p50_ms: pct(0.50),
        p95_ms: pct(0.95),
        p99_ms: pct(0.99),
        max_ms: latencies_us.last().copied().unwrap_or(0) as f64 / 1000.0,
        extra,
    }
}

fn print_result_row(r: &BenchResult) {
    println!(
        "| {:<36} | {:>3} | {:>7} | {:>10.1} | {:>7.2} | {:>7.2} | {:>7.2} | {:>7.2} | {:>7.2} | {:>4} | {} |",
        r.name,
        r.concurrency,
        r.requests,
        r.rps,
        r.avg_ms,
        r.p50_ms,
        r.p95_ms,
        r.p99_ms,
        r.max_ms,
        r.errors,
        r.extra
    );
}

async fn run_load_test(
    name: &str,
    addr: &str,
    concurrency: usize,
    warmup: Duration,
    duration: Duration,
    requests: Arc<Vec<Vec<u8>>>,
    events_per_req: usize,
) -> BenchResult {
    let addr = addr.to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let record = Arc::new(AtomicBool::new(false));
    let rr = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(concurrency + 1));

    let mut handles = Vec::with_capacity(concurrency);
    for _ in 0..concurrency {
        let addr = addr.clone();
        let stop = stop.clone();
        let record = record.clone();
        let rr = rr.clone();
        let barrier = barrier.clone();
        let requests = requests.clone();
        handles.push(tokio::spawn(async move {
            let mut client = KeepAliveClient::connect(&addr).await.ok();
            let mut lats = Vec::with_capacity(1024);
            let mut errs = 0usize;
            barrier.wait().await;

            while !stop.load(Ordering::Relaxed) {
                if client.is_none() {
                    client = KeepAliveClient::connect(&addr).await.ok();
                    if client.is_none() {
                        if record.load(Ordering::Relaxed) {
                            errs += 1;
                        }
                        tokio::time::sleep(Duration::from_millis(2)).await;
                        continue;
                    }
                }
                let idx = rr.fetch_add(1, Ordering::Relaxed) % requests.len();
                let req = &requests[idx];
                let t0 = Instant::now();
                let res = client.as_mut().unwrap().send(req).await;
                let us = t0.elapsed().as_micros() as u64;
                let is_rec = record.load(Ordering::Relaxed);
                match res {
                    Ok((st, _)) if (200..=299).contains(&st) => {
                        if is_rec {
                            lats.push(us);
                        }
                    }
                    Err(msg) if msg == "connection closed:200" => {
                        if is_rec {
                            lats.push(us);
                        }
                        client = None;
                    }
                    _ => {
                        if is_rec {
                            errs += 1;
                        }
                        client = None;
                    }
                }
            }
            (lats, errs)
        }));
    }

    barrier.wait().await;
    if !warmup.is_zero() {
        tokio::time::sleep(warmup).await;
    }
    record.store(true, Ordering::Relaxed);
    let t_start = Instant::now();
    tokio::time::sleep(duration).await;
    stop.store(true, Ordering::Relaxed);
    let elapsed = t_start.elapsed();

    let mut all_lats = Vec::new();
    let mut all_errs = 0usize;
    for h in handles {
        let (l, e) = h.await.unwrap();
        all_lats.extend(l);
        all_errs += e;
    }
    let extra = if events_per_req > 1 {
        let ev_s = (all_lats.len() * events_per_req) as f64 / elapsed.as_secs_f64().max(1e-6);
        format!("{ev_s:.0} events/s")
    } else {
        String::new()
    };
    summarize(name, concurrency, elapsed, all_lats, all_errs, extra)
}

async fn login_admin(target: &TargetAddr) -> String {
    let mut client = KeepAliveClient::connect(&target.connect_addr)
        .await
        .unwrap();
    let body = json!({ "username": "admin", "password": "umami" }).to_string();
    let req = build_request(
        &target.host_header,
        "POST",
        "/api/auth/login",
        None,
        Some(&body),
        None,
    );
    let (st, resp) = client.send(&req).await.unwrap();
    assert_eq!(st, 200, "login failed: {}", String::from_utf8_lossy(&resp));
    let v: Value = serde_json::from_slice(&resp).unwrap();
    v["token"].as_str().unwrap().to_string()
}

async fn create_website(target: &TargetAddr, token: &str, name: &str, domain: &str) -> String {
    let mut client = KeepAliveClient::connect(&target.connect_addr)
        .await
        .unwrap();
    let body = json!({ "name": name, "domain": domain }).to_string();
    let req = build_request(
        &target.host_header,
        "POST",
        "/api/websites",
        Some(token),
        Some(&body),
        None,
    );
    let (st, resp) = client.send(&req).await.unwrap();
    assert_eq!(
        st,
        200,
        "create website failed: {}",
        String::from_utf8_lossy(&resp)
    );
    let v: Value = serde_json::from_slice(&resp).unwrap();
    v["id"].as_str().unwrap().to_string()
}

fn make_send_requests(host_header: &str, website_id: &str, count: usize) -> Vec<Vec<u8>> {
    let paths = [
        "/",
        "/pricing",
        "/docs",
        "/blog/rust-analytics",
        "/signup",
        "/features",
    ];
    let refs = [
        "",
        "https://google.com/search?q=umami",
        "https://github.com/umami-software/umami",
        "https://news.ycombinator.com/",
    ];
    (0..count)
        .map(|i| {
            let path = paths[i % paths.len()];
            let referrer = refs[i % refs.len()];
            let body = json!({
                "type": "event",
                "payload": {
                    "website": website_id,
                    "hostname": "bench.example.com",
                    "language": "en-US",
                    "referrer": referrer,
                    "screen": "1920x1080",
                    "title": format!("Bench Page {path}"),
                    "url": path,
                    "id": format!("visitor-{}", i % 10_000),
                }
            })
            .to_string();
            build_request(
                host_header,
                "POST",
                "/api/send",
                None,
                Some(&body),
                Some(BENCH_USER_AGENT),
            )
        })
        .collect()
}

fn make_batch_requests(
    host_header: &str,
    website_id: &str,
    count: usize,
    batch_len: usize,
) -> Vec<Vec<u8>> {
    let paths = ["/", "/pricing", "/docs", "/blog", "/signup", "/checkout"];
    (0..count)
        .map(|i| {
            let items: Vec<Value> = (0..batch_len)
                .map(|j| {
                    let path = paths[(i + j) % paths.len()];
                    json!({
                        "type": "event",
                        "payload": {
                            "website": website_id,
                            "hostname": "bench.example.com",
                            "language": "en-US",
                            "referrer": "https://google.com/",
                            "screen": "1440x900",
                            "title": format!("Batch {path}"),
                            "url": path,
                            "id": format!("batch-visitor-{}", (i * batch_len + j) % 10_000),
                        }
                    })
                })
                .collect();
            let body = serde_json::to_string(&items).unwrap();
            build_request(
                host_header,
                "POST",
                "/api/batch",
                None,
                Some(&body),
                Some(BENCH_USER_AGENT),
            )
        })
        .collect()
}

struct XorShift64(u64);
impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[(self.next() as usize) % items.len()]
    }
}

enum BenchDb {
    Postgres(PgPool),
    Sqlite(SqlitePool),
}

impl BenchDb {
    async fn connect(url: &str) -> Self {
        if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            let opts = PgConnectOptions::from_str(url).expect("invalid BENCH_DB_URL (pg)");
            let pool = PgPoolOptions::new()
                .max_connections(2)
                .connect_with(opts)
                .await
                .expect("failed to connect pg BENCH_DB_URL");
            Self::Postgres(pool)
        } else {
            let opts = SqliteConnectOptions::from_str(url)
                .expect("invalid BENCH_DB_URL (sqlite)")
                .journal_mode(SqliteJournalMode::Wal)
                .busy_timeout(Duration::from_secs(10));
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(opts)
                .await
                .expect("failed to connect sqlite BENCH_DB_URL");
            Self::Sqlite(pool)
        }
    }

    async fn count_events(&self, website_id: &str) -> i64 {
        match self {
            Self::Postgres(pool) => {
                let wid = Uuid::parse_str(website_id).unwrap();
                let (cnt,): (i64,) =
                    sqlx::query_as("SELECT COUNT(*) FROM website_event WHERE website_id = $1")
                        .bind(wid)
                        .fetch_one(pool)
                        .await
                        .unwrap();
                cnt
            }
            Self::Sqlite(pool) => {
                let (cnt,): (i64,) =
                    sqlx::query_as("SELECT COUNT(*) FROM website_event WHERE website_id = ?")
                        .bind(website_id)
                        .fetch_one(pool)
                        .await
                        .unwrap();
                cnt
            }
        }
    }

    async fn seed_dataset(
        &self,
        website_id: &str,
        sessions: usize,
        total_events: usize,
        now_ms: i64,
    ) -> (i64, i64) {
        let thirty_days_ms = 30_i64 * 24 * 60 * 60 * 1000;
        let start_ms = now_ms - thirty_days_ms;
        let mut rng = XorShift64(0x9e37_79b9_7f4a_7c15);

        let browsers = ["chrome", "safari", "firefox", "edge"];
        let os_list = ["Mac OS", "Windows 10", "iOS", "Android", "Linux"];
        let devices = ["desktop", "desktop", "mobile", "laptop", "tablet"];
        let countries = ["US", "US", "CN", "DE", "JP", "GB", "FR", "CA"];
        let langs = ["en-US", "zh-CN", "de-DE", "ja-JP", "en-GB"];
        let paths = [
            "/",
            "/pricing",
            "/docs",
            "/docs/getting-started",
            "/blog/rust-rewrite",
            "/signup",
            "/checkout",
            "/dashboard",
        ];
        let refs: [Option<&str>; 5] = [
            None,
            Some("google.com"),
            Some("github.com"),
            Some("news.ycombinator.com"),
            Some("x.com"),
        ];
        let utm_sources: [Option<&str>; 4] =
            [None, Some("google"), Some("newsletter"), Some("twitter")];

        let mut session_ids = Vec::with_capacity(sessions);
        let mut session_ts = Vec::with_capacity(sessions);

        match self {
            Self::Postgres(pool) => {
                let wid = Uuid::parse_str(website_id).unwrap();
                let mut tx = pool.begin().await.unwrap();
                let mut i = 0;
                while i < sessions {
                    let end = (i + 500).min(sessions);
                    let mut qb = sqlx::QueryBuilder::new(
                        "INSERT INTO session (session_id, website_id, browser, os, device, screen, language, country, region, city, distinct_id, created_at) ",
                    );
                    let chunk = i..end;
                    let rows: Vec<_> = chunk
                        .map(|idx| {
                            let sid = Uuid::new_v4();
                            let ts = start_ms + (rng.next() % (thirty_days_ms as u64)) as i64;
                            session_ids.push(sid);
                            session_ts.push(ts);
                            (
                                sid,
                                *rng.pick(&browsers),
                                *rng.pick(&os_list),
                                *rng.pick(&devices),
                                *rng.pick(&langs),
                                *rng.pick(&countries),
                                format!("user-{}", idx % 4000),
                                DateTime::<Utc>::from_timestamp_millis(ts).unwrap(),
                            )
                        })
                        .collect();
                    qb.push_values(rows, |mut b, r| {
                        b.push_bind(r.0)
                            .push_bind(wid)
                            .push_bind(r.1)
                            .push_bind(r.2)
                            .push_bind(r.3)
                            .push_bind("1920x1080")
                            .push_bind(r.4)
                            .push_bind(r.5)
                            .push_bind("CA")
                            .push_bind("San Francisco")
                            .push_bind(r.6)
                            .push_bind(r.7);
                    });
                    qb.build().execute(&mut *tx).await.unwrap();
                    i = end;
                }
                tx.commit().await.unwrap();

                let mut inserted = 0usize;
                while inserted < total_events {
                    let end = (inserted + 500).min(total_events);
                    let mut tx = pool.begin().await.unwrap();
                    let mut ev_rows = Vec::with_capacity(end - inserted);
                    let mut ed_rows = Vec::new();
                    let mut rev_rows = Vec::new();
                    for idx in inserted..end {
                        let s_idx = idx % sessions;
                        let sid = session_ids[s_idx];
                        let base_ts = session_ts[s_idx];
                        let step = (idx / sessions) as i64;
                        let ev_ts = (base_ts + step * 45_000).min(now_ms);
                        let ev_dt = DateTime::<Utc>::from_timestamp_millis(ev_ts).unwrap();
                        let visit_id =
                            Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{sid}:v0").as_bytes());
                        let ev_id = Uuid::new_v4();
                        let (ev_type, path, ev_name): (i32, &str, Option<&str>) = match step {
                            0 => (1, "/", None),
                            1 if idx % 3 == 0 => (1, "/signup", None),
                            2 if idx % 5 == 0 => (1, "/checkout", None),
                            3 if idx % 7 == 0 => (2, "/checkout", Some("purchase")),
                            _ => (1, *rng.pick(&paths), None),
                        };
                        let ref_dom = *rng.pick(&refs);
                        let utm_src = *rng.pick(&utm_sources);
                        ev_rows.push((
                            ev_id,
                            sid,
                            visit_id,
                            ev_dt,
                            path,
                            ref_dom,
                            utm_src,
                            ev_type,
                            ev_name,
                            format!("Page {path}"),
                        ));
                        if ev_name == Some("purchase") {
                            ed_rows.push((Uuid::new_v4(), ev_id, ev_dt));
                            rev_rows.push((Uuid::new_v4(), sid, ev_id, ev_dt));
                        }
                    }
                    let mut qb = sqlx::QueryBuilder::new(
                        "INSERT INTO website_event (event_id, website_id, session_id, visit_id, created_at, url_path, referrer_domain, utm_source, event_type, event_name, hostname, page_title) ",
                    );
                    qb.push_values(ev_rows, |mut b, r| {
                        b.push_bind(r.0)
                            .push_bind(wid)
                            .push_bind(r.1)
                            .push_bind(r.2)
                            .push_bind(r.3)
                            .push_bind(r.4)
                            .push_bind(r.5)
                            .push_bind(r.6)
                            .push_bind(r.7)
                            .push_bind(r.8)
                            .push_bind("bench.example.com")
                            .push_bind(r.9);
                    });
                    qb.build().execute(&mut *tx).await.unwrap();

                    if !ed_rows.is_empty() {
                        let mut qb_ed = sqlx::QueryBuilder::new(
                            "INSERT INTO event_data (event_data_id, website_id, website_event_id, data_key, string_value, data_type, created_at) ",
                        );
                        qb_ed.push_values(ed_rows, |mut b, r| {
                            b.push_bind(r.0)
                                .push_bind(wid)
                                .push_bind(r.1)
                                .push_bind("plan")
                                .push_bind("pro")
                                .push_bind(1_i32)
                                .push_bind(r.2);
                        });
                        qb_ed.build().execute(&mut *tx).await.unwrap();

                        let mut qb_rev = sqlx::QueryBuilder::new(
                            "INSERT INTO revenue (revenue_id, website_id, session_id, event_id, event_name, currency, revenue, created_at) ",
                        );
                        qb_rev.push_values(rev_rows, |mut b, r| {
                            b.push_bind(r.0)
                                .push_bind(wid)
                                .push_bind(r.1)
                                .push_bind(r.2)
                                .push_bind("purchase")
                                .push_bind("USD")
                                .push_bind(49.0_f64)
                                .push_bind(r.3);
                        });
                        qb_rev.build().execute(&mut *tx).await.unwrap();
                    }
                    tx.commit().await.unwrap();
                    inserted = end;
                }
                sqlx::query("ANALYZE;").execute(pool).await.unwrap();
            }
            Self::Sqlite(pool) => {
                let mut tx = pool.begin().await.unwrap();
                let mut i = 0;
                while i < sessions {
                    let end = (i + 250).min(sessions);
                    let mut qb = sqlx::QueryBuilder::new(
                        "INSERT INTO session (session_id, website_id, browser, os, device, screen, language, country, region, city, distinct_id, created_at) ",
                    );
                    let rows: Vec<_> = (i..end)
                        .map(|idx| {
                            let sid = Uuid::new_v4();
                            let ts = start_ms + (rng.next() % (thirty_days_ms as u64)) as i64;
                            session_ids.push(sid);
                            session_ts.push(ts);
                            (
                                sid.to_string(),
                                *rng.pick(&browsers),
                                *rng.pick(&os_list),
                                *rng.pick(&devices),
                                *rng.pick(&langs),
                                *rng.pick(&countries),
                                format!("user-{}", idx % 4000),
                                ts,
                            )
                        })
                        .collect();
                    qb.push_values(rows, |mut b, r| {
                        b.push_bind(r.0)
                            .push_bind(website_id)
                            .push_bind(r.1)
                            .push_bind(r.2)
                            .push_bind(r.3)
                            .push_bind("1920x1080")
                            .push_bind(r.4)
                            .push_bind(r.5)
                            .push_bind("CA")
                            .push_bind("San Francisco")
                            .push_bind(r.6)
                            .push_bind(r.7);
                    });
                    qb.build().execute(&mut *tx).await.unwrap();
                    i = end;
                }
                tx.commit().await.unwrap();

                let mut inserted = 0usize;
                while inserted < total_events {
                    let end = (inserted + 250).min(total_events);
                    let mut tx = pool.begin().await.unwrap();
                    let mut ev_rows = Vec::with_capacity(end - inserted);
                    let mut ed_rows = Vec::new();
                    let mut rev_rows = Vec::new();
                    for idx in inserted..end {
                        let s_idx = idx % sessions;
                        let sid = session_ids[s_idx];
                        let base_ts = session_ts[s_idx];
                        let step = (idx / sessions) as i64;
                        let ev_ts = (base_ts + step * 45_000).min(now_ms);
                        let visit_id =
                            Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{sid}:v0").as_bytes());
                        let ev_id = Uuid::new_v4();
                        let (ev_type, path, ev_name): (i32, &str, Option<&str>) = match step {
                            0 => (1, "/", None),
                            1 if idx % 3 == 0 => (1, "/signup", None),
                            2 if idx % 5 == 0 => (1, "/checkout", None),
                            3 if idx % 7 == 0 => (2, "/checkout", Some("purchase")),
                            _ => (1, *rng.pick(&paths), None),
                        };
                        let ref_dom = *rng.pick(&refs);
                        let utm_src = *rng.pick(&utm_sources);
                        ev_rows.push((
                            ev_id.to_string(),
                            sid.to_string(),
                            visit_id.to_string(),
                            ev_ts,
                            path,
                            ref_dom,
                            utm_src,
                            ev_type,
                            ev_name,
                            format!("Page {path}"),
                        ));
                        if ev_name == Some("purchase") {
                            ed_rows.push((Uuid::new_v4().to_string(), ev_id.to_string(), ev_ts));
                            rev_rows.push((
                                Uuid::new_v4().to_string(),
                                sid.to_string(),
                                ev_id.to_string(),
                                ev_ts,
                            ));
                        }
                    }
                    let mut qb = sqlx::QueryBuilder::new(
                        "INSERT INTO website_event (event_id, website_id, session_id, visit_id, created_at, url_path, referrer_domain, utm_source, event_type, event_name, hostname, page_title) ",
                    );
                    qb.push_values(ev_rows, |mut b, r| {
                        b.push_bind(r.0)
                            .push_bind(website_id)
                            .push_bind(r.1)
                            .push_bind(r.2)
                            .push_bind(r.3)
                            .push_bind(r.4)
                            .push_bind(r.5)
                            .push_bind(r.6)
                            .push_bind(r.7)
                            .push_bind(r.8)
                            .push_bind("bench.example.com")
                            .push_bind(r.9);
                    });
                    qb.build().execute(&mut *tx).await.unwrap();

                    if !ed_rows.is_empty() {
                        let mut qb_ed = sqlx::QueryBuilder::new(
                            "INSERT INTO event_data (event_data_id, website_id, website_event_id, data_key, string_value, data_type, created_at) ",
                        );
                        qb_ed.push_values(ed_rows, |mut b, r| {
                            b.push_bind(r.0)
                                .push_bind(website_id)
                                .push_bind(r.1)
                                .push_bind("plan")
                                .push_bind("pro")
                                .push_bind(1_i32)
                                .push_bind(r.2);
                        });
                        qb_ed.build().execute(&mut *tx).await.unwrap();

                        let mut qb_rev = sqlx::QueryBuilder::new(
                            "INSERT INTO revenue (revenue_id, website_id, session_id, event_id, event_name, currency, revenue, created_at) ",
                        );
                        qb_rev.push_values(rev_rows, |mut b, r| {
                            b.push_bind(r.0)
                                .push_bind(website_id)
                                .push_bind(r.1)
                                .push_bind(r.2)
                                .push_bind("purchase")
                                .push_bind("USD")
                                .push_bind(49.0_f64)
                                .push_bind(r.3);
                        });
                        qb_rev.build().execute(&mut *tx).await.unwrap();
                    }
                    tx.commit().await.unwrap();
                    inserted = end;
                }
                sqlx::query("PRAGMA wal_checkpoint(TRUNCATE);")
                    .execute(pool)
                    .await
                    .unwrap();
                sqlx::query("ANALYZE;").execute(pool).await.unwrap();
            }
        }

        (start_ms, now_ms)
    }

    async fn close(self) {
        match self {
            Self::Postgres(pool) => pool.close().await,
            Self::Sqlite(pool) => pool.close().await,
        }
    }
}

async fn smoke_check(target: &TargetAddr, tok: &str, wid: &str, start_ms: i64, end_ms: i64) {
    let mut client = KeepAliveClient::connect(&target.connect_addr)
        .await
        .unwrap();
    let funnel_body = json!({
        "websiteId": wid,
        "type": "funnel",
        "filters": { "startAt": start_ms, "endAt": end_ms },
        "parameters": {
            "window": 60,
            "steps": [
                { "type": "path", "value": "/" },
                { "type": "path", "value": "/signup" },
                { "type": "path", "value": "/checkout" }
            ]
        }
    })
    .to_string();
    let retention_body = json!({
        "websiteId": wid,
        "type": "retention",
        "filters": { "startAt": start_ms, "endAt": end_ms, "timezone": "Asia/Shanghai" },
        "parameters": {}
    })
    .to_string();
    let checks = vec![
        ("GET", "/api/heartbeat".to_string(), None, None),
        (
            "GET",
            format!("/api/websites/{wid}/active"),
            Some(tok),
            None,
        ),
        (
            "GET",
            format!("/api/websites/{wid}/stats?startAt={start_ms}&endAt={end_ms}"),
            Some(tok),
            None,
        ),
        (
            "GET",
            format!(
                "/api/websites/{wid}/pageviews?startAt={start_ms}&endAt={end_ms}&unit=day&timezone=Asia%2FShanghai"
            ),
            Some(tok),
            None,
        ),
        (
            "GET",
            format!("/api/websites/{wid}/metrics?startAt={start_ms}&endAt={end_ms}&type=path"),
            Some(tok),
            None,
        ),
        (
            "GET",
            format!("/api/websites/{wid}/metrics?startAt={start_ms}&endAt={end_ms}&type=channel"),
            Some(tok),
            None,
        ),
        (
            "GET",
            format!("/api/websites/{wid}/events?startAt={start_ms}&endAt={end_ms}&pageSize=20"),
            Some(tok),
            None,
        ),
        (
            "POST",
            "/api/reports/funnel".to_string(),
            Some(tok),
            Some(funnel_body),
        ),
        (
            "POST",
            "/api/reports/retention".to_string(),
            Some(tok),
            Some(retention_body),
        ),
    ];
    let mut failures = Vec::new();
    for (method, path, auth, body) in checks {
        let req = build_request(
            &target.host_header,
            method,
            &path,
            auth,
            body.as_deref(),
            None,
        );
        match client.send(&req).await {
            Ok((200, _)) => println!("  [OK] {method} {path}"),
            Ok((st, resp)) => {
                let preview = String::from_utf8_lossy(&resp);
                let msg = format!("{method} {path} -> HTTP {st}: {preview}");
                eprintln!("  [FAIL] {msg}");
                failures.push(msg);
            }
            Err(e) => {
                let msg = format!("{method} {path} -> ERR: {e}");
                eprintln!("  [FAIL] {msg}");
                failures.push(msg);
            }
        }
    }
    if !failures.is_empty() {
        panic!("smoke check failed ({} failures)", failures.len());
    }
}

#[tokio::main]
async fn main() {
    let label = std::env::var("BENCH_LABEL").unwrap_or_else(|_| "target".to_string());
    let bench_url = std::env::var("BENCH_URL").expect("BENCH_URL is required");
    let container = std::env::var("BENCH_CONTAINER").ok();
    let db_url = std::env::var("BENCH_DB_URL").expect("BENCH_DB_URL is required");
    let settle_ms: u64 = std::env::var("BENCH_SETTLE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let smoke_only = std::env::var("BENCH_SMOKE_ONLY")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    let target = TargetAddr::parse(&bench_url);
    let db = BenchDb::connect(&db_url).await;

    let idle_mem = sample_container_mem(container.as_deref());
    let tok = login_admin(&target).await;

    if smoke_only {
        println!("### Smoke Check: {label}");
        let wid = create_website(&target, &tok, "Smoke Site", "smoke.example.com").await;
        let now_ms = Utc::now().timestamp_millis();
        let (start_ms, end_ms) = db.seed_dataset(&wid, 20, 60, now_ms).await;
        // Exercise /api/send and /api/batch too
        let mut c = KeepAliveClient::connect(&target.connect_addr)
            .await
            .unwrap();
        let send_reqs = make_send_requests(&target.host_header, &wid, 1);
        let (st, resp) = c.send(&send_reqs[0]).await.unwrap();
        assert_eq!(
            st,
            200,
            "POST /api/send failed: {}",
            String::from_utf8_lossy(&resp)
        );
        println!("  [OK] POST /api/send");
        let batch_reqs = make_batch_requests(&target.host_header, &wid, 1, 5);
        let (st, resp) = c.send(&batch_reqs[0]).await.unwrap();
        assert_eq!(
            st,
            200,
            "POST /api/batch failed: {}",
            String::from_utf8_lossy(&resp)
        );
        println!("  [OK] POST /api/batch (5 events)");
        smoke_check(&target, &tok, &wid, start_ms, end_ms).await;
        db.close().await;
        return;
    }

    println!("## Target: {label}");
    println!(
        "- URL: `{bench_url}` (resolved `{}:{}`)",
        target.host, target.port
    );
    println!("- Container idle memory (pre-load): **{idle_mem}**");
    println!();
    println!(
        "| {:<36} | {:>3} | {:>7} | {:>10} | {:>7} | {:>7} | {:>7} | {:>7} | {:>7} | {:>4} | Notes |",
        "Scenario", "c", "Reqs", "RPS", "Avg ms", "p50 ms", "p95 ms", "p99 ms", "Max ms", "Err"
    );
    println!(
        "|{:-<38}|{:-<5}|{:-<9}|{:-<12}|{:-<9}|{:-<9}|{:-<9}|{:-<9}|{:-<9}|{:-<6}|-------|",
        "", "", "", "", "", "", "", "", "", ""
    );

    // Suite 1: Heartbeat
    let hb_reqs = Arc::new(vec![build_request(
        &target.host_header,
        "GET",
        "/api/heartbeat",
        None,
        None,
        None,
    )]);
    for c in [1, 32] {
        let r = run_load_test(
            "GET /api/heartbeat",
            &target.connect_addr,
            c,
            Duration::from_millis(300),
            Duration::from_secs(3),
            hb_reqs.clone(),
            1,
        )
        .await;
        print_result_row(&r);
    }

    // Suite 2: Ingestion (fresh website #1)
    let ingest_wid = create_website(&target, &tok, "Bench Ingest", "ingest.example.com").await;
    let send_reqs = Arc::new(make_send_requests(&target.host_header, &ingest_wid, 256));
    let mut expected_events = 0usize;
    for c in [16, 32] {
        let r = run_load_test(
            "POST /api/send",
            &target.connect_addr,
            c,
            Duration::from_millis(0),
            Duration::from_secs(3),
            send_reqs.clone(),
            1,
        )
        .await;
        expected_events += r.requests;
        print_result_row(&r);
    }
    let batch_reqs = Arc::new(make_batch_requests(
        &target.host_header,
        &ingest_wid,
        64,
        10,
    ));
    let rb = run_load_test(
        "POST /api/batch (10 events/req)",
        &target.connect_addr,
        16,
        Duration::from_millis(0),
        Duration::from_secs(3),
        batch_reqs,
        10,
    )
    .await;
    expected_events += rb.requests * 10;
    print_result_row(&rb);

    if settle_ms > 0 {
        tokio::time::sleep(Duration::from_millis(settle_ms)).await;
    }
    let persisted = db.count_events(&ingest_wid).await;
    let post_ingest_mem = sample_container_mem(container.as_deref());

    // Suite 3: OLAP Analytics on 50,000 events (fresh website #2)
    let olap_wid = create_website(&target, &tok, "Bench OLAP 50k", "olap.example.com").await;
    let now_ms = Utc::now().timestamp_millis();
    let seed_t0 = Instant::now();
    let (start_ms, end_ms) = db.seed_dataset(&olap_wid, 8_000, 50_000, now_ms).await;
    let seed_s = seed_t0.elapsed().as_secs_f64();

    let active_req = Arc::new(vec![build_request(
        &target.host_header,
        "GET",
        &format!("/api/websites/{olap_wid}/active"),
        Some(&tok),
        None,
        None,
    )]);
    let stats_req = Arc::new(vec![build_request(
        &target.host_header,
        "GET",
        &format!("/api/websites/{olap_wid}/stats?startAt={start_ms}&endAt={end_ms}"),
        Some(&tok),
        None,
        None,
    )]);
    let pv_req = Arc::new(vec![build_request(
        &target.host_header,
        "GET",
        &format!(
            "/api/websites/{olap_wid}/pageviews?startAt={start_ms}&endAt={end_ms}&unit=day&timezone=Asia%2FShanghai"
        ),
        Some(&tok),
        None,
        None,
    )]);
    let path_req = Arc::new(vec![build_request(
        &target.host_header,
        "GET",
        &format!("/api/websites/{olap_wid}/metrics?startAt={start_ms}&endAt={end_ms}&type=path"),
        Some(&tok),
        None,
        None,
    )]);
    let chan_req = Arc::new(vec![build_request(
        &target.host_header,
        "GET",
        &format!("/api/websites/{olap_wid}/metrics?startAt={start_ms}&endAt={end_ms}&type=channel"),
        Some(&tok),
        None,
        None,
    )]);
    let events_req = Arc::new(vec![build_request(
        &target.host_header,
        "GET",
        &format!("/api/websites/{olap_wid}/events?startAt={start_ms}&endAt={end_ms}&pageSize=20"),
        Some(&tok),
        None,
        None,
    )]);
    let funnel_body = json!({
        "websiteId": olap_wid,
        "type": "funnel",
        "filters": { "startAt": start_ms, "endAt": end_ms },
        "parameters": {
            "window": 60,
            "steps": [
                { "type": "path", "value": "/" },
                { "type": "path", "value": "/signup" },
                { "type": "path", "value": "/checkout" }
            ]
        }
    })
    .to_string();
    let funnel_req = Arc::new(vec![build_request(
        &target.host_header,
        "POST",
        "/api/reports/funnel",
        Some(&tok),
        Some(&funnel_body),
        None,
    )]);
    let retention_body = json!({
        "websiteId": olap_wid,
        "type": "retention",
        "filters": { "startAt": start_ms, "endAt": end_ms, "timezone": "Asia/Shanghai" },
        "parameters": {}
    })
    .to_string();
    let retention_req = Arc::new(vec![build_request(
        &target.host_header,
        "POST",
        "/api/reports/retention",
        Some(&tok),
        Some(&retention_body),
        None,
    )]);

    for (name, c, reqs) in [
        ("GET /active (50k)", 16, active_req),
        ("GET /stats 30d+compare (50k)", 8, stats_req.clone()),
        ("GET /pageviews tz=Asia/Shanghai", 8, pv_req),
        ("GET /metrics?type=path (50k)", 8, path_req),
        ("GET /metrics?type=channel (50k)", 8, chan_req),
        ("GET /events?pageSize=20 (50k)", 8, events_req),
        ("POST /reports/funnel 3-step (50k)", 8, funnel_req),
        ("POST /reports/retention 30d (50k)", 8, retention_req),
    ] {
        let r = run_load_test(
            name,
            &target.connect_addr,
            c,
            Duration::from_millis(300),
            Duration::from_secs(3),
            reqs,
            1,
        )
        .await;
        print_result_row(&r);
    }
    let post_olap_mem = sample_container_mem(container.as_deref());

    // Suite 4: Mixed read + write stress (5s simultaneous)
    let mix_writes = Arc::new(make_send_requests(&target.host_header, &olap_wid, 256));
    let w_addr = target.connect_addr.clone();
    let r_addr = target.connect_addr.clone();
    let w_handle = tokio::spawn(async move {
        run_load_test(
            "MIXED Write POST /api/send",
            &w_addr,
            16,
            Duration::from_millis(200),
            Duration::from_secs(5),
            mix_writes,
            1,
        )
        .await
    });
    let r_handle = tokio::spawn(async move {
        run_load_test(
            "MIXED Read GET /stats (50k+)",
            &r_addr,
            8,
            Duration::from_millis(200),
            Duration::from_secs(5),
            stats_req,
            1,
        )
        .await
    });
    let (wr, rr) = tokio::join!(w_handle, r_handle);
    print_result_row(&wr.unwrap());
    print_result_row(&rr.unwrap());
    let post_mixed_mem = sample_container_mem(container.as_deref());

    println!();
    println!(
        "- Ingestion persisted: **{persisted} / {expected_events}** (diff: **{}**)",
        persisted - expected_events as i64
    );
    println!("- 50k OLAP dataset seed time: **{seed_s:.2} s**");
    println!(
        "- Container memory: idle **{idle_mem}**, post-ingest **{post_ingest_mem}**, post-OLAP **{post_olap_mem}**, post-mixed **{post_mixed_mem}**"
    );
    println!();

    db.close().await;
}
