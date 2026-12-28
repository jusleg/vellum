# Vellum

**An ultra-lightweight, AI-native TRMNL BYOS e-ink server written in Rust.**

Vellum replaces browser-based TRMNL servers (~750 MiB across Ruby, headless Chromium, PostgreSQL, and Valkey) with a **single ~10–15 MiB static Rust binary** backed by SQLite, a pure-Rust SVG/dither renderer, a built-in **MCP server** for AI agents, **generic OIDC** auth, and native **Prometheus** device telemetry.

> **Status (Phase 1–3 complete):** Core TRMNL BYOS protocol (`/api/setup`, `/api/display`, `/api/log`, `/screens/:hash.png`), SQLite WAL persistence, pure-Rust multi-resolution SVG/dither renderer (`~6–7 ms` in `--release`), Smart Scheduler (`proptest` + `stateright` + TLA+ `Scheduler.tla`), scoped webhooks, Open-Meteo poller, dedicated internal Prometheus `/metrics`, built-in Streamable HTTP `/mcp` server (all 12 AI tools), generic OIDC (`PKCE S256` + `OIDC_ALLOWED_GROUPS`), and pure-Rust `askama` + HTMX operational Admin UI are implemented and verified end-to-end (including against a local Pocket ID container). Next up: Phase 4 (Docker multi-arch image, Proxmox LXC script, and standalone `skills/vellum/` end-user skill).

## Highlights

- **Zero headless browser:** Pure-Rust device-driven (default `800×480`) 1-bit & 2-bit PNG rendering in `< 25 ms` via `resvg` + `tiny-skia` + Atkinson / Floyd-Steinberg dithering with bundled fonts.
- **Three rendering modes:**
  1. **Typed E-Ink Component DSL** (JSON → SVG → crisp monochrome PNG) for dashboards with guaranteed layout bounds.
  2. **Sanitized Raw SVG Passthrough** for AI-drawn diagrams, maps, and vector illustrations.
  3. **Raster Image Passthrough** (PNG/JPEG/WebP → Atkinson 2-bit dithered e-ink PNG).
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

## Quickstart (Local Dev)

```sh
cp .env.example .env
cargo run -p vellum-server
```

Verify the full local quality gate (format, clippy `-D warnings`, unit/integration/model/golden tests, and bounded TLC):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
PROPTEST_CASES=256 cargo test --workspace
```

## License

MIT (pending open-source release).
