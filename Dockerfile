# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS builder
WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release --locked --bin umami-server && \
    strip /app/target/release/umami-server

FROM debian:bookworm-slim AS runtime

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd -r umami && \
    useradd -r -g umami -d /data -s /sbin/nologin umami && \
    mkdir -p /data && \
    chown -R umami:umami /data

COPY --from=builder /app/target/release/umami-server /usr/local/bin/umami-server

USER umami
WORKDIR /data

ENV HOST=0.0.0.0 \
    PORT=3000 \
    DATABASE_URL="sqlite:///data/umami.db?mode=rwc" \
    RUST_LOG=info,umami_server=info,umami_db=info

VOLUME ["/data"]
EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -sf http://127.0.0.1:3000/api/heartbeat || exit 1

ENTRYPOINT ["/usr/local/bin/umami-server"]
