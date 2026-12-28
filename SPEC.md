# Vellum Technical Specification (`v1`)

This document is the source of truth for Vellum's architecture, wire protocols, data model, rendering pipeline, MCP contract, and security boundaries. All crates and parallel work-streams MUST conform to these interfaces.

---

## 1. Goals & Hard Constraints

1. **Memory budget:** `< 25 MiB` RSS steady-state serving 1–10 TRMNL devices (target `~10–15 MiB`). Zero Chromium, zero Node.js, zero Postgres, zero Redis.
2. **Single binary + SQLite:** One statically linked Rust binary (`vellum-server`), one SQLite database file (`WAL` mode), and a static PNG cache directory.
3. **No secrets or environment-specific config in Git:** Zero hardcoded IPs, domains, or tokens anywhere in code, tests, or docs.
4. **Device safety:** `update_firmware` and `reset_firmware` MUST ALWAYS return `false` in `/api/display` responses to protect ESP32-S3 DIY hardware from accidental ESP32-C3 OTA flashes.
5. **Security invariants:**
   - All token comparisons use constant-time equality (`subtle::ConstantTimeEq`).
   - All raw SVGs pass a strict allowlist sanitizer before `resvg` parsing (strip `<script>`, `<foreignObject>`, `on*` attributes, `javascript:` URIs, external `href`/`xlink:href`/`url(...)` fetches, XML entity expansion).
   - Tokens stored hashed (SHA-256) in SQLite; plaintext shown once at creation.
   - Admin UI protected by generic OIDC Authorization Code + PKCE `S256` (+ optional `OIDC_ALLOWED_GROUPS`), with explicit opt-in `VELLUM_AUTH_MODE=none` for local development only.

---

## 2. Cargo Workspace Layout

```text
vellum/
├── Cargo.toml                  Workspace manifest (edition = "2024", resolver = "2")
├── crates/
│   ├── vellum-core/            Zero I/O domain types, DSL AST, validation, TRMNL DTOs
│   ├── vellum-render/          DSL->SVG compiler, SVG sanitizer, resvg + dithering + PNG
│   ├── vellum-store/           SQLite (rusqlite bundled), migrations, repos, revisions
│   └── vellum-server/          Axum router, TRMNL API, webhooks, OIDC, /mcp, /metrics, UI
├── web/                        Lightweight embedded Admin UI assets (HTML/CSS/JS)
└── deploy/                     Dockerfile, compose.example.yaml, grafana-dashboard.json
```

### Crate Dependency DAG (strictly acyclic)
- `vellum-core` → `serde`, `serde_json`, `chrono`, `thiserror`, `uuid`
- `vellum-render` → `vellum-core`, `resvg`, `tiny-skia`, `usvg`, `fontdb`, `image`, `png`, `roxmltree`
- `vellum-store` → `vellum-core`, `rusqlite` (`bundled`), `sha2`, `subtle`, `rand`
- `vellum-server` → `vellum-core`, `vellum-render`, `vellum-store`, `axum`, `tokio`, `reqwest`, `tower-http`, `tracing`, `prometheus-client`, `rust-embed`

---

## 3. TRMNL OG Device Protocol

Vellum implements the standard TRMNL BYOS device endpoints:

### `GET /api/setup`
- **Headers:** `ID` (device MAC address, e.g. `AA:BB:CC:DD:EE:FF`).
- **Behavior:** If auto-provisioning is enabled (`VELLUM_ALLOW_DEVICE_SETUP=true`) or device is pre-registered, returns:
  ```json
  {
    "status": 200,
    "api_key": "<device_access_token>",
    "friendly_id": "<6-char-id>",
    "image_url": "<base_url>/screens/<hash>.png",
    "message": "Welcome to Vellum"
  }
  ```

### `GET /api/display`
- **Headers (all optional except auth):**
  - `ID`: Device MAC address
  - `Access-Token`: Device API key (verified against `devices.api_key_hash` in constant time)
  - `Battery-Voltage`: float volts (e.g. `4.12`)
  - `RSSI`: int dBm (e.g. `-54`)
  - `FW-Version`: string (e.g. `1.8.22`)
  - `Refresh-Rate`: int seconds
  - `Width` / `Height`: optional display dimensions (default `800` × `480`)
- **Side effects:**
  1. Records telemetry sample (`battery_voltage`, `rssi`, `fw_version`, `seen_at`) in `device_telemetry` and updates Prometheus gauges/counters.
  2. Runs the **Smart Scheduler** (§6) to select the next screen & adaptive `refresh_rate`.
  3. Ensures the screen's rendered PNG exists on disk (content-addressed by SHA-256 hash of rendered PNG bytes).
- **Response (`200 OK`):**
  ```json
  {
    "status": 0,
    "image_url": "<VELLUM_DEVICE_BASE_URL>/screens/<sha256_prefix>.png",
    "filename": "<sha256_prefix>.png",
    "refresh_rate": 900,
    "reset_firmware": false,
    "update_firmware": false,
    "firmware_url": null,
    "special_function": "none"
  }
  ```

### `POST /api/log`
- **Headers:** `ID`, `Access-Token`
- **Body:** TRMNL device diagnostic log payload (`{"log": {"logs_array": [...]}}`).
- **Behavior:** Stores latest log entries in SQLite (`device_logs`, ring-buffered per device) and logs structured summary via `tracing::info!`. Returns `204 No Content`.

### `GET /screens/:filename`
- Serves cached `800×480` 1-bit or 2-bit grayscale PNGs with `Content-Type: image/png` and immutable `Cache-Control: public, max-age=31536000, immutable`.
- Filenames validated strictly as `^[a-f0-9]{16,64}\.png$` (no path traversal).

---

## 4. Three-Mode Pure-Rust Renderer (`vellum-render`)

Target canvas: **device-driven dimensions** (default **`800 × 480`** for TRMNL OG, dynamically scaled from each device's `Width`/`Height` headers or stored profile — e.g. TRMNL X `1680×1264`, portrait, or custom DIY e-ink panels), outputting **1-bit (2-level) or 2-bit (4-level) grayscale PNG**.

### Embedded Fonts
Bundle crisp open-licensed fonts directly in the binary via `include_bytes!` and construct `fontdb::Database::new()` **without** `load_system_fonts()` (mapping `sans-serif` and `monospace` explicitly to the bundled fonts). This guarantees zero OS font dependencies in minimal `scratch`/`distroless` containers and bit-for-bit identical rendering across macOS, Linux, and CI:
- Primary sans (e.g., Inter / IBM Plex Sans Bold & Regular)
- Tabular monospace (e.g., JetBrains Mono / IBM Plex Mono Bold & Regular)

### Mode 1: Typed E-Ink Component DSL (`kind: "dsl"`)
A strict JSON document (`ScreenDoc`) compiled directly into pixel-crisp SVG:
```json
{
  "version": 1,
  "title": "Homelab Command Center",
  "subtitle": "Kuma · Prometheus · Caddy",
  "dither": "threshold",
  "bit_depth": 1,
  "header": {
    "eyebrow": "HOMELAB COMMAND",
    "headline": "ALL SYSTEMS NOMINAL",
    "inverted": false,
    "badges": [
      { "value": "5/5", "label": "SERVICES", "inverted": true },
      { "value": "21", "label": "CTRS" },
      { "value": "46°", "label": "PI SOC" },
      { "value": "57°", "label": "PVE CPU" }
    ]
  },
  "body": {
    "type": "columns",
    "weights": [1.4, 1.0],
    "divider": true,
    "children": [ ... ]
  }
}
```
Supported block primitives:
- `columns` / `rows` / `grid` (with explicit weights & gaps)
- `status_list` (dot/DOWN badge, label, 12-beat sparkbars, ping, uptime %)
- `host_card` (title, meta, stacked `CPU`/`RAM`/`DSK` bars with values)
- `bar_chart` (horizontal ranked bars with label, tag pill, proportional fill, value)
- `sparkline` (SVG polyline + baseline + optional hatched secondary bars + axis labels — powers 12h Weather & metrics)
- `forecast_strip` (5-column day cards with condition, precip %, proportional low–high range bar)
- `metric_banner` (inverted black summary bar with title/subtitle & hero figure)
- `brief_card` (editorial title + bullet list / paragraphs for AI daily briefs & alerts)
- `weather_hero` (built-in vector glyph `sun|moon|partly|cloud|fog|rain|snow|storm`, hero temp, feels/H/L, 2×2 telemetry grid)

### Mode 2: Sanitized Raw SVG Passthrough (`kind: "svg"`)
- Accepts an `800×480` SVG string.
- Strict XML sanitizer (`roxmltree` allowlist) removes disallowed tags (`script`, `foreignObject`, `iframe`, `object`, `embed`, `audio`, `video`, `style` external imports) and disallowed attributes (`on*`, external `http(s):`/`file:` URLs).
- Rasterized via `resvg` + `tiny-skia` → quantized/dithered to 1-bit or 2-bit grayscale PNG.

### Mode 3: Raster Image Passthrough (`kind: "image"`)
- Accepts base64 or raw PNG/JPEG/WebP bytes (max `2 MiB`).
- Scales with Lanczos3 (cover/contain), converts to luminance, applies selected dithering algorithm:
  - `atkinson` (default for art/photos — crisp high-contrast e-ink aesthetic)
  - `floyd_steinberg` (smooth tonal gradients)
  - `ordered` (Bayer 4×4 matrix)
  - `threshold` (crisp monochrome diagrams/text)
- Encodes to standard `800×480` 1-bit (`BitDepth::One`) or 2-bit (`BitDepth::Two`) grayscale PNG.

### Built-in Screen Presets (v1)
1. **`homelab-command`** (webhook-fed JSON → DSL)
2. **`infra-containers`** (webhook-fed JSON → DSL, 3-host strip + top-8 containers)
3. **`weather`** (built-in Open-Meteo poller for configurable lat/lon/timezone → DSL)
4. **`alert-pin`** (high-contrast inverted alert screen rendered automatically when an alert is active)

---

## 5. SQLite Data Model (`vellum-store`)

Tables (versioned SQL migrations run automatically at startup):
- `devices`: `id`, `mac` (unique), `name`, `friendly_id`, `api_key_hash`, `width`, `height`, `bit_depth`, `default_refresh_secs`, `quiet_start_hour`, `quiet_end_hour`, `quiet_refresh_secs`, `last_seen_at`, `created_at`
- `device_telemetry`: `id`, `device_id`, `battery_voltage`, `rssi`, `fw_version`, `screen_id`, `recorded_at`
- `device_logs`: `id`, `device_id`, `payload_json`, `recorded_at`
- `screens`: `id`, `slug` (unique), `title`, `kind` (`dsl|svg|image|preset`), `preset_name`, `definition_json`, `data_json`, `dither`, `bit_depth`, `current_revision`, `rendered_hash`, `rendered_at`, `updated_at`
- `screen_revisions`: `id`, `screen_id`, `revision`, `definition_json`, `data_json`, `author` (`ui|mcp|webhook|system`), `note`, `created_at`
- `playlists`: `id`, `device_id`, `name`, `cursor_index`, `updated_at`
- `playlist_items`: `id`, `playlist_id`, `screen_id`, `position`, `enabled`, `start_hour` (nullable), `end_hour` (nullable), `days_mask` (bitmask Mon–Sun)
- `alert_pins`: `id`, `device_id` (nullable = all devices), `key` (unique), `title`, `message`, `severity` (`warn|critical`), `screen_id` (nullable — uses built-in alert screen if null), `expires_at`, `created_at`, `cleared_at`
- `tokens`: `id`, `name`, `scope` (`mcp|webhook|admin`), `screen_slug` (nullable, required for `webhook` scope), `token_hash` (SHA-256), `last_used_at`, `created_at`, `revoked_at`
- `oidc_sessions`: `id`, `subject`, `email`, `name`, `groups_json`, `expires_at`, `created_at`

---

## 6. Smart Scheduler Algorithm

On `GET /api/display` for device `D` at local wall-clock time `T`:
1. **Alert override check:** Query active, unexpired `alert_pins` (`cleared_at IS NULL AND (expires_at IS NULL OR expires_at > T)`) matching `D` or global (`device_id IS NULL`), ordered deterministically by: `severity DESC` (`critical` > `warn`), `device_id IS NOT NULL DESC` (device-specific beats global on tie), `created_at DESC`, `id DESC`.
   - If found: render/return the alert screen immediately, **do not advance `playlist.cursor_index`**, and set `refresh_rate = min(device.default_refresh_secs, 300)` (check back every 5m while an outage is active).
2. **Low-battery guard:** If `Battery-Voltage` header is present and `< VELLUM_LOW_BATTERY_VOLTS` (default `3.45`), optionally surface a subtle low-battery badge or raise a `warn` alert pin.
3. **Time-window playlist filtering:** Load enabled `playlist_items` for `D` whose `days_mask` includes `T.weekday()` and whose `[start_hour, end_hour)` window includes `T.hour()`:
   - `start_hour IS NULL AND end_hour IS NULL` → always eligible.
   - `start_hour < end_hour` → active iff `hour >= start_hour && hour < end_hour`.
   - `start_hour > end_hour` (midnight wrap, e.g. `22..06`) → active iff `hour >= start_hour || hour < end_hour`.
   - `start_hour == end_hour` → inactive (zero-width window).
   - Fallback to all enabled items if no time-windowed item matches.
   - **Empty / zero-enabled playlist:** Return a deterministic built-in fallback screen (`kind = system`) without advancing `cursor_index` or erroring.
4. **Atomic round-robin advance:** Inside a single SQLite `BEGIN IMMEDIATE` transaction, pick item at `cursor_index % eligible.len()` and persist `(cursor_index + 1) % eligible.len()` so concurrent wakes never double-serve or corrupt the cursor.
5. **Quiet-hours adaptive refresh:** Apply the same `[quiet_start_hour, quiet_end_hour)` wrap-around rule (`NULL` disables quiet hours). If active, return `quiet_refresh_secs` (e.g. `3600`); otherwise `default_refresh_secs` (e.g. `900`).
6. **Unconditional firmware safety (`INV-FW-01`):** Every code path MUST emit `"update_firmware": false` and `"reset_firmware": false`.

---

## 7. Scoped Webhooks (`POST /api/webhooks/:slug`)

- **Auth:** `Authorization: Bearer <token>` matching a non-revoked `tokens` row with `scope = 'webhook'` AND `screen_slug = :slug`.
- **Body:** Arbitrary JSON payload (max `128 KiB`) stored in `screens.data_json`.
- **Auto-alert hook (optional):** If payload includes `"down_count": N` with `N > 0` and screen has `auto_alert: true`, automatically upserts an `alert_pin` (`key = "webhook:<slug>"`); when `down_count == 0`, clears it automatically!
- **Render:** Immediately re-renders the screen synchronously (`< 25 ms` local `--release` target), saves new content-addressed PNG, updates `screens.rendered_hash`.
- **Response:** `200 OK` with `{ "slug": "...", "rendered_hash": "...", "render_ms": 12 }`.

---

## 8. Built-In MCP Server (`POST /mcp`)

- **Transport:** MCP Streamable HTTP (`JSON-RPC 2.0`), authenticated via `Authorization: Bearer <token>` with `scope = 'mcp'`.
- **Safety:** All mutating tools support dry-run preview or record a `screen_revisions` snapshot for instant undo via `rollback_screen`.

| Tool | Read/Write | Description |
| --- | --- | --- |
| `vellum_list_screens` | Read | List all screens, kinds, last rendered hash/timestamp, and playlist status |
| `vellum_get_screen` | Read | Inspect a screen's DSL/SVG definition, current data JSON, and recent revisions |
| `vellum_preview_screen` | Read (dry-run) | Validate & render a proposed DSL/SVG/image definition without saving; returns dimensions, render ms, and base64 PNG image |
| `vellum_upsert_screen` | Write | Create or update a screen (`dsl`, `svg`, or `image`), save revision, render PNG |
| `vellum_push_data` | Write | Update a screen's `data_json` and re-render immediately |
| `vellum_rollback_screen` | Write | Restore a screen to a previous revision number and re-render |
| `vellum_delete_screen` | Write | Delete a screen (blocked if it's the sole enabled playlist item unless `force: true`) |
| `vellum_pin_alert` | Write | Pin a priority alert screen (`key`, `title`, `message`, `severity`, `ttl_minutes`) |
| `vellum_clear_alert` | Write | Clear an active alert pin by `key` |
| `vellum_get_playlist` | Read | Inspect a device's playlist order, time windows, and quiet-hours config |
| `vellum_set_playlist` | Write | Update playlist order, enabled flags, time windows, and quiet hours |
| `vellum_get_device_health` | Read | Return battery voltage, RSSI, firmware version, last wake, and recent telemetry trend |

---

## 9. Generic OIDC & Embedded Admin UI

- **Auth (`OIDC_ISSUER_URL`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET`, `OIDC_ALLOWED_GROUPS`):**
  - Discovers `.well-known/openid-configuration` at startup/on-demand.
  - Authorization Code flow with **PKCE `S256`**, `state`, and `nonce`.
  - Validates ID token / userinfo, enforces `OIDC_ALLOWED_GROUPS` (comma-separated, e.g. `admins`) if non-empty.
  - Issues `HttpOnly; Secure; SameSite=Lax` session cookie backed by `oidc_sessions`.
  - When `VELLUM_AUTH_MODE=none` (dev only), bypasses OIDC with a prominent banner.
- **Admin UI (`/`):**
  - Embedded in the binary (`web/`), zero heavy JS build pipeline required (clean vanilla HTML/CSS/JS or Alpine/HTMX-style minimal SPA).
  - Views: Live `800×480` e-ink preview gallery, Playlist & Schedule editor, Active Alerts banner + clear button, Device Health (battery voltage & RSSI sparklines), Webhook & MCP Token manager, Screen Revision history with 1-click rollback.

---

## 10. Prometheus Metrics (`/metrics`)

Exposed at `GET /metrics` (bindable on a dedicated internal port `VELLUM_METRICS_PORT` or gated by token/IP):
- `vellum_device_battery_volts{device,mac}` (gauge)
- `vellum_device_rssi_dbm{device,mac}` (gauge)
- `vellum_device_last_seen_timestamp_seconds{device,mac}` (gauge)
- `vellum_device_wakes_total{device,mac}` (counter)
- `vellum_screen_render_duration_seconds{slug,kind}` (histogram)
- `vellum_screen_render_errors_total{slug,kind}` (counter)
- `vellum_webhook_requests_total{slug,status}` (counter)
- `vellum_mcp_tool_calls_total{tool,status}` (counter)
- `vellum_active_alerts{severity}` (gauge)

---

## 11. Configuration (Environment Variables)

See [.env.example](.env.example) for the complete list. Every runtime secret comes strictly from environment variables (never config files committed to Git).
