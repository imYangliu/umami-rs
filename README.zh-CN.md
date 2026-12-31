<div align="center">

# umami-rs

**高性能、可直接替换的 [Umami v3](https://github.com/umami-software/umami) 后端 Rust 重写版**

[English](./README.md) | 简体中文

[![Rust](https://img.shields.io/badge/Rust-Edition_2024-orange?logo=rust)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![API Parity](https://img.shields.io/badge/Umami_v3.5.1_API-279%2F279_tests_passing-brightgreen)](#验证与对比压测)
[![Databases](https://img.shields.io/badge/DB-SQLite_WAL_%7C_PostgreSQL-informational)](#架构概览)

</div>

`umami-rs` 使用原生 **Axum + Tokio + SQLx** 完整重写了 Umami v3 的 Node.js / Next.js / Prisma 后端，原生支持 **SQLite (WAL)** 与 **PostgreSQL** 双引擎，并与未经修改的 Umami v3 前端保持 **100% HTTP/JSON API 兼容**。

---

## 核心优势

- **镜像体积缩小 8.2 倍**：**`158.7 MiB`**（`debian:bookworm-slim` + strip 后 `22 MiB` 二进制）对比官方 Umami v3.5.1 的 **`1.27 GiB`**。
- **冷启动快 20.0–33.1 倍**：**`404–669 ms`**（含 29 张表建表迁移）对比官方 **`13.4 s`**。
- **空闲内存低 24.7–61.2 倍**：**`3.5–8.7 MiB`** 对比官方 **`214.2 MiB`**（SQLite 模式还彻底省去 Postgres 容器开销）。
- **吞吐最高提升 49.6 倍**：`/api/heartbeat` 达 **`17,589 RPS`**，SQLite `/api/send` 达 **`3,491.6 RPS`**（0 错误、0 丢失），PG17 异步 `UNNEST` `/api/send` 达 **`2,543.6 RPS`**（0 错误、**`24,603 / 24,603` 落盘**）。
- **双数据库引擎**：SQLite（WAL + 原生 Rust `chrono-tz`/`regexp` UDF）与 PostgreSQL（29 张完全一致的物理表，已通过 PG 17 实机验证）。
- **100% 对标 Umami v3.5.1 API**：完整覆盖 147 个 OpenAPI 路径（163 个上游路由处理器），通过上游 **279/279** Playwright API 黑盒测试与 **31/31** Rust 单元/集成测试。
- **开箱即用生产特性**：内置 `script.js` / `recorder.js` 并支持 `COLLECT_API_ENDPOINT` 自动重写、支持 `CLIENT_IP_HEADER` 自定义反代 IP 头、All-in-One Docker 镜像内置纯静态 Vite SPA（`STATIC_DIR=/app/public`），以及无损迁移命令 `umami-server import-prisma`。
- **生产级安全加固**：强制校验非空非占位 `APP_SECRET`、`schema_meta` 一次性管理员初始化（删除后重启绝不复活）、全局强制 2FA 绑定拦截、严格的分享/看板行级隐私隔离、回放流式解压炸弹防护、`spawn_blocking` 异步加密卸载，以及 `SIGTERM` 优雅停机刷盘。
- **内置只读 MCP 服务（`/mcp`）**：支持 Streamable HTTP（仅 API Key 鉴权，暴露 23 个只读工具），进程内直接派发零网络跳数。

---

## 与官方 Umami v3.5.1 同机实测对比

测试环境：**`2 vCPU AMD EPYC-Genoa / 2.0 GiB RAM / Linux 6.12 x86_64`** 云服务器，Docker 隔离顺序实测。完整数据、延迟分位与分析请见：**[docs/BENCHMARKS.zh-CN.md](./docs/BENCHMARKS.zh-CN.md)**。

| 指标 | 官方 Umami v3.5.1（Node 22 + PG17） | `umami-rs` 同步（PG17） | `umami-rs` 异步（PG17 `UNNEST`） | `umami-rs` 异步（SQLite WAL） |
|---|---:|---:|---:|---:|
| **Docker 镜像体积** | `1,302.1 MiB` | **`158.7 MiB`**（**缩小 8.2x**） | **`158.7 MiB`** | **`158.5 MiB`**（免 PG） |
| **冷启动 + 建表迁移** | `13,375 ms` | **`669 ms`**（**快 20.0x**） | **`602 ms`**（**快 22.2x**） | **`404 ms`**（**快 33.1x**） |
| **空闲容器内存** | `214.2 MiB` | **`3.91 MiB`**（**省 54.8x**） | **`3.50 MiB`**（**省 61.2x**） | **`8.68 MiB`**（**省 24.7x**） |
| `GET /api/heartbeat`（`c=32`） | `354.9 RPS` | **`17,588.5 RPS`**（**49.6x**） | `17,512.2 RPS` | `17,437.8 RPS` |
| `POST /api/send`（`c=16`） | `82.6 RPS` | `629.8 RPS`（**7.6x**） | **`2,543.6 RPS`**（**30.8x**，0 错误） | **`3,491.6 RPS`**（**42.3x**，0 错误） |
| `POST /api/batch`（10 事件/请求，`c=16`） | `213 ev/s` | `863 ev/s`（**4.1x**） | **`3,252 ev/s`**（**15.3x**，0 错误） | **`5,045 ev/s`**（**23.7x**，0 错误） |
| `GET /active`（50k，`c=16`） | `82.3 RPS` | **`230.6 RPS`**（**2.8x**） | `226.5 RPS` | `134.3 RPS` |
| `GET /stats` 30天+同比（50k，`c=8`） | `29.7 RPS` | **`34.0 RPS`**（**1.1x**） | `31.6 RPS` | `8.0 RPS` |
| `GET /metrics?type=channel`（50k，`c=8`） | `2.7 RPS` | **`6.3 RPS`**（**2.3x**） | `5.0 RPS` | `4.0 RPS` |
| 混合写入（`c=16` 写 + `c=8` 50k 读） | `64.2 RPS` | `458.7 RPS`（**7.1x**） | **`1,230.1 RPS`**（**19.2x**） | `77.2 RPS` |

*PostgreSQL 批量 `UNNEST` 改造将 500 条事件批的 SQL 从 3,500 条降至 5 条，实现 **24,603 / 24,603** 全部落盘（`/api/send` 与 `/api/batch` 0 错误）。详见 [docs/BENCHMARKS.zh-CN.md](./docs/BENCHMARKS.zh-CN.md#3-postgresql-unnest-批量写入优化前后对比)。*

---

## 快速开始

### 源码运行（SQLite WAL）

```bash
git clone https://github.com/imYangliu/umami-rs.git
cd umami-rs

cp .env.example .env
# 必须设置随机 APP_SECRET
export APP_SECRET="$(openssl rand -hex 32)"

cargo run --release --bin umami-server
```

验证服务就绪：

```bash
curl http://127.0.0.1:3000/api/heartbeat
# {"ok":true}
```

首次启动默认初始化账号：**`admin` / `umami`**（*登录后请立即修改密码；删除后重启不会自动复活*）。

### Docker Compose 一键启动

**SQLite 单机版（零外部依赖）：**

```bash
export APP_SECRET="$(openssl rand -hex 32)"
docker compose up -d --build
```

**PostgreSQL 版：**

```bash
export APP_SECRET="$(openssl rand -hex 32)"
export POSTGRES_PASSWORD="change-me"
docker compose --profile postgres up -d --build
```

---

## 前端部署与数据迁移

1. **All-in-One 单容器镜像（默认 `Dockerfile`）**：多阶段构建将纯静态 Vite SPA（`frontend/`）打包至 `STATIC_DIR=/app/public`（默认 SQLite WAL 存储于 `/data/umami.db`）。内置 `script.js` / `recorder.js` 会在配置 `COLLECT_API_ENDPOINT` 时自动重写 `"/api/send"`。
2. **前后端分离**：将静态构建的 Umami v3 前端部署至 Cloudflare Pages、Netlify、Vercel 或 Nginx，将 `/api/*`、`/script.js`、`/recorder.js`、`/q/*`、`/p/*` 反向代理至 `umami-server`。
3. **从官方 Umami（Prisma PostgreSQL）无损迁移**：
   ```bash
   umami-server import-prisma \
     --from "postgresql://umami:pass@host:5432/umami" \
     --to "sqlite:///data/umami.db?mode=rwc" \
     --force
   ```

详细的 Nginx、systemd、PostgreSQL、All-in-One、迁移与 MCP 配置见：**[docs/DEPLOYMENT.zh-CN.md](./docs/DEPLOYMENT.zh-CN.md)**。

---

## 架构概览

7-Crate Rust Workspace 结构：

```text
crates/
├── umami-core       # 配置校验、加密（AES-256-GCM/PBKDF2/HS256）、TOTP 2FA、时区
├── umami-db         # SQLite WAL + PostgreSQL 双连接池、29 张表、原生 Rust UDF
├── umami-auth       # JWT、API Key、分享与看板权限隔离、2FA 强制绑定拦截
├── umami-ingest     # 设备/爬虫检测、有界扁平化、微批入库、Zstd/Gzip 回放编解码
├── umami-analytics  # 双数据库方言 SQL 构建、统计、事件、漏斗、留存、错误追踪
├── umami-mcp        # Streamable HTTP /mcp 服务（仅 API Key，23 个只读工具）
└── umami-server     # Axum HTTP 服务、SPA 静态回退、CORS、优雅停机排空
```

深入阅读：**[docs/ARCHITECTURE.zh-CN.md](./docs/ARCHITECTURE.zh-CN.md)**。

---

## 常用环境变量

完整配置模板见 [.env.example](./.env.example)。

| 变量名 | 必填 | 默认值 | 说明 |
|---|:---:|---|---|
| `APP_SECRET` | **是** | — | 随机密钥（`openssl rand -hex 32`），缺失或占位值将拒绝启动。 |
| `DATABASE_URL` | 否 | `sqlite://umami.db?mode=rwc` | `sqlite://...` 或 `postgresql://...` 连接串。 |
| `SQLITE_CACHE_SIZE_KB` | 否 | `-8000` | 每条 SQLite 连接的页缓存上限（KiB）。 |
| `HOST` / `PORT` | 否 | `0.0.0.0` / `3000` | 监听地址（支持主机名解析）与端口。 |
| `TWO_FACTOR_ENCRYPTION_KEY` | 否 | 空 | 64 位十六进制密钥（32 字节），用于开启 TOTP 2FA。 |
| `INGEST_BATCH_SIZE` | 否 | `500` | 微批写入单事务最大事件包数。 |
| `INGEST_FLUSH_MS` | 否 | `100` | 微批定时刷盘最大间隔（毫秒）。 |
| `INGEST_SYNC` | 否 | `0` | 设为 `1` 时每请求同步落盘后再响应（PG17 与 SQLite 均推荐保持默认 `0`）。 |
| `STATIC_DIR` | 否 | 空 | 可选静态前端目录（SPA 路由返回 HTTP 200）。 |
| `TRACKER_SCRIPT_PATH` | 否 | 空 | 可选 `script.js` 覆盖路径（缺失返回不可缓存 `404`；未设置时依次回退 `<STATIC_DIR>/script.js` 与内置默认资源）。 |
| `RECORDER_SCRIPT_PATH` | 否 | 空 | 可选 `recorder.js` 覆盖路径（缺失返回不可缓存 `404`；未设置时依次回退 `<STATIC_DIR>/recorder.js` 与内置默认资源）。 |
| `TRACKER_SCRIPT_NAME` | 否 | 空 | 逗号分隔的防拦截探针脚本别名。 |
| `COLLECT_API_ENDPOINT` | 否 | 空 | 可选的 `POST /api/send` 自定义别名路径（自动重写探针脚本内的 `"/api/send"`）。 |
| `CLIENT_IP_HEADER` | 否 | 空 | 可选的自定义反向代理真实客户端 IP 请求头（缺失或为空时自动回退）。 |
| `MCP_ENABLED` | 否 | `0` | 设为 `1` 开启 `/mcp` Streamable HTTP 服务（仅限 API Key）。 |
| `CORS_MAX_AGE` | 否 | `86400` | `Access-Control-Max-Age` 缓存秒数。 |
| `GEOLITE_DB_PATH` | 否 | 空 | MaxMind `GeoLite2-City.mmdb` 文件路径。 |

---

## 验证与对比压测

```bash
# 代码格式、Clippy 与全量单元/集成测试（31/31 通过）
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 对任意兼容 Umami v3 的服务运行同款压测
BENCH_LABEL="umami-rs" BENCH_URL="http://127.0.0.1:3000" \
BENCH_DB_URL="postgresql://umami:umami@127.0.0.1:5432/umami" \
cargo run --release --example compare_bench
```

全部 147 个 Umami v3.5.1 OpenAPI 路径均已实现，并通过未修改的上游 Playwright API 黑盒测试套件（`API_COVERAGE=report pnpm test:api:run`：**279/279 通过**；上游未覆盖的 6 个已保存漏斗/目标子接口已在 Rust 集成测试中覆盖）。

---

## 文档导航

- [Architecture Guide](./docs/ARCHITECTURE.md) | [架构设计文档](./docs/ARCHITECTURE.zh-CN.md)
- [Deployment Guide](./docs/DEPLOYMENT.md) | [部署指南](./docs/DEPLOYMENT.zh-CN.md)
- [Performance Benchmarks](./docs/BENCHMARKS.md) | [性能对比压测报告](./docs/BENCHMARKS.zh-CN.md)
- [贡献指南（英文）](./CONTRIBUTING.md) · [安全策略（英文）](./SECURITY.md)

## 开源协议

[MIT](./LICENSE)。上游 API 与前端兼容性参考 [umami-software/umami](https://github.com/umami-software/umami)（MIT 协议）。
