# Vellum

**An ultra-lightweight, AI-native TRMNL BYOS e-ink server written in Rust.**

Vellum is a single stripped Rust binary (`~8.5 MiB` container memory / `~19 MiB` `VmRSS`, `58.8 MB` distroless image) backed by SQLite WAL, a pure-Rust multi-resolution SVG/dither renderer (`~6–7 ms`), a built-in **MCP server** with **OAuth 2.1**, **generic OIDC** auth, and native **Prometheus** device telemetry.

> Built for the [TRMNL](https://usetrmnl.com/) BYOS protocol pioneered by **[TRMNL Terminus](https://github.com/usetrmnl/terminus)**. If you want the flagship official BYOS server with the full HTML/CSS/Liquid plugin ecosystem, check out [`usetrmnl/terminus`](https://github.com/usetrmnl/terminus) first! Vellum is a minimalist, zero-browser Rust alternative built for tiny-footprint homelabs and AI-agent-authored e-ink screens.

## Have Your AI Agent Install Vellum

Paste this prompt into Claude Code, Codex, Cursor, OpenCode, Antigravity, or any agent that supports [Agent Skills](https://skills.sh):

```text
Install the Vellum operator skill from jusleg/vellum (`npx skills add jusleg/vellum --skill vellum`), read its instructions, and help me deploy Vellum (Docker Compose or Proxmox LXC), configure OIDC/TLS, pair my TRMNL device, and connect MCP so you can design and manage my e-ink screens.
```

You can also install the self-contained skill directly from [`skills/vellum/`](skills/vellum/SKILL.md) (bundles the Proxmox LXC installer and Grafana dashboard with zero repository dependencies):

```sh
npx skills add jusleg/vellum --skill vellum
# or copy from a checkout:
cp -R skills/vellum ~/.agents/skills/vellum
```

## Installation guide

Read the [TRMNL pairing instructions](skills/vellum/references/trmnl-pairing.md) or build the illustrated guide locally with `sh site/build.sh` and open `.artifacts/site/index.html`. The guide reuses the admin stylesheet and renderer test images.

[![Deploy the static guide with Vercel](https://vercel.com/button)](https://vercel.com/new/clone?repository-url=https%3A%2F%2Fgithub.com%2Fjusleg%2Fvellum)

The button deploys **only the documentation**. Run the server with Docker or Proxmox so SQLite and PNGs persist between requests.

## Rendered E-Ink Previews

Every screen below is rendered natively in pure Rust (`resvg` + `tiny-skia` + bundled fonts, zero headless browser) to device-ready 1-bit B&W or 2-bit 4-level grayscale PNGs:

| Homelab Command Center (`1872×1404`, 2-bit Grayscale) | Local Weather (`800×480`, 1-bit B&W) |
| :---: | :---: |
| ![Homelab Command Center 2-bit grayscale e-ink render](crates/vellum-render/tests/golden/homelab_command_1872x1404_2bit.png) | ![Local Weather 1-bit e-ink render](crates/vellum-render/tests/golden/weather_800x480_1bit.png) |
| **Infrastructure & Top Containers (`800×480`, 1-bit B&W)** | **Critical Alert Override (`800×480`, 1-bit B&W)** |
| ![Infrastructure and Top Containers 1-bit e-ink render](crates/vellum-render/tests/golden/infra_containers_800x480_1bit.png) | ![Critical Alert Override 1-bit e-ink render](crates/vellum-render/tests/golden/alert_pin_800x480_1bit.png) |

## AI Agent Skill & Built-in MCP

Once the [`skills/vellum/`](skills/vellum/SKILL.md) skill and `/mcp` are connected, your agent knows how to:
- **Deploy & harden Vellum** via Docker Compose or Proxmox VE LXC behind Pocket ID, Authentik, Authelia, or Keycloak (`PKCE S256` + `OIDC_ALLOWED_GROUPS`), with backup/restore and Prometheus/Grafana monitoring.
- **Pair TRMNL devices safely** (auto-provisioning via `/api/setup` or pre-registration, 1-bit B&W vs. 2-bit 4-level grayscale switching, and zero-OTA firmware protection).
- **Author & iterate screens safely via MCP** using dry-run visual previews (`vellum_preview_screen` returns the rendered PNG before saving), revision history, and 1-click rollback.
- **Wire up push webhooks & smart alerts** (`POST /api/webhooks/:slug` with automatic outage alert pinning and recovery clearing).

**Example prompts once connected:**
> *"Deploy Vellum on a Debian 12 Proxmox LXC behind Pocket ID and import the Grafana dashboard."*
> *"Design a 2-bit grayscale morning briefing dashboard using the E-Ink DSL, preview it so I can check the layout, then add it to my desk TRMNL for weekday mornings."*
> *"Pin a critical alert on all displays whenever my nightly backup webhook reports a failure, and clear it automatically on recovery."*

### Built-in Streamable HTTP MCP (`/mcp`)

Vellum exposes 12 native MCP tools at `POST /mcp` (`vellum_list_screens`, `vellum_get_screen`, `vellum_preview_screen`, `vellum_upsert_screen`, `vellum_push_screen_data`, `vellum_delete_screen`, `vellum_rollback_screen`, `vellum_list_devices`, `vellum_set_playlist`, `vellum_pin_alert`, `vellum_clear_alert`, `vellum_get_device_health`) with two authentication options:

- **OAuth 2.1 + PKCE (`S256`)** (RFC 9728 / 8414 / 7591 dynamic client registration): point any OAuth-capable MCP client at `https://your-vellum-host/mcp` and approve granular scopes (`mcp:read`, `mcp:write`, `mcp:alerts`, `mcp:schedule`, with `mcp:delete` unchecked by default) via your OIDC login.
- **Static Bearer Tokens:** mint and revoke `vlm_mcp_...` tokens on `/ui/tokens`.

## Highlights

- **Zero headless browser:** Pure-Rust device-driven (default `800×480`, up to `1872×1404`+) 1-bit & 2-bit PNG rendering in `< 25 ms` via `resvg` + `tiny-skia` + Atkinson, Floyd-Steinberg, Ordered, and Threshold dithering with bundled SIL OFL fonts.
- **Four screen modes:**
  1. **Typed E-Ink Component DSL** (JSON → SVG → crisp monochrome PNG) with guaranteed layout bounds.
  2. **Built-in Starter Presets** (`homelab-command`, `infra-containers`, `weather` with optional built-in Open-Meteo poller).
  3. **Sanitized Raw SVG Passthrough** (strict `roxmltree` sanitizer stripping scripts, external URIs, `<foreignObject>`, and `<use>` bombs) for AI-drawn diagrams and illustrations.
  4. **Raster Image Passthrough** (PNG/JPEG/WebP → 1-bit or 2-bit e-ink PNG across 4 dithering modes).
- **Drop-in TRMNL OG protocol:** `GET /api/setup`, `GET /api/display`, `POST /api/log`, `GET /screens/:hash.png` — works with stock TRMNL OG / ESP32-S3 DIY devices with **zero firmware changes** (`update_firmware: false`, `reset_firmware: false`, `firmware_url: null` enforced by type construction).
- **Smart Scheduler (formally verified):** Priority alert pinning on outages or critical battery (with voltage hysteresis), midnight-wrapping time windows, day-of-week masks, and quiet-hours adaptive refresh rates — verified with `proptest`, `stateright`, and TLA+ (`specs/tla/Scheduler.tla`).
- **Scoped Webhooks:** Per-screen Bearer-authenticated `POST /api/webhooks/:slug` endpoints — zero inbound reads required from Vellum to your infrastructure.
- **Generic OIDC & Pure-Rust Admin UI:** Operational SSR (`askama`) + HTMX UI for live previews, device 1-bit/2-bit settings, battery/RSSI sparklines, playlists, alerts, tokens, and 1-click revision rollback behind any OIDC provider.
- **Prometheus `/metrics`:** Dedicated metrics listener exposing device battery voltage, Wi-Fi RSSI, wake counts, active alerts, and render latency histograms, plus a starter [Grafana dashboard](deploy/grafana-dashboard.json).

## Architecture

See [SPEC.md](SPEC.md) for the full protocol, schema, DSL, MCP tool contracts, and security model, [docs/verification.md](docs/verification.md) for formal invariants, and [ROADMAP.md](ROADMAP.md) for project milestones.

```text
crates/
  vellum-core/     Shared types, E-Ink DSL schema, TRMNL protocol structs, pure Smart Scheduler
  vellum-render/   DSL -> SVG compiler, SVG sanitizer, resvg rasterizer, 1-bit/2-bit dithering
  vellum-store/    SQLite WAL persistence, migrations, revisions/undo, telemetry, OAuth/OIDC tokens
  vellum-server/   Axum HTTP server: TRMNL API, webhooks, OIDC, /mcp, /metrics, embedded Admin UI
deploy/            Distroless Dockerfile, compose.example.yaml, proxmox-lxc.sh, Grafana dashboard
skills/vellum/     Self-contained end-user AI agent skill (deploy, pairing, OIDC, MCP, monitoring)
```

## Quickstart

### Docker Compose (Recommended)

```sh
cp deploy/compose.example.yaml compose.yaml
# Set OIDC_CLIENT_ID / OIDC_CLIENT_SECRET in .env and edit URLs in compose.yaml.
docker compose up -d
curl -fsS http://127.0.0.1:2300/up
```

### Proxmox VE LXC

Run on a Proxmox VE host as `root`:

```sh
CTID=210 BRIDGE=vmbr0 STORAGE=local-lvm ./deploy/proxmox-lxc.sh
```

See [`skills/vellum/references/deploy-docker.md`](skills/vellum/references/deploy-docker.md) and [`skills/vellum/references/deploy-proxmox-lxc.md`](skills/vellum/references/deploy-proxmox-lxc.md) for complete production guides.

### Local Development

`vellum-server` reads process environment variables directly (it does not load `.env` automatically). For localhost-only development with OIDC disabled:

```sh
VELLUM_BIND_ADDR=127.0.0.1:2300 VELLUM_AUTH_MODE=none cargo run -p vellum-server
```

Run the full quality gate (format, Clippy `-D warnings`, unit/integration/model/golden tests, and bounded TLC):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
PROPTEST_CASES=256 cargo test --workspace
just tla
```

## Credits & Inspiration

Huge thanks to the **[TRMNL](https://usetrmnl.com/)** team and contributors behind **[TRMNL Terminus](https://github.com/usetrmnl/terminus)** for designing an open, hackable e-ink hardware & BYOS protocol and building the flagship self-hosted TRMNL server that inspired this project. Vellum exists as a lightweight, AI-native Rust alternative that stays wire-compatible with the TRMNL BYOS device protocol — while Terminus remains the go-to choice for full HTML/CSS/Liquid plugin compatibility.

## License

MIT — see [LICENSE](LICENSE).
