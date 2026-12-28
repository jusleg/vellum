# Vellum Roadmap & Swarm Plan

## Parallel Implementation Tracks (Phase 1–4)

The Cargo workspace is partitioned so contributors or parallel agents can work with minimal file overlap:

- **Track A (`crates/vellum-core` + `crates/vellum-store`):**
  - Finalize DSL AST, validation rules, TRMNL DTOs, error types, and **pure I/O-free Smart Scheduler & revision transition functions** (taking generic `DateTime<T>`) in `vellum-core`.
  - Implement SQLite migrations, repositories, constant-time hashed token auth, screen revisions/undo, alert pins, telemetry storage, and `BEGIN IMMEDIATE` transactional orchestration around `vellum-core` decisions in `vellum-store`.
  - Add `proptest` + targeted `stateright` model tests (`*model*`) against `:memory:` SQLite and bounded `specs/tla/Scheduler.tla` + trace replay (`specs/tla/traces/`).

- **Track B (`crates/vellum-render`):**
  - Bundle crisp open-source sans & mono fonts (`include_bytes!`).
  - Implement DSL → SVG compiler for all primitives (`header`, `columns`, `status_list`, `host_card`, `bar_chart`, `sparkline`, `forecast_strip`, `metric_banner`, `brief_card`, `weather_hero`).
  - Implement strict `roxmltree` SVG sanitizer + `resvg`/`tiny-skia` rasterizer + Atkinson, Floyd-Steinberg, Ordered, and Threshold 1-bit/2-bit PNG encoder.
  - Port the 3 homelab presets (`homelab-command`, `infra-containers`, `weather`) + `alert-pin` screen with golden-PNG visual tests.

- **Track C (`crates/vellum-server` — Protocol, Webhooks, OIDC, Metrics):**
  - Wire `axum` server, `/up` healthcheck, TRMNL device API (`/api/setup`, `/api/display`, `/api/log`, `/screens/:filename`), scoped webhooks (`POST /api/webhooks/:slug` with auto-alert hook), Open-Meteo background poller, generic OIDC (PKCE `S256` + `OIDC_ALLOWED_GROUPS`), and Prometheus `/metrics`.
  - Integration tests covering auth rejection (`401`/`403`), device wake loop, alert override, quiet-hours refresh rate, and webhook push → instant PNG render.

- **Track D (`crates/vellum-server/src/mcp.rs` + Phase 3 Admin UI):**
  - Implement MCP Streamable HTTP (`POST /mcp`) with all 12 tools defined in `SPEC.md` §8 (including dry-run `vellum_preview_screen` returning base64 PNG and `vellum_rollback_screen`).
  - Build the pure-Rust SSR (`askama` in `crates/vellum-server/templates/`) + static HTMX/CSS (`web/`) operational Admin UI for live preview, delete/enable/reorder playlist & schedule settings, alert pin/clear, device battery/RSSI charts, token creation/revocation, and revision rollback (screen authoring stays MCP-first).
  - Verify OIDC end-to-end against a real local **Pocket ID** container in Docker (`PKCE S256` + `OIDC_ALLOWED_GROUPS`), recording the full browser login-to-UI walkthrough as an `.mp4` video attached inline to the PR via `gh pr comment --attach`.

- **Track E (`deploy/` + `skills/vellum/` + Verification & Cutover — Phase 4):**
  - Multi-stage minimal `Dockerfile` (multi-arch `amd64`/`arm64`), `compose.example.yaml`, `deploy/proxmox-lxc.sh` Proxmox LXC install script, starter Grafana dashboard JSON for `vellum_*` metrics, and the standalone user-installable end-user agent skill (`skills/vellum/SKILL.md` + `skills/vellum/references/`).
  - Visual verification of all rendered PNGs (default `800×480` + alternate device dimensions), memory benchmark (`< 25 MiB` RSS hard ceiling, `~10–15 MiB` target), and side-by-side shadow deployment before device cutover.

## Milestones

- [x] **Phase 0:** Private repository initialized, `SPEC.md`, `ROADMAP.md`, `AGENTS.md`, Cargo workspace scaffold, CI workflow, approve-from-proof verification contract & contributor skills.
- [x] **Phase 1 (MVP):** TRMNL protocol + SQLite WAL + pure-Rust multi-resolution renderer + bundled fonts + golden PNGs + Smart Scheduler (`proptest` + `stateright` + `Scheduler.tla`) + scoped webhooks + Open-Meteo poller + dedicated `/metrics` + 3 built-in starter presets.
- [x] **Phase 2 (AI & Smart Scheduling):** Built-in Streamable HTTP `/mcp` server with all 12 tools (including dry-run `vellum_preview_screen` base64 PNG, `vellum_rollback_screen`, alert pinning, playlist/quiet-hours control, raw SVG & Atkinson raster passthrough).
- [x] **Phase 3 (Admin UI & OIDC):** Pure-Rust SSR (`askama`) + HTMX operational Web UI behind generic OIDC (PKCE `S256` + `OIDC_ALLOWED_GROUPS`), plus MCP OAuth 2.1 with granular scope consent, verified end-to-end against a real local Pocket ID Docker container with recorded `.mp4` PR walkthroughs.
- [x] **Phase 4 (Packaging & Standalone End-User Skill):** Minimal distroless multi-arch `deploy/Dockerfile`, `deploy/compose.example.yaml`, `deploy/proxmox-lxc.sh`, `deploy/grafana-dashboard.json`, and standalone `skills/vellum/` end-user agent skill (Consortium-reviewed).
- [ ] **Phase 5 (Shadow Cutover & Open Source):** Side-by-side shadow deployment, live TRMNL device cutover, final scrub review, README screenshots, and flip GitHub repo to public.
