# Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in `umami-rs`, please **do not** open a public GitHub issue with exploit details.

Instead, report it privately via GitHub Security Advisories (or directly to the repository maintainers) with:
- A clear description of the vulnerability and potential impact
- Affected crate(s), endpoint(s), or configuration flags
- Minimal reproduction steps or proof-of-concept

## Security Hardening Notes for Operators

- **Always set `APP_SECRET`** to a unique random secret (`openssl rand -hex 32`). Startup intentionally refuses missing or placeholder values.
- **Change the default admin password immediately** after first boot (`admin` / `umami`).
- **Two-Factor Authentication**: Set `TWO_FACTOR_ENCRYPTION_KEY` to a 64-character hex string (32 bytes, `openssl rand -hex 32`) to enable TOTP 2FA with AES-256-GCM secret encryption.
- **MCP Endpoint (`/mcp`)**: Disabled by default (`MCP_ENABLED=0`). When enabled, `/mcp` accepts **API keys only** (never session JWTs or share tokens) and exposes read-only tools.
- **TLS / Reverse Proxy**: Terminate HTTPS in front of `umami-server` (e.g., Caddy, Nginx, Cloudflare Tunnel) and set appropriate firewall rules on database ports.
