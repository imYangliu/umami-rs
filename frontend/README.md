# Static Frontend Hosting

`umami-rs` decouples the backend API from the Umami v3 UI so you can deploy the static frontend independently:

- **Standalone deployment (recommended)**: Build the static Umami v3 SPA separately, deploy `dist/` to any CDN / Nginx / Cloudflare Pages, and proxy `/api/*`, `/script.js`, `/recorder.js`, `/q/*`, and `/p/*` to `umami-server`.
- **Single-node / embedded hosting**: Place your built static SPA bundle under `./frontend/dist` and start `umami-server` with `STATIC_DIR=./frontend/dist` (and optionally `TRACKER_SCRIPT_PATH` / `RECORDER_SCRIPT_PATH`). Client-side SPA routes return HTTP `200` with `index.html`, while unknown `/api/*` paths still return JSON `404`.

See [../docs/DEPLOYMENT.md](../docs/DEPLOYMENT.md) for full Nginx, Docker, and reverse-proxy examples.
