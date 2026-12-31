<div align="center">

# umami-rs

**High-performance, drop-in Rust rewrite of the [Umami v3](https://github.com/umami-software/umami) web analytics backend**

English | [简体中文](./README.zh-CN.md)

[![Rust](https://img.shields.io/badge/Rust-Edition_2024-orange?logo=rust)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![API Parity](https://img.shields.io/badge/Umami_v3.5.1_API-279%2F279_tests_passing-brightgreen)](#verification)
[![Databases](https://img.shields.io/badge/DB-SQLite_WAL_%7C_PostgreSQL-informational)](#architecture)

</div>

`umami-rs` replaces Umami v3's Node.js / Next.js / Prisma backend with a native **Axum + Tokio + SQLx** server supporting both **SQLite (WAL)** and **PostgreSQL**, keeping **100% HTTP/JSON API compatibility** with the unmodified Umami v3 frontend.

---

## Highlights

- **8.2x Smaller Docker Image**: **`158.7 MiB`** (`debian:bookworm-slim` + stripped `22 MiB` binary) vs **`1.27 GiB`** for official Umami v3.5.1.
- **20.0x–33.1x Faster Cold Start**: **`404–669 ms`** including full 29-table DB migration vs **`13.4 s`** official.
- **24.7x–61.2x Lower Idle RAM**: **`3.5–8.7 MiB`** idle vs **`214.2 MiB`** official (zero Postgres container required in SQLite mode).
- **Up to 49.6x Faster Throughput**: **`17,589 RPS`** on `/api/heartbeat`, **`3,491.6 RPS`** on SQLite `/api/send` (**0 dropped**), **`2,543.6 RPS`** on async `UNNEST` PG17 `/api/send` (**0 errors, 24,603 / 24,603 persisted**).
- **Dual Database Engines**: SQLite (WAL + native Rust `chrono-tz`/`regexp` UDFs) and PostgreSQL (identical 29-table schema, runtime-verified on PG 17).
- **100% Umami v3.5.1 API Coverage**: All 147 OpenAPI route paths (163 upstream handlers), passing **279/279** upstream Playwright black-box API tests and **31/31** Rust unit/integration tests.
- **Built-In Production Parity**: Embedded `script.js` / `recorder.js` with automatic `COLLECT_API_ENDPOINT` rewriting, `CLIENT_IP_HEADER` reverse-proxy support, All-in-One Docker image bundling a pure-static Vite SPA (`STATIC_DIR=/app/public`), and lossless `umami-server import-prisma` migration CLI.
- **Security-Hardened**: Enforced explicit `APP_SECRET`, one-time `schema_meta` admin seeding, full mandatory 2FA enrollment gating, strict share/board privacy isolation, bounded decompression against replay bombs, async `spawn_blocking` crypto offloading, and graceful `SIGTERM` ingestion draining.
- **Built-In Read-Only MCP Server (`/mcp`)**: Streamable HTTP endpoint (API-key auth only, 23 read-only tools) dispatched in-process with zero extra network hops.

---

## Head-to-Head Benchmark vs Official Umami v3.5.1

Measured sequentially on the same **`2 vCPU AMD EPYC-Genoa / 2.0 GiB RAM / Linux 6.12 x86_64`** cloud VPS in Docker. Full tables, latency percentiles, and analysis: **[docs/BENCHMARKS.md](./docs/BENCHMARKS.md)**.

| Metric | Official Umami v3.5.1 (Node 22 + PG17) | `umami-rs` Sync (PG17) | `umami-rs` Async (PG17 `UNNEST`) | `umami-rs` Async (SQLite WAL) |
|---|---:|---:|---:|---:|
| **Docker Image Size** | `1,302.1 MiB` | **`158.7 MiB`** (**8.2x smaller**) | **`158.7 MiB`** | **`158.5 MiB`** (no PG needed) |
| **Cold Start + Migration** | `13,375 ms` | **`669 ms`** (**20.0x**) | **`602 ms`** (**22.2x**) | **`404 ms`** (**33.1x**) |
| **Idle Container RAM** | `214.2 MiB` | **`3.91 MiB`** (**54.8x less**) | **`3.50 MiB`** (**61.2x less**) | **`8.68 MiB`** (**24.7x less**) |
| `GET /api/heartbeat` (`c=32`) | `354.9 RPS` | **`17,588.5 RPS`** (**49.6x**) | `17,512.2 RPS` | `17,437.8 RPS` |
| `POST /api/send` (`c=16`) | `82.6 RPS` | `629.8 RPS` (**7.6x**) | **`2,543.6 RPS`** (**30.8x**, 0 err) | **`3,491.6 RPS`** (**42.3x**, 0 err) |
| `POST /api/batch` (10 ev/req, `c=16`) | `213 ev/s` | `863 ev/s` (**4.1x**) | **`3,252 ev/s`** (**15.3x**, 0 err) | **`5,045 ev/s`** (**23.7x**, 0 err) |
| `GET /active` (50k, `c=16`) | `82.3 RPS` | **`230.6 RPS`** (**2.8x**) | `226.5 RPS` | `134.3 RPS` |
| `GET /stats` 30d+compare (50k, `c=8`) | `29.7 RPS` | **`34.0 RPS`** (**1.1x**) | `31.6 RPS` | `8.0 RPS` |
| `GET /metrics?type=channel` (50k, `c=8`) | `2.7 RPS` | **`6.3 RPS`** (**2.3x**) | `5.0 RPS` | `4.0 RPS` |
| `MIXED Write` (`c=16` + `c=8` 50k read) | `64.2 RPS` | `458.7 RPS` (**7.1x**) | **`1,230.1 RPS`** (**19.2x**) | `77.2 RPS` |

*PostgreSQL batched `UNNEST` ingestion reduced a 500-event batch from 3,500 serial SQL statements to 5, delivering **24,603 / 24,603** persisted events (0 errors on `/api/send` & `/api/batch`). See [docs/BENCHMARKS.md](./docs/BENCHMARKS.md#3-postgresql-unnest-batching-before-vs-after).*

---

## Quick Start

### From Source (SQLite WAL)

```bash
git clone https://github.com/imYangliu/umami-rs.git
cd umami-rs

cp .env.example .env
# Generate a required random APP_SECRET
export APP_SECRET="$(openssl rand -hex 32)"

cargo run --release --bin umami-server
```

Verify it is running:

```bash
curl http://127.0.0.1:3000/api/heartbeat
# {"ok":true}
```

Default seeded account on first boot: **`admin` / `umami`** *(change immediately after login; deleting it is permanent across restarts)*.

### With Docker Compose

**SQLite (zero external dependencies):**

```bash
export APP_SECRET="$(openssl rand -hex 32)"
docker compose up -d --build
```

**PostgreSQL profile:**

```bash
export APP_SECRET="$(openssl rand -hex 32)"
export POSTGRES_PASSWORD="change-me"
docker compose --profile postgres up -d --build
```

---

## Frontend Deployment & Migration

`umami-rs` supports both decoupled and All-in-One deployments:

1. **All-in-One Docker Image (Default `Dockerfile`)**: Multi-stage build bundling the pure-static Vite SPA (`frontend/`) at `STATIC_DIR=/app/public` alongside `umami-server` (defaulting to SQLite WAL at `/data/umami.db`). Built-in `script.js` / `recorder.js` assets are embedded and automatically rewrite `"/api/send"` when `COLLECT_API_ENDPOINT` is customized.
2. **Decoupled SPA**: Host the built static Umami v3 frontend on Cloudflare Pages, Netlify, Vercel, or Nginx, and proxy `/api/*`, `/script.js`, `/recorder.js`, `/q/*`, and `/p/*` to `umami-server`.
3. **Lossless Migration from Upstream Umami (Prisma PG)**:
   ```bash
   umami-server import-prisma \
     --from "postgresql://umami:pass@host:5432/umami" \
     --to "sqlite:///data/umami.db?mode=rwc" \
     --force
   ```

Detailed Nginx, systemd, PostgreSQL, All-in-One, migration, and MCP recipes: **[docs/DEPLOYMENT.md](./docs/DEPLOYMENT.md)**.

---

## Architecture

A 7-crate Rust workspace:

```text
crates/
├── umami-core       # Config, crypto (AES-256-GCM/PBKDF2/HS256), TOTP 2FA, timezone
├── umami-db         # Dual SQLite WAL + PostgreSQL pools, 29-table schema, Rust UDFs
├── umami-auth       # JWT, API key, share & board permission gates, 2FA enforcement
├── umami-ingest     # Detection, bounded flattening, micro-batcher, Zstd/Gzip replay codec
├── umami-analytics  # Dual-dialect SQL builder, stats, events, funnels, retention, errors
├── umami-mcp        # Streamable HTTP /mcp server (API-key auth, 23 read-only tools)
└── umami-server     # Axum HTTP server, SPA fallback, CORS, graceful shutdown draining
```

Deep dive: **[docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md)**.

---

## Key Environment Variables

See [.env.example](./.env.example) for the complete template.

| Variable | Required | Default | Description |
|---|:---:|---|---|
| `APP_SECRET` | **Yes** | — | Random secret (`openssl rand -hex 32`). Startup rejects missing/placeholder values. |
| `DATABASE_URL` | No | `sqlite://umami.db?mode=rwc` | `sqlite://...` or `postgresql://...` connection URI. |
| `SQLITE_CACHE_SIZE_KB` | No | `-8000` | Per-connection SQLite page cache limit in KiB. |
| `HOST` / `PORT` | No | `0.0.0.0` / `3000` | Bind address (supports hostnames) and port. |
| `TWO_FACTOR_ENCRYPTION_KEY` | No | unset | 64-char hex key (32 bytes) to enable TOTP 2FA endpoints. |
| `INGEST_BATCH_SIZE` | No | `500` | Max event bundles per micro-batch DB transaction. |
| `INGEST_FLUSH_MS` | No | `100` | Max interval between timed batch flushes. |
| `INGEST_SYNC` | No | `0` | Set to `1` for synchronous write-before-response (default `0` recommended for both PG17 and SQLite). |
| `STATIC_DIR` | No | unset | Optional static SPA directory served with HTTP 200 fallback. |
| `TRACKER_SCRIPT_PATH` | No | unset | Optional override path to `script.js` (missing returns non-cacheable `404`; otherwise uses `<STATIC_DIR>/script.js` or embedded default). |
| `RECORDER_SCRIPT_PATH` | No | unset | Optional override path to `recorder.js` (missing returns non-cacheable `404`; otherwise uses `<STATIC_DIR>/recorder.js` or embedded default). |
| `TRACKER_SCRIPT_NAME` | No | unset | Comma-separated ad-blocker-friendly script aliases. |
| `COLLECT_API_ENDPOINT` | No | unset | Optional alias path for `POST /api/send` (automatically rewrites `"/api/send"` in served tracker scripts). |
| `CLIENT_IP_HEADER` | No | unset | Optional custom reverse-proxy header for real client IP lookup (falls back cleanly when blank/missing). |
| `MCP_ENABLED` | No | `0` | Set to `1` to expose Streamable HTTP `/mcp` (API keys only). |
| `CORS_MAX_AGE` | No | `86400` | `Access-Control-Max-Age` duration in seconds. |
| `GEOLITE_DB_PATH` | No | unset | Path to MaxMind `GeoLite2-City.mmdb`. |

---

## Verification

```bash
# Lint, unit & integration tests (31/31 passing)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Reproducible head-to-head benchmark against any Umami v3 server
BENCH_LABEL="umami-rs" BENCH_URL="http://127.0.0.1:3000" \
BENCH_DB_URL="postgresql://umami:umami@127.0.0.1:5432/umami" \
cargo run --release --example compare_bench
```

All 147 Umami v3.5.1 OpenAPI paths are implemented and verified against the unmodified upstream Playwright API suite (`279/279 passed`, run with `API_COVERAGE=report pnpm test:api:run`; the 6 saved-funnel/goal sub-endpoints not exercised by upstream Playwright are covered in Rust integration tests).

---

## Documentation

- [Architecture Guide](./docs/ARCHITECTURE.md) | [架构设计文档](./docs/ARCHITECTURE.zh-CN.md)
- [Deployment Guide](./docs/DEPLOYMENT.md) | [部署指南](./docs/DEPLOYMENT.zh-CN.md)
- [Performance Benchmarks](./docs/BENCHMARKS.md) | [性能对比压测报告](./docs/BENCHMARKS.zh-CN.md)
- [Contributing](./CONTRIBUTING.md) · [Security Policy](./SECURITY.md)

## License

[MIT](./LICENSE). Upstream API and frontend compatibility references [umami-software/umami](https://github.com/umami-software/umami) (MIT).
