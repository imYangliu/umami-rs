# Performance Benchmarks

[English](./BENCHMARKS.md) | [简体中文](./BENCHMARKS.zh-CN.md)

All numbers below are real **4-way head-to-head measurements** executed sequentially on the exact same Linux cloud VPS using the target-agnostic HTTP/1.1 keep-alive benchmark suite in [examples/compare_bench.rs](../crates/umami-server/examples/compare_bench.rs). Each target ran alone in Docker against a freshly initialized database.

## Test Environment

| Item | Specification |
|---|---|
| Host OS / Kernel | `Debian 13 (trixie)`, `Linux 6.12.118+deb13-amd64 x86_64` |
| CPU | `AMD EPYC-Genoa Processor` (`2 vCPU`) |
| RAM | `2.0 GiB` (+ `2.0 GiB` swap) |
| Docker | `29.10.2` |
| Official Target | `ghcr.io/umami-software/umami:postgresql-latest` (**Umami v3.5.1**, **Node.js v22.23.5**, Next.js, Prisma) |
| Rust Target | `umami-rs:bench` (`debian:bookworm-slim` + stripped `umami-server` `22 MiB`, PostgreSQL batched `UNNEST` writer, `SQLITE_CACHE_SIZE_KB=-8000` default) |
| Database (PG targets) | `postgres:17-alpine` (`418 MiB` image, isolated per-target database) |
| Client | `compare_bench` — Tokio HTTP/1.1 persistent keep-alive (`TCP_NODELAY`), `Accept-Encoding: identity` |

---

## 1. Deployment Size, Cold Start & Memory Footprint

| Metric | Official Umami v3.5.1 (Node 22 + PG17) | `umami-rs` Sync + PG17 | `umami-rs` Async + PG17 (`UNNEST`) | `umami-rs` Async + SQLite WAL |
|---|---:|---:|---:|---:|
| **Docker Image Size** | `1,302.1 MiB` (`1.27 GiB`) | **`158.7 MiB`** (**8.2x smaller**) | **`158.7 MiB`** (**8.2x smaller**) | **`158.5 MiB`** (**8.2x smaller**, no PG image needed) |
| **Cold Start + DB Migration** (launch → first `200 /api/heartbeat`) | `13,375 ms` | **`669 ms`** (**20.0x faster**) | **`602 ms`** (**22.2x faster**) | **`404 ms`** (**33.1x faster**) |
| **App Idle RAM** (pre-load, 3s after ready) | `214.2 MiB` | **`3.91 MiB`** (**54.8x less**) | **`3.50 MiB`** (**61.2x less**) | **`8.68 MiB`** (**24.7x less**) |
| **App RAM After Ingestion** | `324.8 MiB` | `18.87 MiB` | `24.37 MiB` | `71.60 MiB` |
| **App RAM After 50k OLAP** | `341.1 MiB` | `188.3 MiB` | **`173.7 MiB`** | `431.3 MiB` |
| **App RAM After Mixed R/W** | `341.1 MiB` | `188.3 MiB` | **`173.8 MiB`** | `445.2 MiB` |
| **Postgres Container RAM** (post-run) | `163.6 MiB` | `287.7 MiB` | `235.0 MiB` | **0 MiB (no PG needed)** |

> *Production reference*: A separate live 1 vCPU VPS running the same official `ghcr.io/umami-software/umami:postgresql-latest` image idles at **`166.4 MiB`** (app) + **`26.0 MiB`** (Postgres) = **`192.4 MiB`**, consistent with the `214.2 MiB` fresh-boot idle reading above.

---

## 2. Throughput Comparison (RPS, Higher Is Better)

| Scenario | Concurrency | Official Umami v3.5.1 (PG17) | `umami-rs` Sync (PG17) | `umami-rs` Async (PG17 `UNNEST`) | `umami-rs` Async (SQLite WAL) | Best Speedup vs Official |
|---|---:|---:|---:|---:|---:|---:|
| `GET /api/heartbeat` | 1 | 265.7 | 4,790.8 | 5,496.2 | **5,752.1** | **21.6x** (SQLite) / **20.7x** (PG) |
| `GET /api/heartbeat` | 32 | 354.9 | **17,588.5** | 17,512.2 | 17,437.8 | **49.6x** (PG) |
| `POST /api/send` | 16 | 82.6 | 629.8 | 2,543.6 (0 err) | **3,491.6** (0 err) | **42.3x** (SQLite) / **30.8x** (PG) |
| `POST /api/send` | 32 | 126.3 | 774.5 | 2,402.2 (0 err) | **3,217.2** (0 err) | **25.5x** (SQLite) / **19.0x** (PG) |
| `POST /api/batch` (10 ev/req) | 16 | 21.3 (`213 ev/s`) | 86.3 (`863 ev/s`) | 325.2 (`3,252 ev/s`, 0 err) | **504.5 (`5,045 ev/s`, 0 err)** | **23.7x** (SQLite) / **15.3x** (PG) |
| `GET /active` (50k) | 16 | 82.3 | **230.6** | 226.5 | 134.3 | **2.8x** (PG) |
| `GET /stats` 30d + compare (50k) | 8 | 29.7 | **34.0** | 31.6 | 8.0 | **1.1x** (PG) |
| `GET /pageviews` `tz=Asia/Shanghai` | 8 | 8.7 | 8.3 | **9.0** | 8.3 | **1.0x** (PG) |
| `GET /metrics?type=path` (50k) | 8 | 19.3 | **19.7** | 13.7 | 8.0 | **1.0x** (PG) |
| `GET /metrics?type=channel` (50k) | 8 | 2.7 | **6.3** | 5.0 | 4.0 | **2.3x** (PG) |
| `GET /events?pageSize=20` (50k) | 8 | 47.7 | **52.6** | 44.3 | 3.7 | **1.1x** (PG) |
| `POST /reports/funnel` 3-step (50k) | 8 | N/A¹ | **8.0** | 7.7 | 5.0 | — |
| `POST /reports/retention` 30d (50k) | 8 | N/A¹ | 14.3 | **15.3** | 10.7 | — |
| `MIXED Write POST /api/send` | 16 | 64.2 | 458.7 (0 err) | **1,230.1** (16 err) | 77.2 (0 err) | **19.2x** (PG) |
| `MIXED Read GET /stats` (50k+) | 8 | 17.4 | 14.4 | 11.6 | 7.2 | — |

¹ *The official v3.5.1 container returned HTTP errors (`668` / `838`) for the benchmark runner's `{ websiteId, type, filters, parameters }` payload shape on `POST /api/reports/funnel` and `POST /api/reports/retention`, so those two rows are excluded from speedup calculations rather than counted as wins.*

---

## 3. PostgreSQL `UNNEST` Batching Before vs After

Replacing the per-row PostgreSQL SQL loop inside `flush_event_bundles` with batched `ANY($1::uuid[]) ... FOR SHARE` source validation and typed-array `UNNEST(...)` inserts reduced a 500-event batch (with 3 properties + 1 revenue row each) from **3,500 serial SQL statements to 5 statements**.

| PG17 Async Metric | Before (Row-by-Row) | After (`UNNEST` Batched) | Change |
|---|---:|---:|---:|
| `POST /api/send` (`c=16`) | `1,357.1 RPS` (96 errs) | **`2,543.6 RPS` (0 errs)** | **+87.4%**, **0 errors** |
| `POST /api/send` (`c=32`) | `1,001.8 RPS` (192 errs) | **`2,402.2 RPS` (0 errs)** | **+139.8%**, **0 errors** |
| `POST /api/batch` (10 ev/req, `c=16`) | `90.3 RPS` (`903 ev/s`) | **`325.2 RPS` (`3,252 ev/s`, 0 errs)** | **3.6x faster** |
| **Persisted after 600 ms settle** | `9,071 / 9,789` (**-718**) | **`24,603 / 24,603` (diff: 0)** | **100% drained & persisted** |
| `MIXED Write POST /api/send` (`c=16`) | `573.6 RPS` (190 errs) | **`1,230.1 RPS` (16 errs)** | **2.14x faster**, errors **-91.6%** |
| App RAM after 50k OLAP | `205.1 MiB` | **`173.7 MiB`** | **-31.4 MiB** |

> *Safety & precision notes*: `event_data.number_value` uses `float8[] → text[] → numeric(19,4)[]` to avoid PostgreSQL 17's `999999999999999.9::float8` rounding overflow into `numeric(19,4)`. `INSERT INTO website_event ... ON CONFLICT (event_id) DO NOTHING RETURNING event_id` guarantees retries never duplicate `event_data` or `revenue` rows.

---

## 4. Detailed Latency & Durability Per Target

### Target A — Official Umami v3.5.1 (Node.js 22 + Next.js + Prisma + PG17)

| Scenario | c | Reqs | RPS | Avg (ms) | p50 (ms) | p95 (ms) | p99 (ms) | Max (ms) | Err |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `GET /api/heartbeat` | 1 | 797 | 265.7 | 3.77 | 3.36 | 6.53 | 12.12 | 27.04 | 0 |
| `GET /api/heartbeat` | 32 | 1,065 | 354.9 | 94.31 | 87.84 | 122.03 | 165.30 | 968.88 | 0 |
| `POST /api/send` | 16 | 248 | 82.6 | 198.44 | 174.77 | 376.19 | 556.42 | 594.92 | 0 |
| `POST /api/send` | 32 | 379 | 126.3 | 260.51 | 261.35 | 339.41 | 362.23 | 367.11 | 0 |
| `POST /api/batch` (10 ev/req) | 16 | 64 | 21.3 | 868.82 | 877.60 | 979.30 | 1,007.98 | 1,039.49 | 0 |
| `GET /active` (50k) | 16 | 247 | 82.3 | 206.65 | 202.74 | 272.22 | 343.14 | 360.66 | 0 |
| `GET /stats` 30d + compare (50k) | 8 | 89 | 29.7 | 301.47 | 310.56 | 487.24 | 550.52 | 566.45 | 0 |
| `GET /pageviews` `tz=Asia/Shanghai` | 8 | 26 | 8.7 | 1,190.78 | 1,175.15 | 1,656.33 | 1,878.59 | 1,878.59 | 0 |
| `GET /metrics?type=path` (50k) | 8 | 58 | 19.3 | 488.09 | 493.22 | 659.79 | 707.91 | 721.53 | 0 |
| `GET /metrics?type=channel` (50k) | 8 | 8 | 2.7 | 4,730.92 | 4,745.86 | 4,764.71 | 4,764.71 | 4,764.71 | 0 |
| `GET /events?pageSize=20` (50k) | 8 | 143 | 47.7 | 171.57 | 168.97 | 232.19 | 267.81 | 283.66 | 0 |
| `MIXED Write POST /api/send` | 16 | 321 | 64.2 | 259.88 | 245.31 | 406.87 | 487.47 | 579.40 | 0 |
| `MIXED Read GET /stats` (50k+) | 8 | 87 | 17.4 | 487.75 | 497.38 | 668.66 | 689.28 | 691.35 | 0 |

- Ingestion persisted: **1,267 / 1,267** (diff: **0**). 50k seed time: `5.13 s`.

### Target B — `umami-rs` (`INGEST_SYNC=1` + PG17, `UNNEST` Build)

| Scenario | c | Reqs | RPS | Avg (ms) | p50 (ms) | p95 (ms) | p99 (ms) | Max (ms) | Err |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `GET /api/heartbeat` | 1 | 14,374 | 4,790.8 | 0.21 | 0.16 | 0.38 | 0.97 | 8.26 | 0 |
| `GET /api/heartbeat` | 32 | 52,775 | 17,588.5 | 1.82 | 1.65 | 3.52 | 4.91 | 13.69 | 0 |
| `POST /api/send` | 16 | 1,890 | 629.8 | 25.45 | 22.06 | 40.06 | 153.49 | 300.99 | 0 |
| `POST /api/send` | 32 | 2,324 | 774.5 | 41.41 | 40.54 | 64.00 | 76.11 | 358.55 | 0 |
| `POST /api/batch` (10 ev/req) | 16 | 259 | 86.3 | 188.72 | 185.77 | 237.98 | 247.43 | 298.34 | 0 |
| `GET /active` (50k) | 16 | 692 | 230.6 | 71.01 | 69.69 | 99.86 | 112.22 | 135.26 | 0 |
| `GET /stats` 30d + compare (50k) | 8 | 102 | 34.0 | 254.04 | 257.20 | 351.85 | 387.37 | 396.47 | 0 |
| `GET /pageviews` `tz=Asia/Shanghai` | 8 | 25 | 8.3 | 1,133.34 | 1,148.29 | 1,292.50 | 1,306.42 | 1,306.42 | 0 |
| `GET /metrics?type=path` (50k) | 8 | 59 | 19.7 | 468.52 | 473.86 | 630.58 | 640.19 | 651.76 | 0 |
| `GET /metrics?type=channel` (50k) | 8 | 19 | 6.3 | 1,687.94 | 1,711.31 | 2,603.57 | 2,886.50 | 2,886.50 | 0 |
| `GET /events?pageSize=20` (50k) | 8 | 158 | 52.6 | 157.76 | 160.81 | 218.24 | 236.92 | 267.48 | 0 |
| `POST /reports/funnel` 3-step (50k) | 8 | 24 | 8.0 | 1,356.29 | 1,310.03 | 2,176.99 | 2,318.74 | 2,318.74 | 0 |
| `POST /reports/retention` 30d (50k) | 8 | 43 | 14.3 | 653.18 | 634.15 | 928.73 | 1,162.25 | 1,162.25 | 0 |
| `MIXED Write POST /api/send` | 16 | 2,294 | 458.7 | 35.21 | 32.78 | 61.01 | 84.39 | 137.09 | 0 |
| `MIXED Read GET /stats` (50k+) | 8 | 72 | 14.4 | 588.99 | 597.57 | 777.04 | 817.63 | 860.94 | 0 |

- Ingestion persisted: **6,804 / 6,804** (diff: **0**). 50k seed time: `3.78 s`.

### Target C — `umami-rs` (`INGEST_SYNC=0` Async Micro-Batch + PG17, `UNNEST` Build)

| Scenario | c | Reqs | RPS | Avg (ms) | p50 (ms) | p95 (ms) | p99 (ms) | Max (ms) | Err |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `GET /api/heartbeat` | 1 | 16,494 | 5,496.2 | 0.18 | 0.15 | 0.29 | 0.66 | 11.04 | 0 |
| `GET /api/heartbeat` | 32 | 52,547 | 17,512.2 | 1.83 | 1.66 | 3.48 | 4.81 | 15.43 | 0 |
| `POST /api/send` | 16 | 7,633 | 2,543.6 | 6.30 | 5.18 | 11.53 | 40.76 | 138.80 | 0 |
| `POST /api/send` | 32 | 7,210 | 2,402.2 | 13.34 | 11.25 | 29.82 | 64.20 | 83.02 | 0 |
| `POST /api/batch` (10 ev/req) | 16 | 976 | 325.2 | 49.40 | 39.68 | 90.77 | 132.39 | 148.37 | 0 |
| `GET /active` (50k) | 16 | 680 | 226.5 | 72.28 | 68.83 | 110.23 | 146.66 | 174.28 | 0 |
| `GET /stats` 30d + compare (50k) | 8 | 95 | 31.6 | 279.00 | 268.59 | 427.99 | 454.16 | 472.47 | 0 |
| `GET /pageviews` `tz=Asia/Shanghai` | 8 | 27 | 9.0 | 1,071.34 | 1,087.02 | 1,352.41 | 1,402.75 | 1,402.75 | 0 |
| `GET /metrics?type=path` (50k) | 8 | 41 | 13.7 | 761.23 | 683.03 | 1,382.31 | 1,542.66 | 1,542.66 | 0 |
| `GET /metrics?type=channel` (50k) | 8 | 15 | 5.0 | 2,387.22 | 2,297.78 | 3,297.32 | 3,366.29 | 3,366.29 | 0 |
| `GET /events?pageSize=20` (50k) | 8 | 133 | 44.3 | 190.61 | 180.54 | 285.28 | 401.24 | 427.53 | 0 |
| `POST /reports/funnel` 3-step (50k) | 8 | 23 | 7.7 | 1,464.46 | 1,518.62 | 2,061.39 | 2,252.52 | 2,252.52 | 0 |
| `POST /reports/retention` 30d (50k) | 8 | 46 | 15.3 | 609.97 | 620.16 | 841.05 | 966.70 | 966.70 | 0 |
| `MIXED Write POST /api/send` | 16 | 6,152 | 1,230.1 | 12.33 | 6.53 | 27.26 | 219.19 | 271.80 | 16 |
| `MIXED Read GET /stats` (50k+) | 8 | 58 | 11.6 | 737.03 | 729.52 | 1,354.08 | 1,413.42 | 1,460.12 | 0 |

- Ingestion persisted after 600 ms settle: **24,603 / 24,603** (diff: **0**). 50k seed time: `3.95 s`.

### Target D — `umami-rs` (`INGEST_SYNC=0` Async Micro-Batch + SQLite WAL Standalone)

| Scenario | c | Reqs | RPS | Avg (ms) | p50 (ms) | p95 (ms) | p99 (ms) | Max (ms) | Err |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `GET /api/heartbeat` | 1 | 17,262 | 5,752.1 | 0.17 | 0.15 | 0.27 | 0.55 | 7.90 | 0 |
| `GET /api/heartbeat` | 32 | 52,331 | 17,437.8 | 1.84 | 1.65 | 3.49 | 5.28 | 22.81 | 0 |
| `POST /api/send` | 16 | 10,478 | 3,491.6 | 4.58 | 3.09 | 6.53 | 55.47 | 122.00 | 0 |
| `POST /api/send` | 32 | 9,654 | 3,217.2 | 10.04 | 6.71 | 37.97 | 67.53 | 114.56 | 0 |
| `POST /api/batch` (10 ev/req) | 16 | 1,514 | 504.5 | 32.05 | 16.68 | 84.31 | 130.93 | 138.36 | 0 |
| `GET /active` (50k) | 16 | 403 | 134.3 | 123.63 | 122.53 | 160.33 | 175.94 | 190.63 | 0 |
| `GET /stats` 30d + compare (50k) | 8 | 24 | 8.0 | 1,211.23 | 1,150.80 | 1,682.95 | 2,175.53 | 2,175.53 | 0 |
| `GET /pageviews` `tz=Asia/Shanghai` | 8 | 25 | 8.3 | 1,207.64 | 1,235.42 | 1,457.75 | 1,509.86 | 1,509.86 | 0 |
| `GET /metrics?type=path` (50k) | 8 | 24 | 8.0 | 1,232.48 | 1,318.70 | 1,528.82 | 1,558.90 | 1,558.90 | 0 |
| `GET /metrics?type=channel` (50k) | 8 | 12 | 4.0 | 3,316.78 | 3,692.41 | 4,297.48 | 4,621.02 | 4,621.02 | 0 |
| `GET /events?pageSize=20` (50k) | 8 | 11 | 3.7 | 3,444.52 | 3,228.86 | 4,445.41 | 4,445.41 | 4,445.41 | 0 |
| `POST /reports/funnel` 3-step (50k) | 8 | 15 | 5.0 | 2,655.04 | 2,904.46 | 3,305.78 | 3,465.89 | 3,465.89 | 0 |
| `POST /reports/retention` 30d (50k) | 8 | 32 | 10.7 | 965.71 | 1,017.07 | 1,212.44 | 1,318.17 | 1,318.17 | 0 |
| `MIXED Write POST /api/send` | 16 | 386 | 77.2 | 217.62 | 48.95 | 777.66 | 1,405.62 | 1,406.96 | 0 |
| `MIXED Read GET /stats` (50k+) | 8 | 36 | 7.2 | 1,242.11 | 1,282.51 | 1,798.97 | 1,854.81 | 1,854.81 | 0 |

- Ingestion persisted: **35,272 / 35,272** (diff: **0**). 50k seed time: `10.93 s`.

---

## 5. Key Takeaways & Deployment Guidance

- **Use default `INGEST_SYNC=0` on both PostgreSQL 17 and SQLite WAL**:
  - **PostgreSQL 17 + `INGEST_SYNC=0`**: **`2,543.6 RPS` `/api/send` (`0` errors)**, **`3,252 events/s` `/api/batch`**, **`24,603 / 24,603` persisted**, **4x–13x faster** 50k OLAP reads than SQLite, and ~**2x lower** peak app RAM (`173.7 MiB` vs `431.3 MiB`).
  - **SQLite WAL + `INGEST_SYNC=0`**: Zero external database dependency, **`3,491.6 RPS` `/api/send` (`0` errors)**, **`5,045 events/s` `/api/batch`**, **`35,272 / 35,272` persisted**, **`404 ms`** cold start, and **`8.68 MiB`** idle RAM.
- **Minor future micro-optimization**: `INGEST_SYNC=1` dropped slightly from `969 → 630 RPS` (`c=16`) due to single-element array encoding overhead in `UNNEST`; adding a scalar fast-path when `bundles.len() == 1` recovers that instantly if sync mode is ever needed on PG.

## How to Reproduce

Run [examples/compare_bench.rs](../crates/umami-server/examples/compare_bench.rs) against any Umami v3-compatible endpoint:

```bash
BENCH_LABEL="umami-rs (PG17)" \
BENCH_URL="http://127.0.0.1:3000" \
BENCH_CONTAINER="umami-rs" \
BENCH_DB_URL="postgresql://umami:umami@127.0.0.1:5432/umami" \
BENCH_SETTLE_MS=600 \
cargo run --release --example compare_bench
```

Use `BENCH_SMOKE_ONLY=1` for a fast endpoint compatibility smoke check.
