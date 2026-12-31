# syntax=docker/dockerfile:1

FROM node:22-alpine AS frontend-builder
WORKDIR /build
RUN apk add --no-cache git
COPY frontend ./frontend
RUN cd frontend && \
    node scripts/prepare-upstream.mjs && \
    cd .umami-upstream && \
    corepack enable && \
    pnpm install --frozen-lockfile && \
    cd /build/frontend && \
    ../frontend/.umami-upstream/node_modules/.bin/vite build

FROM rust:1-bookworm AS backend-builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked --bin umami-server && \
    strip /app/target/release/umami-server

FROM debian:bookworm-slim AS runtime

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd -g 1000 umami && \
    useradd -u 1000 -g 1000 -d /data -s /sbin/nologin umami && \
    mkdir -p /data /app/public && \
    chown -R umami:umami /data

COPY --from=backend-builder /app/target/release/umami-server /usr/local/bin/umami-server
COPY --from=frontend-builder /build/frontend/dist /app/public

USER umami
WORKDIR /data

ENV HOST=0.0.0.0 \
    PORT=3000 \
    DATABASE_URL="sqlite:///data/umami.db?mode=rwc" \
    STATIC_DIR="/app/public" \
    RUST_LOG=info,umami_server=info,umami_db=info

VOLUME ["/data"]
EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -sf http://127.0.0.1:3000/api/heartbeat || exit 1

ENTRYPOINT ["/usr/local/bin/umami-server"]
