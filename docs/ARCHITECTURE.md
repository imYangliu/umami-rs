# Architecture Guide

[English](./ARCHITECTURE.md) | [简体中文](./ARCHITECTURE.zh-CN.md)

`umami-rs` is a clean-room Rust rewrite of the **Umami v3.5.1** backend designed as a high-performance, low-memory, drop-in replacement for the Node.js/Next.js/Prisma API server. It completely decouples the frontend SPA (deployable standalone to any CDN or served directly via `STATIC_DIR`) while preserving 100% HTTP/JSON wire compatibility.

## Workspace Layout (7 Crates)

```mermaid
flowchart TD
    Server["umami-server\nAxum HTTP router, extractors, SPA fallback"]
    MCP["umami-mcp\nStreamable HTTP /mcp (23 read-only tools)"]
    Analytics["umami-analytics\nOLAP stats, events, funnels, retention, replays, errors"]
    Ingest["umami-ingest\nBot/GeoIP/device detect, micro-batcher, Zstd/Gzip replay codec"]
    Auth["umami-auth\nSession JWT, API key, share/board permission gates"]
    DB["umami-db\nDual SQLite WAL + PostgreSQL pools, 29-table schema, Rust UDFs"]
    Core["umami-core\nConfig, crypto (AES-256-GCM/PBKDF2/HS256), TOTP 2FA, timezone"]

    Server --> MCP
    Server --> Analytics
    Server --> Ingest
    Server --> Auth
    Server --> DB
    Server --> Core
    MCP --> Auth
    MCP --> DB
    MCP --> Core
    Analytics --> DB
    Analytics --> Core
    Ingest --> DB
    Ingest --> Core
    Auth --> DB
    Auth --> Core
    DB --> Core
```

| Crate | Responsibility |
|---|---|
| `umami-core` | Environment configuration (enforcing explicit `APP_SECRET`), Node-compatible cryptography (`AES-256-GCM` 16B IV, `PBKDF2-SHA512`, `HS256` JWT), RFC 6238 TOTP 2FA (12B IV + backup codes + pure-Rust QR PNG), timezone helpers, session/visit ID hashing, and typed error envelopes. |
| `umami-db` | Unified `DbPools` enum supporting **SQLite (WAL)** and **PostgreSQL** with identical 29-table schemas, one-time transactional `schema_meta` initialization (never resurrecting a deleted default admin), native SQLite Rust UDFs, and atomic repository functions. |
| `umami-auth` | Authentication and authorization: session JWTs, API keys (blocked on sensitive auth/admin routes), standalone & board share tokens, strict `can_view_website_section` allowlisting, `can_view_website_section_rows` privacy gates, and mandatory 2FA enrollment enforcement (`403 two-factor-error-setup-required`). |
| `umami-ingest` | Visitor detection (browser/OS/device/referrer/UTM/bot/GeoIP), property flattening with bounded size limits (`256` props / `256 KiB`), error secret redaction, Zstd/Gzip replay compression & bounded streaming decompression (`4 MiB` per chunk / `64 MiB` per recording), and the bounded MPSC micro-batcher with transient retry + graceful shutdown draining. |
| `umami-analytics` | Dual-dialect SQL builder (`?N` on SQLite, `$N` on PostgreSQL), typed filter parsing (`QueryFilters`, segments, cohorts, `epf`/`spf`/`pf_`), core stats, realtime activity, expanded session metrics, funnels (2–8 steps), goals, retention, journeys, attribution, UTM, revenue (4-decimal rounding), performance (CWV), heatmaps, replays, and error tracking. |
| `umami-mcp` | Built-in Streamable HTTP `/mcp` server (disabled by default via `MCP_ENABLED=0`). Accepts **API keys only**, exposes **23 read-only tools**, and dispatches in-process via `tower::ServiceExt::oneshot` with zero extra network hops. |
| `umami-server` | Axum 0.8 HTTP server wiring all 147 OpenAPI route paths (163 upstream route handlers), `/compat/api/*`, `/q/{slug}`, `/p/{slug}`, `/script.js`, `/recorder.js`, `/telemetry.js`, `/openapi.json`, `/mcp`, configurable CORS, hostname resolution, optional `STATIC_DIR` SPA fallback (HTTP 200 HTML navigation while keeping JSON 404 for unknown `/api/*`), and graceful SIGTERM ingestion draining. |

## Dual-Engine Database Design

### SQLite WAL (Single-Node Default)
- **Single writer pool** (`max_connections = 1`) eliminates write-lock contention inside Rust before hitting SQLite.
- **Parallel reader pool** (`max_connections = max(cpu * 2, 4)`, `read_only = true`) allows concurrent OLAP queries under `PRAGMA journal_mode = WAL` and `PRAGMA synchronous = NORMAL`.
- **Native Rust UDFs** registered on every read and write connection:
  - `umami_tz_bucket(ts_ms, unit, timezone)` — DST-accurate calendar bucketing via `chrono-tz`.
  - `umami_tz_dow(ts_ms, timezone)` — localized day-of-week extraction.
  - `umami_tz_hour(ts_ms, timezone)` — localized hour-of-day extraction.
  - `regexp(pattern, text)` — case-insensitive regex matching with a bounded per-thread compiled cache.

### PostgreSQL (Multi-Node / HA)
- Unified async `PgPool` (`max_connections = 32`, `acquire_timeout = 10s`).
- Identical 29 logical tables and column names (`schema_postgres.sql`), using native `UUID`, `TIMESTAMPTZ(6)`, `NUMERIC(19,4)`, `BYTEA`, and `DOUBLE PRECISION`.
- All camelCase aliases are quoted so PostgreSQL preserves JSON key casing.

> **Note on existing upstream Prisma PostgreSQL databases**: Upstream Umami maps its user model to `"user"`, whereas `umami-rs` uses `users` and an explicit `schema_meta` marker table. On startup, `umami-rs` detects incompatible pre-existing schemas and fails fast with a clear error rather than corrupting data.

## Micro-Batcher Ingestion Pipeline

```mermaid
sequenceDiagram
    participant Client as Tracker / Browser
    participant HTTP as umami-server (/api/send)
    participant Chan as Bounded MPSC (1,024 bundles)
    participant Worker as Batcher Task
    participant DB as SQLite WAL / PostgreSQL

    Client->>HTTP: POST /api/send
    HTTP->>HTTP: Validate payload (<= 256 props, <= 256 KiB)
    alt INGEST_SYNC=1
        HTTP->>DB: flush_event_bundles([bundle])
        DB-->>HTTP: Committed
    else Async (default)
        HTTP->>Chan: send_timeout(250ms)
        Note over HTTP,Chan: Returns HTTP 503 if saturated
        Worker->>Chan: Drain up to INGEST_BATCH_SIZE (500) or INGEST_FLUSH_MS (100ms)
        Worker->>DB: Single-transaction batch insert (idempotent event_id)
        alt Transient DB error
            Worker->>DB: Retry (25ms -> 50ms -> 100ms backoff)
        else Permanent batch error
            Worker->>DB: Isolate individual bundles so valid events persist
        end
    end
    HTTP-->>Client: 200 OK { cache, sessionId, visitId }
```

During `SIGTERM` / `SIGINT`, `umami-server` first stops accepting new HTTP connections and finishes in-flight handlers, then closes the MPSC channel and **awaits full drain and final DB flush** before exiting.

## Security Boundaries

- **Explicit `APP_SECRET`**: Refuses startup if missing, blank, or left as `replace-me-with-a-random-string`.
- **One-Time Seed Admin**: Tracked in `schema_meta` so deleting the default `admin` account is permanent across restarts.
- **CPU-Bound Crypto Offloading**: `bcrypt` and `PBKDF2` operations execute on bounded `tokio::task::spawn_blocking` workers.
- **2FA Hardening**: AES-256-GCM secret encryption (12B IV), full-window constant-time TOTP verification, conflict-safe PG lockout reservation, enrollment version guards, and credential-bound partial challenge tokens.
- **Share & Board Privacy**: Explicit section allowlists (`can_view_website_section`), row-level prohibition for board shares (`can_view_website_section_rows`), redacted realtime `events: []` on board shares, and standalone `shareId` suppression for non-editors.
- **Decompression Bomb Defense**: Streaming byte limits on both Gzip and Zstd decoders (`4 MiB` per chunk, `64 MiB` per recording) plus Zstd max window enforcement.
