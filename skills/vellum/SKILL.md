---
name: vellum
description: Deploy, configure, pair TRMNL e-ink displays, connect AI agents via MCP, and push live dashboards to a Vellum server. Use when the user asks to install Vellum on Docker/Compose or Proxmox LXC, configure OIDC login, pair a TRMNL display, connect an MCP client, design or update e-ink screens, or wire webhooks.
---

# Vellum — Operator & AI Agent Skill

Vellum is a single-binary, pure-Rust TRMNL BYOS e-ink server (`~8.6 MiB` container memory / `~19 MiB` `VmRSS`, SQLite WAL, zero headless browser) with built-in MCP (`/mcp`), generic OIDC (`PKCE S256`), scoped webhooks, and Prometheus `/metrics`.

This skill directory is **self-contained**: it bundles `scripts/proxmox-lxc.sh` and `assets/grafana-dashboard.json` alongside its reference guides, so no Vellum Git checkout is required unless you choose to build from source.

## Choose Your Workflow

Start with the guide matching the user's current step. For a fresh install, follow the guides in sequence (**Deploy → OIDC → TRMNL Pairing → MCP & Webhooks**):

| Step / User goal | Read next |
|---|---|
| 1a. Deploy with Docker, Docker Compose, or Coolify; backups/restore & Prometheus | [references/deploy-docker.md](references/deploy-docker.md) |
| 1b. Deploy in a Proxmox VE unprivileged LXC container (`systemd`) | [references/deploy-proxmox-lxc.md](references/deploy-proxmox-lxc.md) |
| 2. Set up OIDC sign-in (Pocket ID, Authentik, Authelia, Keycloak) & HTTPS/LAN URLs | [references/oidc-tls.md](references/oidc-tls.md) |
| 3. Pair a TRMNL OG / DIY ESP32 display, configure playlists, quiet hours & battery alerts | [references/trmnl-pairing.md](references/trmnl-pairing.md) |
| 4. Connect an AI client to `/mcp` (OAuth 2.1 or Bearer), author screens, bind named sources, or push webhooks | [references/mcp-and-webhooks.md](references/mcp-and-webhooks.md) |

## Non-Negotiable Operational Guardrails

1. **Never commit secrets.** Store OIDC client secrets, device API keys, and webhook/MCP tokens in a gitignored `.env`, secrets manager, or deployment platform env vars — never in Git.
2. **Keep `VELLUM_ALLOW_DEVICE_SETUP=false` in steady state.** Enable it only for the few minutes needed to pair a stock TRMNL device via `/api/setup`, then turn it back off.
3. **Use `VELLUM_AUTH_MODE=oidc` outside localhost.** Only use `VELLUM_AUTH_MODE=none` for isolated local development.
4. **Never expose port `9102` (`/metrics`) publicly.** On bare-metal/LXC, keep `VELLUM_METRICS_BIND_ADDR=127.0.0.1:9102` (or restrict to your monitoring LAN IP via firewall). In Docker, bind `0.0.0.0:9102` inside the container and publish only `127.0.0.1:9102:9102` on the host (or scrape over a private Docker network).
5. **Inspect & preview before saving screens.** Before editing an existing screen over `/mcp`, call `vellum_get_screen` to preserve its existing fields (`auto_alert`, `data`, `bit_depth`, `dither`). Always call `vellum_preview_screen` to verify the rendered PNG before calling `vellum_upsert_screen`.
6. **Confirm destructive actions.** Ask the user before calling `vellum_delete_screen` (especially with `force: true`) calling `vellum_delete_source`, or revoking active OAuth/static tokens.

## Core Ports & Environment Variables

| Variable | Default | Purpose |
|---|---|---|
| `VELLUM_BIND_ADDR` | `0.0.0.0:2300` | Main HTTP listener (TRMNL API, webhooks, `/mcp`, OIDC, Admin UI, `/up`) |
| `VELLUM_METRICS_BIND_ADDR` | `127.0.0.1:9102` | Dedicated internal Prometheus `/metrics` listener |
| `VELLUM_DATA_DIR` | `./data` (`/data` in Docker) | Persistent directory for `vellum.db` (SQLite WAL) and `screens/` PNG cache |
| `VELLUM_PUBLIC_BASE_URL` | `http://localhost:2300` | Browser-facing HTTPS URL for OIDC callbacks, OAuth 2.1 metadata, and `Secure` cookies |
| `VELLUM_DEVICE_BASE_URL` | *(falls back to public URL)* | Optional LAN HTTP URL returned to ESP32 TRMNL devices in `/api/display` `image_url` |
| `VELLUM_TIMEZONE` | `UTC` | Default IANA timezone (e.g. `America/New_York`) for playlists and quiet hours |
| `VELLUM_AUTH_MODE` | `oidc` | `oidc` (production) or `none` (local dev only) |
| `VELLUM_ALLOW_DEVICE_SETUP` | `false` | Enables `GET /api/setup` self-registration when `true` |
| `VELLUM_ALLOW_PRIVATE_POLL_URLS` | `false` | Allows polled named sources to fetch RFC1918/Tailscale LAN URLs (loopback & cloud metadata stay blocked) |

## Quick Health Verification

```sh
# Main server health (returns {"service":"vellum","status":"ok"})
curl -fsS http://<host>:2300/up

# Built-in binary healthcheck (works inside distroless containers with no curl/sh)
docker exec vellum /usr/local/bin/vellum-server --healthcheck
# Or on Proxmox LXC:
pct exec <ctid> -- /usr/local/bin/vellum-server --healthcheck

# Internal Prometheus metrics (from host loopback or private monitoring network)
curl -fsS http://127.0.0.1:9102/metrics | head -n 20
```
