# 部署指南

[English](./DEPLOYMENT.md) | [简体中文](./DEPLOYMENT.zh-CN.md)

## 必需密钥

在任何环境启动 `umami-rs` 前，请先生成安全的 `APP_SECRET`：

```bash
export APP_SECRET="$(openssl rand -hex 32)"
# 可选：启用 2FA（必须为 64 位十六进制字符 / 32 字节）
export TWO_FACTOR_ENCRYPTION_KEY="$(openssl rand -hex 32)"
```

如果 `APP_SECRET` 为空、未设置或仍为占位符 `replace-me-with-a-random-string`，`umami-server` 会直接拒绝启动。

---

## 模式一：单二进制 SQLite WAL 部署（零外部依赖）

适合个人站点、独立产品与低配 VPS（空闲内存约 15–30 MiB）：

```bash
DATABASE_URL="sqlite:///var/lib/umami-rs/umami.db?mode=rwc" \
APP_SECRET="$(openssl rand -hex 32)" \
HOST=127.0.0.1 \
PORT=3000 \
./umami-server
```

### 在线安全备份 SQLite
WAL 模式下请勿在写入期间直接 `cp` 数据库文件，建议使用在线备份命令：

```bash
sqlite3 /var/lib/umami-rs/umami.db ".backup '/backups/umami-$(date +%F).db'"
```

### systemd 服务示例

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

设置 `TimeoutStopSec=30` 可确保收到 `SIGTERM` 时微批任务有充足时间完成内存事件排空与最终落盘。

---

## 模式二：PostgreSQL 部署（多节点 / 高可用）

适合高流量业务或多副本无状态水平扩展：

```bash
DATABASE_URL="postgresql://umami:strong-password@db.internal:5432/umami" \
APP_SECRET="$APP_SECRET" \
TWO_FACTOR_ENCRYPTION_KEY="$TWO_FACTOR_ENCRYPTION_KEY" \
INGEST_BATCH_SIZE=500 \
INGEST_FLUSH_MS=100 \
./umami-server
```

或使用 Docker Compose 一键启动：

```bash
APP_SECRET="$(openssl rand -hex 32)" docker compose --profile postgres up -d
```

---

## 前端托管模式

### 方案 A：前后端彻底分离（推荐生产使用）
将静态构建的 Umami v3 前端部署至 Cloudflare Pages、Netlify、Vercel 或 Nginx，将 `/api/*`、`/script.js`、`/recorder.js`、`/q/*`、`/p/*` 反向代理至 `umami-server`。

Nginx 示例配置：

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

### 方案 B：单进程内置静态托管（`STATIC_DIR`）
指定包含静态 SPA `index.html` 的目录：

```bash
STATIC_DIR=/var/www/umami-frontend/dist \
TRACKER_SCRIPT_PATH=/var/www/umami-frontend/dist/script.js \
RECORDER_SCRIPT_PATH=/var/www/umami-frontend/dist/recorder.js \
APP_SECRET="$APP_SECRET" \
./umami-server
```

- 前端 SPA 路由（如 `/websites/abc`、`/settings`）正常返回 **HTTP 200** 与 `index.html`。
- 未知 `/api/*` 请求依然返回 **JSON HTTP 404**。
- 若显式配置的 `TRACKER_SCRIPT_PATH` / `RECORDER_SCRIPT_PATH` 文件缺失，会返回不可缓存的 **HTTP 404**（绝不会静默返回被缓存的空 200）。

---

## 防广告拦截自定义别名

```bash
TRACKER_SCRIPT_NAME="stats.js,metrics.js"
COLLECT_API_ENDPOINT="/api/collect"
```

---

## 内置 MCP 服务（`/mcp`）

为 Claude Desktop、Cursor 等 AI 客户端提供只读分析查询能力：

```bash
MCP_ENABLED=1
```

1. 登录 Umami 控制台，在 *个人资料 → API Keys* 中创建密钥。
2. 在 MCP 客户端中添加配置：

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

`/mcp` 拒绝 Session JWT 与分享 Token，仅接受有效的 API Key。

---

## GeoIP 数据库配置

下载 MaxMind `GeoLite2-City.mmdb`（以及可选的 `GeoLite2-ASN.mmdb`）后配置：

```bash
GEOLITE_DB_PATH=/etc/geoip/GeoLite2-City.mmdb
GEOLITE_ASN_DB_PATH=/etc/geoip/GeoLite2-ASN.mmdb
```

部署在 Cloudflare 或 Vercel 后方时，除非设置 `SKIP_LOCATION_HEADERS=1`，否则默认自动信任其地理位置响应头（`cf-ipcountry`、`x-vercel-ip-country` 等）。
