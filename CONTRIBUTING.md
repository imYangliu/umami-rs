# Contributing to `umami-rs`

Thank you for your interest in contributing to `umami-rs`!

## Development Setup

1. Install the latest stable Rust toolchain (Edition 2024).
2. Run unit and integration tests:
   ```bash
   cargo test --workspace
   ```
3. Verify formatting and lints:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   ```

## Engineering Guidelines

- **Umami v3 API Compatibility**: Preserve exact HTTP status codes, JSON response field names, nullability, and authorization semantics matching Umami v3.5.1.
- **Dual-Engine SQL Parity**: Any change touching `crates/umami-db` or `crates/umami-analytics` must support both SQLite (WAL + native Rust UDFs) and PostgreSQL:
  - Use `SqlBuilder` numbered placeholders (`?N` on SQLite, `$N` on PostgreSQL).
  - Never use SQLite-only UDFs (`umami_tz_bucket`, `umami_tz_dow`, `umami_tz_hour`, `regexp`) in PostgreSQL SQL branches.
  - Keep `schema_sqlite.sql` and `schema_postgres.sql` columns aligned across all 29 tables.
  - Quote camelCase SQL aliases so PostgreSQL does not fold them to lowercase.
- **Security & Resource Bounds**:
  - Require explicit `APP_SECRET` (never add hardcoded/default secrets).
  - Enforce `require_auth(..., false)` so pending 2FA enrollment cannot bypass protected endpoints.
  - Keep decompression, pagination, date ranges, and ingestion payloads strictly bounded.
- **Verification**:
  - Add focused unit/integration tests for every bug fix or feature.
  - When changing API behavior, run the upstream Umami v3 Playwright API suite (`API_COVERAGE=report pnpm test:api:run`) against a local `umami-server` release build.

## Running Benchmarks

```bash
cargo build --release --bin umami-server
cargo run --release --example load_bench
```

See [docs/BENCHMARKS.md](./docs/BENCHMARKS.md) for methodology and baseline measurements.
