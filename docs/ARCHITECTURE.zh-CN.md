# 架构设计文档

[English](./ARCHITECTURE.md) | [简体中文](./ARCHITECTURE.zh-CN.md)

`umami-rs` 是 **Umami v3.5.1** 后端的纯 Rust 重写版本，旨在以高性能、低内存、单二进制部署的方式 100% 兼容原版后端 API。前端 SPA 与后端彻底解耦（可独立部署到 CDN，也可通过 `STATIC_DIR` 由单进程托管），同时保持 HTTP/JSON 协议字节级兼容。

## Workspace 分层（7 个 Crate）

```mermaid
flowchart TD
    Server["umami-server\nAxum HTTP 路由、提取器、SPA 静态回退"]
    MCP["umami-mcp\nStreamable HTTP /mcp（23 个只读工具）"]
    Analytics["umami-analytics\nOLAP 统计、事件、漏斗、留存、回放、错误追踪"]
    Ingest["umami-ingest\n设备/GeoIP/爬虫识别、微批入库、Zstd/Gzip 回放编解码"]
    Auth["umami-auth\nSession JWT、API Key、分享/看板权限校验"]
    DB["umami-db\nSQLite WAL + PostgreSQL 双引擎连接池、29 张表、Rust UDF"]
    Core["umami-core\n配置校验、加解密（AES-256-GCM/PBKDF2/HS256）、TOTP 2FA、时区"]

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

| Crate | 核心职责 |
|---|---|
| `umami-core` | 环境变量配置（强制校验非空非占位 `APP_SECRET`）、与 Node.js 完全兼容的加密层（`AES-256-GCM` 16B IV、`PBKDF2-SHA512`、`HS256` JWT）、RFC 6238 TOTP 2FA（12B IV + 备用码 + 纯 Rust 二维码 PNG）、时区计算、会话/访问 ID 哈希及统一错误信封。 |
| `umami-db` | 统一 `DbPools` 枚举，支持 **SQLite (WAL)** 与 **PostgreSQL** 双引擎 29 张对等物理表；通过 `schema_meta` 事务表实现一次性默认管理员初始化（删除后重启绝不复活）；注册 SQLite 原生 Rust UDF 及原子化仓库方法。 |
| `umami-auth` | 认证与鉴权：Session JWT、API Key（拦截敏感管理/认证路径）、独立分享与看板分享 Token、严格的 `can_view_website_section` 白名单、看板行级隔离 `can_view_website_section_rows`，以及全局强制 2FA 绑定拦截（`403 two-factor-error-setup-required`）。 |
| `umami-ingest` | 访客检测（浏览器/系统/设备/来源/UTM/爬虫/GeoIP）、属性扁平化及容量上限（256 属性 / 256 KiB）、错误日志敏感头/嵌套标签递归脱敏、回放 Zstd/Gzip 压缩与流式限额解压（单分片 4 MiB / 单回放 64 MiB），以及有界 MPSC 微批写入管线（带重试与优雅停机刷盘）。 |
| `umami-analytics` | 双数据库方言 `SqlBuilder`（SQLite 使用 `?N`，PG 使用 `$N`）、类型化过滤器（`QueryFilters`、分群、队列、`epf`/`spf`/`pf_`）、核心统计、实时活动、扩展会话指标、漏斗（2–8 步）、目标、留存、用户路径、归因、UTM、营收（4 位小数定点舍入）、性能（CWV）、热力图、回放和错误追踪。 |
| `umami-mcp` | 内置 Streamable HTTP `/mcp` 端点（默认关闭，`MCP_ENABLED=1` 开启）。**仅接受 API Key 鉴权**，暴露 **23 个只读工具**，通过 `tower::ServiceExt::oneshot` 进程内直接派发，零额外网络跳数。 |
| `umami-server` | Axum 0.8 HTTP 服务，完整承载 147 个 OpenAPI 路径（163 个上游路由处理器）、`/compat/api/*`、`/q/{slug}`、`/p/{slug}`、`/script.js`、`/recorder.js`、`/telemetry.js`、`/openapi.json`、`/mcp`、可配置 CORS、主机名解析、可选 `STATIC_DIR` SPA 回退（HTML 路由返回 200，未知 `/api/*` 仍返回 JSON 404），以及 `SIGTERM` 优雅停机排空。 |

## 双数据库引擎设计

### SQLite WAL（单机默认）
- **单写连接池**（`max_connections = 1`）：在 Rust 层串行化写入，消除库内写锁竞争。
- **并发读连接池**（`max_connections = max(cpu * 2, 4)`，`read_only = true`）：配合 `WAL` + `synchronous = NORMAL` 支持高并发 OLAP 查询与读写并行。
- **原生 Rust UDF**（自动注册到每条读写连接）：
  - `umami_tz_bucket(ts_ms, unit, timezone)`：基于 `chrono-tz` 的夏令时精准时间分桶。
  - `umami_tz_dow(ts_ms, timezone)`：本地时区星期提取。
  - `umami_tz_hour(ts_ms, timezone)`：本地时区小时提取。
  - `regexp(pattern, text)`：大小写不敏感正则匹配（带每线程有界编译缓存）。

### PostgreSQL（多节点 / 高可用）
- 统一异步 `PgPool`（`max_connections = 32`，`acquire_timeout = 10s`）。
- 29 张物理表与 SQLite 逻辑完全一致（`schema_postgres.sql`），使用原生 `UUID`、`TIMESTAMPTZ(6)`、`NUMERIC(19,4)`、`BYTEA` 与 `DOUBLE PRECISION`。
- 所有 camelCase SQL 别名均加双引号，避免 PostgreSQL 自动折叠为小写。

> **关于原版 Prisma PostgreSQL 数据库**：原版 Umami 将用户表映射为 `"user"`，而 `umami-rs` 使用 `users` 表和 `schema_meta` 版本标记。启动时若检测到不兼容的旧版 schema，服务会直接拒绝启动并报错，避免误损数据。

## 微批异步入库管线

```mermaid
sequenceDiagram
    participant Client as 探针 / 浏览器
    participant HTTP as umami-server (/api/send)
    participant Chan as 有界 MPSC (1,024 包)
    participant Worker as 微批后台任务
    participant DB as SQLite WAL / PostgreSQL

    Client->>HTTP: POST /api/send
    HTTP->>HTTP: 校验载荷（<= 256 属性, <= 256 KiB）
    alt INGEST_SYNC=1
        HTTP->>DB: flush_event_bundles([bundle])
        DB-->>HTTP: 已提交
    else 异步模式（默认）
        HTTP->>Chan: send_timeout(250ms)
        Note over HTTP,Chan: 队列饱和时返回 HTTP 503
        Worker->>Chan: 攒够 INGEST_BATCH_SIZE (500) 或 INGEST_FLUSH_MS (100ms)
        Worker->>DB: 单事务批量插入（幂等 event_id）
        alt 瞬态数据库错误
            Worker->>DB: 指数退避重试（25ms -> 50ms -> 100ms）
        else 永久性批次错误
            Worker->>DB: 逐条隔离错误包，保证正常事件落盘
        end
    end
    HTTP-->>Client: 200 OK { cache, sessionId, visitId }
```

收到 `SIGTERM` / `SIGINT` 信号时，`umami-server` 会先停止接收新 HTTP 连接并等待进行中请求结束，然后关闭 MPSC 发送端并**等待所有内存缓冲事件完全刷盘**后再退出进程。

## 安全加固机制

- **强制 `APP_SECRET`**：缺失、空白或占位值直接拒绝启动。
- **一次性默认管理员初始化**：基于 `schema_meta` 标记，删除 `admin` 账号后重启不会复活。
- **CPU 密集加密隔离**：`bcrypt` 与 `PBKDF2` 通过有界 `tokio::task::spawn_blocking` 执行，不阻塞 Tokio 工作线程。
- **2FA 全链路加固**：AES-256-GCM 12B IV 加密密钥、全窗口恒定时间 TOTP 比较、PG 首次锁定原子行锁、注册版本防并发覆盖、部分挑战 Token 绑定密码指纹。
- **分享与看板隐私隔离**：显式模块白名单（`can_view_website_section`）、看板严禁访问行级明细（`can_view_website_section_rows`）、看板实时事件列表强制脱敏为空、非管理者隐藏独立 `shareId`。
- **解压炸弹防护**：Gzip/Zstd 流式解码上限（单分片 `4 MiB`、单回放 `64 MiB`）与 Zstd 最大窗口限制。
