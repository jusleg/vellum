# Vellum Roadmap & Swarm Plan

## Swarm Parallel Tracks (Phase 1–3)

The Cargo workspace is partitioned so multiple agents can work in parallel with minimal file overlap:

- **Track A (`crates/vellum-core` + `crates/vellum-store`):**
  - Finalize DSL AST, validation rules, TRMNL DTOs, and error types in `vellum-core`.
  - Implement SQLite migrations, repositories, constant-time hashed token auth, screen revisions/undo, alert pins, telemetry storage, and Smart Scheduler logic in `vellum-store`.
  - Full unit test suite against in-memory SQLite (`:memory:`).

- **Track B (`crates/vellum-render`):**
  - Bundle crisp open-source sans & mono fonts (`include_bytes!`).
  - Implement DSL → SVG compiler for all primitives (`header`, `columns`, `status_list`, `host_card`, `bar_chart`, `sparkline`, `forecast_strip`, `metric_banner`, `brief_card`, `weather_hero`).
  - Implement strict `roxmltree` SVG sanitizer + `resvg`/`tiny-skia` rasterizer + Atkinson, Floyd-Steinberg, Ordered, and Threshold 1-bit/2-bit PNG encoder.
  - Port the 3 homelab presets (`homelab-command`, `infra-containers`, `weather`) + `alert-pin` screen with golden-PNG visual tests.

- **Track C (`crates/vellum-server` — Protocol, Webhooks, OIDC, Metrics):**
  - Wire `axum` server, `/up` healthcheck, TRMNL device API (`/api/setup`, `/api/display`, `/api/log`, `/screens/:filename`), scoped webhooks (`POST /api/webhooks/:slug` with auto-alert hook), Open-Meteo background poller, generic OIDC (PKCE `S256` + `OIDC_ALLOWED_GROUPS`), and Prometheus `/metrics`.
  - Integration tests covering auth rejection (`401`/`403`), device wake loop, alert override, quiet-hours refresh rate, and webhook push → instant PNG render.

- **Track D (`crates/vellum-server/src/mcp.rs` + `web/`):**
  - Implement MCP Streamable HTTP (`POST /mcp`) with all 12 tools defined in `SPEC.md` §8 (including dry-run `vellum_preview_screen` returning base64 PNG and `vellum_rollback_screen`).
  - Build the lightweight embedded Admin UI (`web/`) for live `800×480` preview, playlist & time-window editor, alert pin/clear, device battery/RSSI charts, token creation/revocation, and revision rollback.

- **Track E (`deploy/` + Verification & Cutover):**
  - Multi-stage minimal `Dockerfile` (multi-arch `amd64`/`arm64`), `compose.example.yaml`, starter Grafana dashboard JSON for `vellum_*` metrics.
  - Visual verification of all rendered PNGs (default `800×480` + alternate device dimensions), memory benchmark (`< 25 MiB` RSS hard ceiling, `~10–15 MiB` target), and side-by-side shadow deployment before device cutover.

## Milestones

- [x] **Phase 0:** Private repository initialized, `SPEC.md`, `ROADMAP.md`, `AGENTS.md`, Cargo workspace scaffold, CI workflow.
- [ ] **Phase 1 (MVP):** TRMNL protocol + SQLite + pure-Rust renderer + webhooks + `/metrics` + 3 built-in homelab/weather screens.
- [ ] **Phase 2 (AI & Smart Scheduling):** `/mcp` server + alert pinning + quiet hours + raw SVG & Atkinson raster passthrough.
- [ ] **Phase 3 (Admin UI & OIDC):** Embedded Web UI behind generic OIDC (PKCE `S256` + group allowlist).
- [ ] **Phase 4 (Shadow Deploy & Cutover):** Deploy alongside an existing TRMNL server, verify parity & battery metrics, cut over primary device, retire legacy server.
- [ ] **Phase 5 (Open Source):** Scrub review, polish README screenshots/examples, flip GitHub repo to public.
