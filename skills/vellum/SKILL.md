---
name: vellum
description: Deploy, configure, pair TRMNL e-ink displays, connect AI agents via MCP, and push live dashboards to a Vellum server. Use when the user asks to install Vellum on Docker/Compose or Proxmox LXC, configure OIDC login, pair a TRMNL display, connect an MCP client, design or update e-ink screens, or wire webhooks.
---

# Vellum — Operator & AI Agent Skill

Vellum is a single-binary, pure-Rust TRMNL BYOS e-ink server (~10–15 MiB RAM, SQLite WAL, zero headless browser) with built-in MCP (`/mcp`), generic OIDC (`PKCE S256`), scoped webhooks, and Prometheus `/metrics`.

## Choose Your Workflow

Load only the reference file matching the user's request:

| User goal | Read next |
|---|---|
| Deploy with Docker, Docker Compose, or Coolify; set up backups or Prometheus scraping | [references/deploy-docker.md](references/deploy-docker.md) |
| Deploy in a lightweight Proxmox VE unprivileged LXC container (`systemd`) | [references/deploy-proxmox-lxc.md](references/deploy-proxmox-lxc.md) |
| Set up OIDC sign-in (Pocket ID, Authentik, Authelia, Keycloak) & HTTPS/LAN URLs | [references/oidc-tls.md](references/oidc-tls.md) |
| Pair a TRMNL OG / DIY ESP32 display, configure playlists, quiet hours & battery alerts | [references/trmnl-pairing.md](references/trmnl-pairing.md) |
| Connect an AI client to `/mcp` (OAuth 2.1 or Bearer), design screens, or push webhooks | [references/mcp-and-webhooks.md](references/mcp-and-webhooks.md) |

## Non-Negotiable Operational Guardrails

1. **Never commit secrets.** Store OIDC client secrets, device API keys, and webhook/MCP tokens in `.env` (gitignored), a secrets manager, or deployment platform env vars — never in Git.
2. **Keep `VELLUM_ALLOW_DEVICE_SETUP=false` in steady state.** Pre-register devices in `/ui/devices`, or enable setup only for the few minutes needed to pair a new display, then turn it back off.
3. **Use `VELLUM_AUTH_MODE=oidc` outside localhost.** Only use `VELLUM_AUTH_MODE=none` for isolated local development.
4. **Never expose port `9102` (`/metrics`) publicly.** Keep `VELLUM_METRICS_BIND_ADDR` bound to `127.0.0.1:9102` or a private LAN/Docker monitoring network.
5. **Preview before saving screens.** When authoring or editing a screen over `/mcp`, always call `vellum_preview_screen` first to inspect the rendered e-ink PNG before calling `vellum_upsert_screen`.
6. **Confirm destructive actions.** Ask the user before calling `vellum_delete_screen` (especially with `force: true`) or revoking active OAuth/static tokens.

## Core Ports & Environment Variables

| Variable | Default | Purpose |
|---|---|---|
| `VELLUM_BIND_ADDR` | `0.0.0.0:2300` | Main HTTP listener (TRMNL API, webhooks, `/mcp`, OIDC, Admin UI, `/up`) |
| `VELLUM_METRICS_BIND_ADDR` | `127.0.0.1:9102` | Dedicated internal Prometheus `/metrics` listener |
| `VELLUM_DATA_DIR` | `./data` (`/data` in Docker) | Persistent directory for `vellum.db` (SQLite WAL) and `screens/` PNG cache |
| `VELLUM_PUBLIC_BASE_URL` | `http://localhost:2300` | Browser-facing HTTPS URL for OIDC callbacks, OAuth 2.1 metadata, and secure cookies |
| `VELLUM_DEVICE_BASE_URL` | *(falls back to public URL)* | Optional LAN HTTP URL returned to ESP32 TRMNL devices in `/api/display` `image_url` |
| `VELLUM_TIMEZONE` | `UTC` | Default IANA timezone (e.g. `America/Toronto`) for playlists and quiet hours |
| `VELLUM_AUTH_MODE` | `oidc` | `oidc` (production) or `none` (local dev only) |
| `VELLUM_ALLOW_DEVICE_SETUP` | `false` | Enables `GET /api/setup` self-registration when `true` |

## Quick Health Verification

```sh
# Main server health (returns {"status":"ok","service":"vellum"})
curl -fsS http://<host>:2300/up

# Built-in binary healthcheck (works inside distroless containers without curl)
vellum-server --healthcheck

# Internal Prometheus metrics (from the host or monitoring network)
curl -fsS http://127.0.0.1:9102/metrics | head -n 20
```
