use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use std::str::FromStr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Barrier;
use uuid::Uuid;

const BENCH_HOST: &str = "127.0.0.1";
const BENCH_PORT: u16 = 3199;
const BENCH_SECRET: &str = "umami-rs-benchmark-secret-key-do-not-use-in-prod";
const BENCH_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

struct ServerGuard {
    child: Child,
    db_path: PathBuf,
    cleanup_db: bool,
}

impl ServerGuard {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.stop();
        if self.cleanup_db {
            cleanup_sqlite_files(&self.db_path);
        }
    }
}

fn cleanup_sqlite_files(db_path: &Path) {
    let base = db_path.to_string_lossy();
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{base}{suffix}"));
    }
}

fn resolve_server_binary() -> PathBuf {
    if let Ok(p) = std::env::var("UMAMI_BIN") {
        let path = PathBuf::from(p);
        if path.exists() {
            return path;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("release")
        .join("umami-server")
}

fn sample_rss_mb(pid: u32) -> f64 {
    let Ok(out) = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
    else {
        return 0.0;
    };
    let s = String::from_utf8_lossy(&out.stdout);
    let kb: f64 = s.trim().parse().unwrap_or(0.0);
    kb / 1024.0
}

fn read_cmd_output(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

fn spawn_server(
    bin: &Path,
    db_path: &Path,
    extra_env: &[(&str, &str)],
    cleanup_db: bool,
) -> ServerGuard {
    let db_url = format!("sqlite://{}?mode=rwc", db_path.display());
    let mut cmd = Command::new(bin);
    cmd.env("HOST", BENCH_HOST)
        .env("PORT", BENCH_PORT.to_string())
        .env("DATABASE_URL", db_url)
        .env("APP_SECRET", BENCH_SECRET)
        .env("DISABLE_BOT_CHECK", "1")
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let child = cmd
        .spawn()
        .unwrap_or_else(|e| panic!("failed to spawn {}: {e}", bin.display()));
    ServerGuard {
        child,
        db_path: db_path.to_path_buf(),
        cleanup_db,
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

        let header_bytes = &self.buf[..header_end];
        let header_str = std::str::from_utf8(header_bytes).map_err(|e| e.to_string())?;
        let mut lines = header_str.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("bad status line: {status_line}"))?;

        let mut content_length: Option<usize> = None;
        let mut is_chunked = false;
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
        } else {
            Vec::new()
        };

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
                // Consume trailing CRLF after zero-size chunk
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
    method: &str,
    path: &str,
    auth_token: Option<&str>,
    body: Option<&str>,
    user_agent: Option<&str>,
) -> Vec<u8> {
    let mut s = format!(
        "{method} {path} HTTP/1.1\r\nHost: {BENCH_HOST}:{BENCH_PORT}\r\nConnection: keep-alive\r\nAccept-Encoding: identity\r\n"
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

async fn wait_until_ready(addr: &str, timeout: Duration) -> Result<Duration, String> {
    let start = Instant::now();
    let req = build_request("GET", "/api/heartbeat", None, None, None);
    loop {
        if start.elapsed() > timeout {
            return Err("timed out waiting for /api/heartbeat".to_string());
        }
        if let Ok(mut client) = KeepAliveClient::connect(addr).await
            && let Ok((200, _)) = client.send(&req).await
        {
            return Ok(start.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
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
        "| {:<36} | {:>3} | {:>7} | {:>10.1} | {:>7.2} | {:>7.2} | {:>7.2} | {:>7.2} | {:>7.2} | {:>3} | {} |",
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
            let mut lats = Vec::with_capacity(2048);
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

async fn login_admin(addr: &str) -> String {
    let mut client = KeepAliveClient::connect(addr).await.unwrap();
    let body = json!({ "username": "admin", "password": "umami" }).to_string();
    let req = build_request("POST", "/api/auth/login", None, Some(&body), None);
    let (st, resp) = client.send(&req).await.unwrap();
    assert_eq!(st, 200, "login failed: {}", String::from_utf8_lossy(&resp));
    let v: Value = serde_json::from_slice(&resp).unwrap();
    v["token"].as_str().unwrap().to_string()
}

async fn create_website(addr: &str, token: &str, name: &str, domain: &str) -> String {
    let mut client = KeepAliveClient::connect(addr).await.unwrap();
    let body = json!({ "name": name, "domain": domain }).to_string();
    let req = build_request("POST", "/api/websites", Some(token), Some(&body), None);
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

async fn count_website_events(db_path: &Path) -> i64 {
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", db_path.display()))
        .unwrap()
        .read_only(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM website_event")
        .fetch_one(&pool)
        .await
        .unwrap();
    pool.close().await;
    count.0
}

fn make_send_requests(website_id: &str, count: usize) -> Vec<Vec<u8>> {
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
                "POST",
                "/api/send",
                None,
                Some(&body),
                Some(BENCH_USER_AGENT),
            )
        })
        .collect()
}

fn make_batch_requests(website_id: &str, count: usize, batch_len: usize) -> Vec<Vec<u8>> {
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

async fn seed_analytics_dataset(
    db_path: &Path,
    website_id: &str,
    sessions: usize,
    total_events: usize,
    now_ms: i64,
) -> (i64, i64) {
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", db_path.display()))
        .unwrap()
        .journal_mode(SqliteJournalMode::Wal);
    let pool: SqlitePool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();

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
    let refs = [
        None,
        Some("google.com"),
        Some("github.com"),
        Some("news.ycombinator.com"),
        Some("x.com"),
    ];
    let utm_sources = [None, Some("google"), Some("newsletter"), Some("twitter")];

    let mut session_ids = Vec::with_capacity(sessions);
    let mut session_ts = Vec::with_capacity(sessions);

    let mut tx = pool.begin().await.unwrap();
    for i in 0..sessions {
        let sid = Uuid::new_v4().to_string();
        let ts = start_ms + (rng.next() % (thirty_days_ms as u64)) as i64;
        sqlx::query(
            "INSERT INTO session (session_id, website_id, browser, os, device, screen, language, country, region, city, distinct_id, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&sid)
        .bind(website_id)
        .bind(*rng.pick(&browsers))
        .bind(*rng.pick(&os_list))
        .bind(*rng.pick(&devices))
        .bind("1920x1080")
        .bind(*rng.pick(&langs))
        .bind(*rng.pick(&countries))
        .bind("CA")
        .bind("San Francisco")
        .bind(format!("user-{}", i % 4000))
        .bind(ts)
        .execute(&mut *tx)
        .await
        .unwrap();
        session_ids.push(sid);
        session_ts.push(ts);
    }
    tx.commit().await.unwrap();

    // Commit events in chunks of 2,500 inside transactions
    let chunk_size = 2_500;
    let mut inserted = 0usize;
    while inserted < total_events {
        let end = (inserted + chunk_size).min(total_events);
        let mut tx = pool.begin().await.unwrap();
        for idx in inserted..end {
            let s_idx = idx % sessions;
            let sid = &session_ids[s_idx];
            let base_ts = session_ts[s_idx];
            let step = (idx / sessions) as i64;
            let ev_ts = (base_ts + step * 45_000).min(now_ms);
            let visit_id =
                Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{sid}:v0").as_bytes()).to_string();
            let ev_id = Uuid::new_v4().to_string();

            let (ev_type, path, ev_name): (i32, &str, Option<&str>) = match step {
                0 => (1, "/", None),
                1 if idx % 3 == 0 => (1, "/signup", None),
                2 if idx % 5 == 0 => (1, "/checkout", None),
                3 if idx % 7 == 0 => (2, "/checkout", Some("purchase")),
                _ => (1, *rng.pick(&paths), None),
            };
            let ref_dom = *rng.pick(&refs);
            let utm_src = *rng.pick(&utm_sources);

            sqlx::query(
                "INSERT INTO website_event \
                 (event_id, website_id, session_id, visit_id, created_at, url_path, referrer_domain, utm_source, event_type, event_name, hostname, page_title) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&ev_id)
            .bind(website_id)
            .bind(sid)
            .bind(&visit_id)
            .bind(ev_ts)
            .bind(path)
            .bind(ref_dom)
            .bind(utm_src)
            .bind(ev_type)
            .bind(ev_name)
            .bind("bench.example.com")
            .bind(format!("Page {path}"))
            .execute(&mut *tx)
            .await
            .unwrap();

            if ev_name == Some("purchase") {
                sqlx::query(
                    "INSERT INTO event_data (event_data_id, website_id, website_event_id, data_key, string_value, data_type, created_at) \
                     VALUES (?, ?, ?, 'plan', 'pro', 1, ?)",
                )
                .bind(Uuid::new_v4().to_string())
                .bind(website_id)
                .bind(&ev_id)
                .bind(ev_ts)
                .execute(&mut *tx)
                .await
                .unwrap();

                sqlx::query(
                    "INSERT INTO revenue (revenue_id, website_id, session_id, event_id, event_name, currency, revenue, created_at) \
                     VALUES (?, ?, ?, ?, 'purchase', 'USD', 49.0, ?)",
                )
                .bind(Uuid::new_v4().to_string())
                .bind(website_id)
                .bind(sid)
                .bind(&ev_id)
                .bind(ev_ts)
                .execute(&mut *tx)
                .await
                .unwrap();
            }
        }
        tx.commit().await.unwrap();
        inserted = end;
    }

    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE);")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("ANALYZE;").execute(&pool).await.unwrap();
    pool.close().await;
    (start_ms, now_ms)
}

#[tokio::main]
async fn main() {
    let bin = resolve_server_binary();
    assert!(
        bin.exists(),
        "release binary not found at {}; run `cargo build --release --bin umami-server` first",
        bin.display()
    );
    let addr = format!("{BENCH_HOST}:{BENCH_PORT}");
    let bin_bytes = std::fs::metadata(&bin).map(|m| m.len()).unwrap_or(0);

    let os = read_cmd_output("uname", &["-srm"]);
    let cpu = read_cmd_output("sysctl", &["-n", "machdep.cpu.brand_string"]);
    let cores = read_cmd_output("sysctl", &["-n", "hw.ncpu"]);
    let ram_bytes: u64 = read_cmd_output("sysctl", &["-n", "hw.memsize"])
        .parse()
        .unwrap_or(0);
    let rustc = read_cmd_output("rustc", &["-V"]);

    println!("# umami-rs Load Benchmark Results");
    println!();
    println!("## Environment");
    println!("- OS: {os}");
    println!("- CPU: {cpu} ({cores} cores)");
    println!(
        "- RAM: {:.1} GiB",
        ram_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
    );
    println!("- Toolchain: {rustc}");
    println!(
        "- Binary: `{}` ({:.2} MiB)",
        bin.display(),
        bin_bytes as f64 / (1024.0 * 1024.0)
    );
    println!();

    // 0. Cold startup latency (5 runs on fresh SQLite WAL DBs)
    let mut cold_ms = Vec::new();
    let mut idle_rss_mb = 0.0;
    for i in 0..5 {
        let db_path = PathBuf::from(format!("/tmp/umami-bench-cold-{i}.db"));
        cleanup_sqlite_files(&db_path);
        let t0 = Instant::now();
        let mut srv = spawn_server(&bin, &db_path, &[], true);
        let _ = wait_until_ready(&addr, Duration::from_secs(10))
            .await
            .expect("server did not start");
        cold_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        if i == 4 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            idle_rss_mb = sample_rss_mb(srv.pid());
        }
        srv.stop();
        drop(srv);
    }
    let avg_cold = cold_ms.iter().sum::<f64>() / cold_ms.len() as f64;
    println!("## Startup & Footprint");
    println!(
        "- Cold start + 29-table SQLite WAL migration (avg of 5): **{avg_cold:.1} ms** (samples: {})",
        cold_ms
            .iter()
            .map(|v| format!("{v:.1}ms"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("- Idle RSS memory: **{idle_rss_mb:.2} MiB**");
    println!();

    println!("## Throughput & Latency Tables");
    println!(
        "| {:<36} | {:>3} | {:>7} | {:>10} | {:>7} | {:>7} | {:>7} | {:>7} | {:>7} | {:>3} | Notes |",
        "Scenario", "c", "Reqs", "RPS", "Avg ms", "p50 ms", "p95 ms", "p99 ms", "Max ms", "Err"
    );
    println!(
        "|{:-<38}|{:-<5}|{:-<9}|{:-<12}|{:-<9}|{:-<9}|{:-<9}|{:-<9}|{:-<9}|{:-<5}|-------|",
        "", "", "", "", "", "", "", "", "", ""
    );

    // Suite 1: Heartbeat
    let hb_db = PathBuf::from("/tmp/umami-bench-http.db");
    cleanup_sqlite_files(&hb_db);
    let mut srv = spawn_server(&bin, &hb_db, &[], true);
    wait_until_ready(&addr, Duration::from_secs(10))
        .await
        .unwrap();
    let hb_reqs = Arc::new(vec![build_request(
        "GET",
        "/api/heartbeat",
        None,
        None,
        None,
    )]);
    for c in [1, 32, 128] {
        let r = run_load_test(
            "GET /api/heartbeat",
            &addr,
            c,
            Duration::from_millis(500),
            Duration::from_secs(3),
            hb_reqs.clone(),
            1,
        )
        .await;
        print_result_row(&r);
    }
    let hb_rss = sample_rss_mb(srv.pid());
    srv.stop();
    drop(srv);

    // Suite 2A: Ingestion Sync Mode (INGEST_SYNC=1)
    let sync_db = PathBuf::from("/tmp/umami-bench-sync.db");
    cleanup_sqlite_files(&sync_db);
    let mut srv = spawn_server(&bin, &sync_db, &[("INGEST_SYNC", "1")], true);
    wait_until_ready(&addr, Duration::from_secs(10))
        .await
        .unwrap();
    let tok = login_admin(&addr).await;
    let wid = create_website(&addr, &tok, "Bench Sync", "bench.example.com").await;
    let send_reqs = Arc::new(make_send_requests(&wid, 256));
    for c in [32, 128] {
        let r = run_load_test(
            "POST /api/send (INGEST_SYNC=1)",
            &addr,
            c,
            Duration::from_millis(300),
            Duration::from_secs(3),
            send_reqs.clone(),
            1,
        )
        .await;
        print_result_row(&r);
    }
    let sync_rss = sample_rss_mb(srv.pid());
    srv.stop();
    drop(srv);

    // Suite 2B: Ingestion Async Micro-Batcher Mode (INGEST_SYNC=0, default batch=500 flush=100ms)
    let async_db = PathBuf::from("/tmp/umami-bench-async.db");
    cleanup_sqlite_files(&async_db);
    let mut srv = spawn_server(&bin, &async_db, &[("INGEST_SYNC", "0")], true);
    wait_until_ready(&addr, Duration::from_secs(10))
        .await
        .unwrap();
    let tok = login_admin(&addr).await;
    let wid = create_website(&addr, &tok, "Bench Async", "bench.example.com").await;
    let send_reqs = Arc::new(make_send_requests(&wid, 256));
    let mut expected_events = 0usize;
    let r32 = run_load_test(
        "POST /api/send (async micro-batch)",
        &addr,
        32,
        Duration::from_millis(0),
        Duration::from_secs(3),
        send_reqs.clone(),
        1,
    )
    .await;
    expected_events += r32.requests;
    print_result_row(&r32);
    let r128 = run_load_test(
        "POST /api/send (async micro-batch)",
        &addr,
        128,
        Duration::from_millis(0),
        Duration::from_secs(3),
        send_reqs.clone(),
        1,
    )
    .await;
    expected_events += r128.requests;
    print_result_row(&r128);
    let batch_reqs = Arc::new(make_batch_requests(&wid, 64, 10));
    let rb = run_load_test(
        "POST /api/batch (10 events/req)",
        &addr,
        32,
        Duration::from_millis(0),
        Duration::from_secs(3),
        batch_reqs,
        10,
    )
    .await;
    expected_events += rb.requests * 10;
    print_result_row(&rb);
    let async_rss = sample_rss_mb(srv.pid());
    // Wait for micro-batch flush before checking persisted row count
    tokio::time::sleep(Duration::from_millis(600)).await;
    let persisted = count_website_events(&async_db).await;
    srv.stop();
    drop(srv);

    // Suite 3: OLAP Analytics & Report Queries on 50,000 events
    let olap_db = PathBuf::from("/tmp/umami-bench-olap.db");
    cleanup_sqlite_files(&olap_db);
    let mut srv = spawn_server(&bin, &olap_db, &[("INGEST_SYNC", "0")], false);
    wait_until_ready(&addr, Duration::from_secs(10))
        .await
        .unwrap();
    let tok = login_admin(&addr).await;
    let wid = create_website(&addr, &tok, "Bench OLAP 50k", "bench.example.com").await;
    srv.stop();
    drop(srv);

    let now_ms = Utc::now().timestamp_millis();
    let seed_t0 = Instant::now();
    let (start_ms, end_ms) = seed_analytics_dataset(&olap_db, &wid, 8_000, 50_000, now_ms).await;
    let seed_s = seed_t0.elapsed().as_secs_f64();

    let mut srv = spawn_server(&bin, &olap_db, &[("INGEST_SYNC", "0")], true);
    wait_until_ready(&addr, Duration::from_secs(10))
        .await
        .unwrap();
    let tok = login_admin(&addr).await;

    let active_req = Arc::new(vec![build_request(
        "GET",
        &format!("/api/websites/{wid}/active"),
        Some(&tok),
        None,
        None,
    )]);
    let stats_req = Arc::new(vec![build_request(
        "GET",
        &format!("/api/websites/{wid}/stats?startAt={start_ms}&endAt={end_ms}"),
        Some(&tok),
        None,
        None,
    )]);
    let pv_req = Arc::new(vec![build_request(
        "GET",
        &format!(
            "/api/websites/{wid}/pageviews?startAt={start_ms}&endAt={end_ms}&unit=day&timezone=Asia%2FShanghai"
        ),
        Some(&tok),
        None,
        None,
    )]);
    let path_req = Arc::new(vec![build_request(
        "GET",
        &format!("/api/websites/{wid}/metrics?startAt={start_ms}&endAt={end_ms}&type=path"),
        Some(&tok),
        None,
        None,
    )]);
    let chan_req = Arc::new(vec![build_request(
        "GET",
        &format!("/api/websites/{wid}/metrics?startAt={start_ms}&endAt={end_ms}&type=channel"),
        Some(&tok),
        None,
        None,
    )]);
    let events_req = Arc::new(vec![build_request(
        "GET",
        &format!("/api/websites/{wid}/events?startAt={start_ms}&endAt={end_ms}&pageSize=20"),
        Some(&tok),
        None,
        None,
    )]);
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
    let funnel_req = Arc::new(vec![build_request(
        "POST",
        "/api/reports/funnel",
        Some(&tok),
        Some(&funnel_body),
        None,
    )]);
    let retention_body = json!({
        "websiteId": wid,
        "type": "retention",
        "filters": { "startAt": start_ms, "endAt": end_ms, "timezone": "Asia/Shanghai" },
        "parameters": {}
    })
    .to_string();
    let retention_req = Arc::new(vec![build_request(
        "POST",
        "/api/reports/retention",
        Some(&tok),
        Some(&retention_body),
        None,
    )]);

    for (label, c, reqs) in [
        ("GET /active (50k)", 32, active_req),
        ("GET /stats 30d+compare (50k)", 16, stats_req.clone()),
        ("GET /stats 30d+compare (50k)", 32, stats_req.clone()),
        ("GET /pageviews tz=Asia/Shanghai", 16, pv_req),
        ("GET /metrics?type=path (50k)", 16, path_req),
        ("GET /metrics?type=channel (50k)", 16, chan_req),
        ("GET /events?pageSize=20 (50k)", 16, events_req),
        ("POST /reports/funnel 3-step (50k)", 16, funnel_req),
        ("POST /reports/retention 30d (50k)", 16, retention_req),
    ] {
        let r = run_load_test(
            label,
            &addr,
            c,
            Duration::from_millis(300),
            Duration::from_secs(3),
            reqs,
            1,
        )
        .await;
        print_result_row(&r);
    }
    let olap_rss = sample_rss_mb(srv.pid());

    // Suite 4: Mixed concurrent read + write WAL stress (5s simultaneous)
    let mix_writes = Arc::new(make_send_requests(&wid, 256));
    let w_addr = addr.clone();
    let r_addr = addr.clone();
    let w_handle = tokio::spawn(async move {
        run_load_test(
            "MIXED Write POST /api/send",
            &w_addr,
            32,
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
            16,
            Duration::from_millis(200),
            Duration::from_secs(5),
            stats_req,
            1,
        )
        .await
    });
    let (wr, rr) = tokio::join!(w_handle, r_handle);
    let wr = wr.unwrap();
    let rr = rr.unwrap();
    print_result_row(&wr);
    print_result_row(&rr);
    let peak_rss = sample_rss_mb(srv.pid());

    srv.stop();
    drop(srv);

    println!();
    println!("## Durability & Memory Summary");
    println!(
        "- Async micro-batcher persisted events: **{persisted} / {expected_events}** (dropped: **{}**)",
        expected_events as i64 - persisted
    );
    println!("- 50k OLAP dataset seed time (8,000 sessions, 50,000 events): **{seed_s:.2} s**");
    println!(
        "- RSS footprint: idle **{idle_rss_mb:.2} MiB**, heartbeat **{hb_rss:.2} MiB**, sync ingest **{sync_rss:.2} MiB**, async ingest **{async_rss:.2} MiB**, 50k OLAP **{olap_rss:.2} MiB**, mixed R/W peak **{peak_rss:.2} MiB**"
    );
}
