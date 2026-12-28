# Vellum

**An ultra-lightweight, AI-native TRMNL BYOS e-ink server written in Rust.**

Vellum replaces browser-based TRMNL servers (~750 MiB across Ruby, headless Chromium, PostgreSQL, and Valkey) with a **single stripped Rust binary** (`~8.6 MiB` container memory / `~19 MiB` `VmRSS`, `58.7 MB` distroless image) backed by SQLite WAL, a pure-Rust SVG/dither renderer, a built-in **MCP server** for AI agents, **generic OIDC** auth, and native **Prometheus** device telemetry.

> **Status (Phase 1–4 implemented):** Core TRMNL BYOS protocol (`/api/setup`, `/api/display`, `/api/log`, `/screens/:hash.png`), SQLite WAL persistence, pure-Rust multi-resolution SVG/dither renderer (`~6–7 ms` in `--release`), Smart Scheduler (`proptest` + `stateright` + TLA+ `Scheduler.tla`), scoped webhooks, Open-Meteo poller, dedicated internal Prometheus `/metrics`, built-in Streamable HTTP `/mcp` server (all 12 AI tools + OAuth 2.1 PKCE with granular permission consent), generic OIDC (`PKCE S256` + `OIDC_ALLOWED_GROUPS`), pure-Rust `askama` + HTMX operational Admin UI, minimal distroless Docker packaging (`deploy/Dockerfile`, `deploy/compose.example.yaml`), Proxmox LXC installer (`deploy/proxmox-lxc.sh`), Grafana dashboard (`deploy/grafana-dashboard.json`), and standalone end-user agent skill (`skills/vellum/`) are ready. Next up: shadow deployment, device cutover, and Phase 5 public release.

## Highlights

- **Zero headless browser:** Pure-Rust device-driven (default `800×480`) 1-bit & 2-bit PNG rendering in `< 25 ms` via `resvg` + `tiny-skia` + Atkinson / Floyd-Steinberg dithering with bundled fonts.
- **Three rendering modes:**
  1. **Typed E-Ink Component DSL** (JSON → SVG → crisp monochrome PNG) for dashboards with guaranteed layout bounds.
  2. **Sanitized Raw SVG Passthrough** for AI-drawn diagrams, maps, and vector illustrations.
  3. **Raster Image Passthrough** (PNG/JPEG/WebP → 1-bit or 2-bit e-ink PNG across 4 dithering modes).
- **Drop-in TRMNL OG protocol:** `GET /api/setup`, `GET /api/display`, `POST /api/log`, `GET /screens/:hash.png` — works with existing TRMNL OG / ESP32-S3 DIY devices with zero firmware changes (OTA firmware push permanently disabled by design).
- **MCP-first for AI agents (`/mcp`):** Compose screens, dry-run preview PNGs, push data, pin urgent outage alerts, adjust playlists, and undo/rollback revisions safely.
- **Smart Scheduler:** Automatic alert pinning on outages/low battery, time-of-day screen windows, and quiet-hours adaptive refresh rates to extend battery life.
- **Scoped Webhooks:** Per-screen Bearer-authenticated `POST /api/webhooks/:slug` endpoints — zero inbound reads required from Vellum to your infrastructure.
- **Generic OIDC (PKCE `S256`):** Works with Pocket ID, Authentik, Authelia, Keycloak, or any OIDC IdP with optional group allowlisting (`OIDC_ALLOWED_GROUPS`).
- **Prometheus `/metrics`:** Native device battery voltage, Wi-Fi RSSI, wake count, and render latency metrics.

## Architecture

See [SPEC.md](SPEC.md) for the full protocol, schema, DSL, MCP tool contracts, and security model, and [ROADMAP.md](ROADMAP.md) for the phased rollout and parallel build tracks.

```text
crates/
  vellum-core/     Shared types, E-Ink DSL schema, validation, TRMNL protocol structs
  vellum-render/   DSL -> SVG compiler, SVG sanitizer, resvg rasterizer, Atkinson/FS dithering
  vellum-store/    SQLite persistence, migrations, screen revisions/undo, telemetry, tokens
  vellum-server/   Axum HTTP server: TRMNL API, webhooks, OIDC, /mcp, /metrics, embedded UI
```

## Quickstart

### Docker Compose (Recommended)

```sh
cp deploy/compose.example.yaml compose.yaml
# Edit VELLUM_PUBLIC_BASE_URL, VELLUM_DEVICE_BASE_URL, and OIDC_* values
docker compose up -d
curl -fsS http://127.0.0.1:2300/up
```

### Proxmox VE LXC

Run on a Proxmox VE host as `root`:

```sh
CTID=210 BRIDGE=vmbr0 STORAGE=local-lvm ./deploy/proxmox-lxc.sh
```

### End-User AI Agent Skill (`skills/vellum/`)

Install the self-contained operator skill into your AI coding/homelab agent (bundles the Proxmox LXC script and Grafana dashboard with zero repository dependencies):

```sh
cp -R skills/vellum ~/.agents/skills/vellum
```

### Local Development

`vellum-server` reads process environment variables directly (it does not load `.env` automatically). For localhost-only development with OIDC disabled:

```sh
VELLUM_BIND_ADDR=127.0.0.1:2300 VELLUM_AUTH_MODE=none cargo run -p vellum-server
```

Verify the full local quality gate (format, clippy `-D warnings`, unit/integration/model/golden tests, and bounded TLC):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
PROPTEST_CASES=256 cargo test --workspace
just tla
```

## License

MIT — see [LICENSE](LICENSE).
