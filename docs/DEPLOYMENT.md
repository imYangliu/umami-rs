# Deployment Guide

[English](./DEPLOYMENT.md) | [简体中文](./DEPLOYMENT.zh-CN.md)

## Required Secrets

Before launching `umami-rs` in any environment, generate a strong `APP_SECRET`:

```bash
export APP_SECRET="$(openssl rand -hex 32)"
# Optional: enable 2FA (must be 64 hex chars / 32 bytes)
export TWO_FACTOR_ENCRYPTION_KEY="$(openssl rand -hex 32)"
```

`umami-server` refuses to start if `APP_SECRET` is unset, blank, or left as `replace-me-with-a-random-string`.

---

## Mode 1: Single-Binary SQLite WAL (Zero External Dependencies)

Ideal for personal sites, indie SaaS, and low-resource VPS instances (15–30 MiB RAM):

```bash
DATABASE_URL="sqlite:///var/lib/umami-rs/umami.db?mode=rwc" \
APP_SECRET="$(openssl rand -hex 32)" \
HOST=127.0.0.1 \
PORT=3000 \
./umami-server
```

### Online SQLite Backup
Because `umami-rs` uses SQLite WAL mode, never `cp` the database file blindly while writes are active. Use SQLite's online backup API:

```bash
sqlite3 /var/lib/umami-rs/umami.db ".backup '/backups/umami-$(date +%F).db'"
```

### systemd Unit Example

```ini
[Unit]
Description=umami-rs Analytics Backend
After=network.target

[Service]
Type=simple
User=umami
WorkingDirectory=/var/lib/umami-rs
EnvironmentFile=/etc/umami-rs.env
ExecStart=/usr/local/bin/umami-server
Restart=on-failure
RestartSec=3
TimeoutStopSec=30

[Install]
WantedBy=multi-user.target
```

`TimeoutStopSec=30` ensures the async ingestion micro-batcher has time to drain and flush all in-memory events on `SIGTERM`.

---

## Mode 2: PostgreSQL (Multi-Node / High Availability)

For high-volume deployments or multiple stateless `umami-server` replicas:

```bash
DATABASE_URL="postgresql://umami:strong-password@db.internal:5432/umami" \
APP_SECRET="$APP_SECRET" \
TWO_FACTOR_ENCRYPTION_KEY="$TWO_FACTOR_ENCRYPTION_KEY" \
INGEST_BATCH_SIZE=500 \
INGEST_FLUSH_MS=100 \
./umami-server
```

Or via Docker Compose:

```bash
APP_SECRET="$(openssl rand -hex 32)" docker compose --profile postgres up -d
```

---

## Frontend Hosting Modes

### Option A: Decoupled Static SPA (Recommended for Production)
Host the built static Umami v3 frontend on Cloudflare Pages, Netlify, Vercel, or Nginx, and proxy `/api/*`, `/script.js`, `/recorder.js`, `/q/*`, and `/p/*` to `umami-server`.

Example Nginx configuration:

```nginx
server {
    listen 443 ssl http2;
    server_name analytics.example.com;

    root /var/www/umami-frontend/dist;
    index index.html;

    location ~ ^/(api|compat/api|mcp|q|p|script\.js|recorder\.js|telemetry\.js|openapi\.json) {
        proxy_pass http://127.0.0.1:3000;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Connection "";
    }

    location / {
        try_files $uri $uri/ /index.html;
    }
}
```

### Option B: Embedded Single-Process / All-in-One Docker (`STATIC_DIR`)
The repository's default `Dockerfile` builds a pure-static Vite SPA from `frontend/` and copies it to `/app/public` (`STATIC_DIR=/app/public`), running as non-root UID/GID `1000:1000` with SQLite WAL at `/data/umami.db`.

You can also point any standalone `umami-server` binary at a built static SPA (`index.html`):

```bash
STATIC_DIR=/var/www/umami-frontend/dist \
APP_SECRET="$APP_SECRET" \
./umami-server
```

- Client-side SPA routes (e.g., `/websites/abc`, `/settings`) return **HTTP 200** with `index.html` when `Accept` includes `text/html`.
- Unknown `/api/*` routes still return **JSON HTTP 404**.
- Tracker/recorder script precedence: explicit `TRACKER_SCRIPT_PATH` / `RECORDER_SCRIPT_PATH` (missing returns a non-cacheable **HTTP 404**) → `<STATIC_DIR>/script.js` (`recorder.js`) → built-in embedded Umami v3 assets.

---

## Ad-Blocker-Friendly Aliases & Custom IP Header

```bash
TRACKER_SCRIPT_NAME="stats.js,metrics.js"
COLLECT_API_ENDPOINT="/api/collect"
CLIENT_IP_HEADER="x-real-ip"
```

- When `COLLECT_API_ENDPOINT` is set, `umami-server` both mounts that `POST` route and automatically rewrites `"/api/send"` inside served tracker scripts and aliases.
- When `CLIENT_IP_HEADER` is set, GeoIP and session hashing prioritize that header and fall back to standard proxy headers if it is missing or blank.

---

## Migrating from Upstream Umami (Prisma PostgreSQL)

Use the built-in `import-prisma` subcommand to migrate losslessly from an upstream Umami v3 Prisma PostgreSQL database (`"user"` table) into either SQLite WAL or `umami-rs` PostgreSQL. It runs in a single atomic transaction and verifies row counts for every migrated table:

```bash
# Into SQLite WAL (single-container default)
umami-server import-prisma \
  --from "postgresql://umami:password@127.0.0.1:5432/umami" \
  --to "sqlite:///data/umami.db?mode=rwc" \
  --force

# Or into a fresh umami-rs PostgreSQL database
umami-server import-prisma \
  --from "postgresql://umami:password@old-db:5432/umami" \
  --to "postgresql://umami:password@new-db:5432/umami"
```

If `--to` is omitted, `DATABASE_URL` is used. Omit `--force` to abort safely when the target database already contains websites or events.

---

## Built-In MCP Server (`/mcp`)

Enable read-only analytics access for AI agents (Claude Desktop, Cursor, etc.):

```bash
MCP_ENABLED=1
```

1. Log in to the Umami dashboard and create an **API Key** under *Profile → API Keys*.
2. Configure your MCP client:

```json
{
  "mcpServers": {
    "umami": {
      "url": "https://analytics.example.com/mcp",
      "headers": {
        "Authorization": "Bearer umami_your_api_key_here"
      }
    }
  }
}
```

`/mcp` rejects session JWTs and share tokens; only active API keys are accepted.

---

## GeoIP Database Setup

Download MaxMind `GeoLite2-City.mmdb` (and optionally `GeoLite2-ASN.mmdb`) and set:

```bash
GEOLITE_DB_PATH=/etc/geoip/GeoLite2-City.mmdb
GEOLITE_ASN_DB_PATH=/etc/geoip/GeoLite2-ASN.mmdb
```

When behind Cloudflare or Vercel, location headers (`cf-ipcountry`, `x-vercel-ip-country`, etc.) are automatically honored unless `SKIP_LOCATION_HEADERS=1` is set.
