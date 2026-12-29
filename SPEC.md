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
│   ├── vellum-core/            Zero I/O domain types, pure Smart Scheduler & state transitions, DSL AST, TRMNL DTOs
│   ├── vellum-render/          DSL->SVG compiler, SVG sanitizer, resvg + dithering + PNG
│   ├── vellum-store/           SQLite (rusqlite bundled), migrations, repos, revisions, BEGIN IMMEDIATE txns
│   └── vellum-server/          Axum router, TRMNL API, webhooks, OIDC, /mcp, /metrics, askama SSR templates (`templates/`, planned Phase 3)
├── web/                        Static CSS/HTMX/JS assets embedded via `rust-embed` (planned Phase 3)
├── deploy/                     Dockerfile, compose.example.yaml, proxmox-lxc.sh, grafana-dashboard.json (planned Phase 4)
└── skills/vellum/              Standalone user-installable agent skill for deployment & MCP usage (planned Phase 4)
```

### Crate Dependency DAG (strictly acyclic)
- `vellum-core` → `serde`, `serde_json`, `chrono`, `thiserror`, `uuid` (pure decision functions take generic `T: chrono::TimeZone` — zero I/O)
- `vellum-render` → `vellum-core`, `resvg` (re-exports `resvg::usvg` & `resvg::usvg::fontdb`), `tiny-skia`, `image`, `png`, `roxmltree`
- `vellum-store` → `vellum-core`, `rusqlite` (`bundled`), `chrono-tz`, `sha2`, `subtle`, `rand`
- `vellum-server` → `vellum-core`, `vellum-render`, `vellum-store`, `axum`, `tokio`, `reqwest`, `tower-http`, `tracing`, `prometheus-client`, `rust-embed` (+ `askama` added in Phase 3)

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
    "image_url": "<VELLUM_DEVICE_BASE_URL>/screens/<hash>.png",
    "message": "Welcome to Vellum"
  }
  ```

### `GET /api/display`
- **Headers:**
  - `Access-Token` (**required**): Device API key; authenticates the device by constant-time comparison of `SHA-256(Access-Token)` against `devices.api_key_hash`.
  - `ID` (optional): Device MAC address; if present, MUST match the authenticated device's stored MAC (mismatch returns `401 Unauthorized`).
  - `Battery-Voltage`: optional float volts (e.g. `4.12`)
  - `RSSI`: optional int dBm (e.g. `-54`)
  - `FW-Version`: optional string (e.g. `1.8.22`)
  - `Refresh-Rate`: optional int seconds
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
- Serves cached grayscale PNGs rendered to the requesting device's `(width, height, bit_depth)` (default `800×480` 1-bit for TRMNL OG) with `Content-Type: image/png` and immutable `Cache-Control: public, max-age=31536000, immutable`.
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
- Accepts an SVG string (authored with `viewBox` for resolution independence; scaled cleanly to the target device `(width, height)` canvas).
- Strict XML sanitizer (`roxmltree` allowlist) removes disallowed tags (`script`, `foreignObject`, `iframe`, `object`, `embed`, `audio`, `video`, `style` external imports) and disallowed attributes (`on*`, external `http(s):`/`file:` URLs).
- Rasterized via `resvg` + `tiny-skia` → quantized/dithered to 1-bit or 2-bit grayscale PNG at the target `(width, height)`.

### Mode 3: Raster Image Passthrough (`kind: "image"`)
- Accepts base64 or raw PNG/JPEG/WebP bytes (max `2 MiB`).
- Scales with Lanczos3 (cover/contain) to the target device `(width, height)`, converts to luminance, applies selected dithering algorithm:
  - `atkinson` (default for art/photos — crisp high-contrast e-ink aesthetic)
  - `floyd_steinberg` (smooth tonal gradients)
  - `ordered` (Bayer 4×4 matrix)
  - `threshold` (crisp monochrome diagrams/text)
- Encodes to 1-bit (`BitDepth::One`) or 2-bit (`BitDepth::Two`) grayscale PNG matching the target `(width, height, bit_depth)`.

### Built-in Screen Presets (v1)
1. **`homelab-command`** (webhook-fed JSON → DSL)
2. **`infra-containers`** (webhook-fed JSON → DSL, 3-host strip + top-8 containers)
3. **`weather`** (weather preset fed via webhook or Open-Meteo JSON → DSL)
4. **`alert-pin`** (high-contrast inverted alert screen rendered automatically when an alert is active)

---

## 5. SQLite Data Model (`vellum-store`)

Tables (versioned SQL migrations run automatically at startup):
- `devices`: `id`, `mac` (unique), `name`, `friendly_id`, `api_key_hash`, `width`, `height`, `bit_depth`, `timezone` (nullable IANA string; falls back to `VELLUM_TIMEZONE`, default `UTC`), `default_refresh_secs`, `quiet_start_hour`, `quiet_end_hour`, `quiet_refresh_secs`, `last_seen_at`, `created_at`
- `device_telemetry`: `id`, `device_id`, `battery_voltage`, `rssi`, `fw_version`, `screen_id`, `recorded_at`
- `device_logs`: `id`, `device_id`, `payload_json`, `recorded_at`
- `screens`: `id`, `slug` (unique), `title`, `kind` (`dsl|svg|image|preset`), `preset_name`, `definition_json`, `data_json`, `auto_alert` (boolean, default `false`), `dither`, `bit_depth`, `current_revision`, `content_hash` (SHA-256 of canonical definition+data+dither), `rendered_hash` (default `800×480` preview PNG hash), `rendered_at`, `updated_at`
- `screen_renders`: `id`, `screen_id`, `content_hash`, `width`, `height`, `bit_depth`, `png_hash`, `rendered_at` — unique on `(screen_id, content_hash, width, height, bit_depth)` so multi-resolution device PNGs are cached cleanly alongside the default preview
- `sources`: `name`, `data_json`, `updated_at`, `stale_after_secs`
- `screen_sources`: `screen_id`, `name` link each current layout to its sources. Screen edits and rollback replace these links atomically.
- `screen_revisions`: `id`, `screen_id`, `revision`, `definition_json`, `data_json`, `author` (`ui|mcp|system`), `note`, `created_at`
- `playlists`: `id`, `device_id`, `name`, `cursor_index`, `updated_at`
- `playlist_items`: `id`, `playlist_id`, `screen_id`, `position`, `enabled`, `start_hour` (nullable), `end_hour` (nullable), `days_mask` (7-bit mask: `Mon = 1 << 0` .. `Sun = 1 << 6`, `0x7F` = every day, default `127`)
- `alert_pins`: `id`, `device_id` (nullable = all devices), `key` (unique), `title`, `message`, `severity` (`warn|critical`), `screen_id` (nullable — uses built-in alert screen if null), `expires_at`, `created_at`, `cleared_at`
- `tokens`: `id`, `name`, `scope` (`mcp|webhook|source|admin`), `screen_slug` (screen slug for webhook tokens, source name for source tokens), `token_hash` (SHA-256), `last_used_at`, `created_at`, `revoked_at`
- `oidc_pending_auth`: `state_hash` (primary key, SHA-256), `nonce`, `pkce_verifier`, `redirect_to`, `expires_at`, `created_at` (single-use; deleted atomically on callback)
- `oidc_sessions`: `id`, `token_hash` (unique SHA-256 of cookie token), `subject`, `email`, `name`, `groups_json`, `expires_at`, `created_at`

---

## 6. Smart Scheduler Algorithm

Pure decision logic lives in `vellum-core` (taking explicit `now: DateTime<T>` where `T: chrono::TimeZone` — resolved in `vellum-store`/`vellum-server` from `device.timezone`, falling back to `VELLUM_TIMEZONE`, default `UTC`); `vellum-store` wraps state read + cursor update in a single SQLite `BEGIN IMMEDIATE` transaction.

On `GET /api/display` for device `D` at resolved local wall-clock time `T`:
1. **Telemetry & critical-battery pin maintenance (before scheduling):** Record `device_telemetry` and update Prometheus gauges. If `Battery-Voltage` is present:
   - Below `VELLUM_CRITICAL_BATTERY_VOLTS` (default `3.30`): upsert device-scoped `warn` alert pin `key = "battery:<device_id>"` (`expires_at = T + 24h`).
   - At or above `VELLUM_CRITICAL_BATTERY_VOLTS + 0.15` (hysteresis recovery, default `3.45`): clear `key = "battery:<device_id>"` if active.
   - In the intermediate hysteresis band `[VELLUM_CRITICAL_BATTERY_VOLTS, VELLUM_CRITICAL_BATTERY_VOLTS + 0.15)`: do not create a new battery pin, and preserve any already-active `battery:<device_id>` pin unchanged until voltage reaches the recovery threshold or the pin expires.
2. **Alert override check:** Query active, unexpired `alert_pins` (`cleared_at IS NULL AND (expires_at IS NULL OR expires_at > T)`) matching `D` or global (`device_id IS NULL`), ordered deterministically by **numeric severity rank** (`CASE severity WHEN 'critical' THEN 2 WHEN 'warn' THEN 1 ELSE 0 END DESC` — never textual `severity DESC`, since `'warn' > 'critical'` alphabetically), then `device_id IS NOT NULL DESC` (device-specific beats global on tie), then `created_at DESC`, then `id DESC`.
   - If found: render/return the alert screen immediately, **do not advance `playlist.cursor_index`**, and set `refresh_rate = min(device.default_refresh_secs, 300)` (check back every 5m while an outage is active).
3. **Time-window playlist filtering:** Load enabled `playlist_items` for `D` ordered deterministically by `position ASC, id ASC`, and keep items whose `days_mask` includes `T.weekday()` and whose `[start_hour, end_hour)` window includes `T.hour()`:
   - `start_hour IS NULL AND end_hour IS NULL` → always eligible.
   - `start_hour IS NULL XOR end_hour IS NULL` (single-null window) → rejected at write validation; treated as inactive defensively on read.
   - `start_hour < end_hour` → active iff `hour >= start_hour && hour < end_hour`.
   - `start_hour > end_hour` (midnight wrap, e.g. `22..06`) → active iff `hour >= start_hour || hour < end_hour`.
   - `start_hour == end_hour` → inactive (zero-width window).
   - Fallback to all enabled items (ordered `position ASC, id ASC`) if no time-windowed item matches.
   - **Empty / zero-enabled playlist:** Return an ephemeral built-in fallback screen rendered in memory (not stored as a `screens` DB row) without advancing `cursor_index` or erroring.
4. **Atomic round-robin advance:** Inside the `BEGIN IMMEDIATE` transaction, pick item at `cursor_index % eligible.len()` and persist `(cursor_index + 1) % eligible.len()` so concurrent wakes never double-serve or corrupt the cursor.
5. **Quiet-hours adaptive refresh:** Apply the same `[quiet_start_hour, quiet_end_hour)` wrap-around rule (`NULL`/`NULL` disables quiet hours; single-null rejected at write validation and treated as disabled). If active, return `quiet_refresh_secs` (e.g. `3600`); otherwise `default_refresh_secs` (e.g. `900`).
6. **Unconditional firmware safety (`INV-FW-01`):** Every code path MUST emit `"update_firmware": false` and `"reset_firmware": false`.

---

## 7. Live data

### Named sources

`POST /api/sources/:name` accepts up to 128 KiB of JSON. A bearer token with scope `source` must match that exact name. A successful push replaces the last sample and timestamp and returns 204. Invalid or mismatched credentials return 401. Deleting an unused source revokes its tokens.

Names contain 1 to 64 lowercase ASCII letters, digits, underscores, hyphens and dots. Each dot-separated segment starts with a letter or digit. DSL text fields accept `{"source":"weather.local","path":"current.temperature_2m","fallback":"N/A"}`. Each screen supports 128 bindings and 16 sources. Preview and device renders resolve a single snapshot before cache lookup. The cache key includes displayed values and stale markers. A positive `stale_after_secs` adds ` (stale)` at expiry. Missing values, strings over 1024 bytes, objects, arrays and null use the fallback or `—`.

### Scoped Webhooks (`POST /api/webhooks/:slug`)

- **Auth:** `Authorization: Bearer <token>` matching a non-revoked `tokens` row with `scope = 'webhook'` AND `screen_slug = :slug`.
- **Body:** Arbitrary JSON payload (max `128 KiB`) stored in `screens.data_json` in place (high-frequency webhook data updates do **not** append `screen_revisions` rows, preventing unbounded history growth; manual/UI/MCP mutations and `vellum_push_data` still append revisions).
- **Auto-alert hook (optional):** If payload includes `"down_count": N` with `N > 0` and `screens.auto_alert == true`, automatically upserts an `alert_pin` (`key = "webhook:<slug>"`); when `down_count == 0`, clears **only** `key = "webhook:<slug>"` (`INV-WH-01`).
- **Render:** Immediately updates `screens.content_hash`, synchronously renders the default preview PNG (`< 25 ms` local `--release` target), updates `screens.rendered_hash` and `screen_renders` cache, and serves device-specific resolutions lazily on next `/api/display` wake.
- **Response:** `200 OK` with `{ "slug": "...", "rendered_hash": "...", "render_ms": 12 }`.

---

## 8. Built-In MCP Server (`POST /mcp`)

- **Transport:** MCP Streamable HTTP (`JSON-RPC 2.0`), supporting **both**:
  1. **MCP OAuth 2.1 Authorization** (`/.well-known/oauth-protected-resource` RFC 9728, `/.well-known/oauth-authorization-server` RFC 8414, `POST /oauth/register` RFC 7591 DCR, `GET/POST /oauth/authorize` PKCE `S256` with Pocket ID login + granular permission consent UI, `POST /oauth/token` with refresh rotation) enforcing user-selected scopes: `mcp:read`, `mcp:write`, `mcp:alerts`, `mcp:playlists`, `mcp:delete`.
  2. **Static Bearer tokens** (`Authorization: Bearer <token>` with `scope = 'mcp'`) created in `/ui/tokens` for headless automation (grants all 5 MCP scopes).
Screen revisions preserve bindings. Rollback uses current readings and fails if a referenced name no longer exists. Source pushes do not create revisions.

| Tool | Read/Write | Description |
| --- | --- | --- |
| `vellum_list_screens` | Read | List all screens, kinds, last rendered hash/timestamp, and playlist status |
| `vellum_get_screen` | Read | Inspect a screen's DSL/SVG definition, current data JSON, and recent revisions |
| `vellum_preview_screen` | Read (dry-run) | Validate & render a proposed DSL/SVG/image definition without saving; returns dimensions, render ms, and base64 PNG image |
| `vellum_upsert_screen` | Write | Create or update a screen (`dsl`, `svg`, or `image`), save revision, render PNG |
| `vellum_list_sources` | `mcp:read` | List names, freshness, last update time and screen counts |
| `vellum_get_source` | `mcp:read` | Get metadata, latest JSON and an inferred schema for a name |
| `vellum_upsert_source` | `mcp:write` | Create a name or set its expiry without changing the reading |
| `vellum_push_source` | `mcp:write` | Replace one source's JSON without creating a screen revision |
| `vellum_delete_source` | `mcp:delete` | Delete an unused source and revoke its tokens |
| `vellum_push_data` | Write | Update a screen's `data_json` and re-render immediately |
| `vellum_rollback_screen` | Write | Restore a screen to a previous revision number and re-render |
| `vellum_delete_screen` | Write | Delete a screen (blocked if it's the sole enabled playlist item unless `force: true`) |
| `vellum_pin_alert` | Write | Pin a priority alert screen (`key`, `title`, `message`, `severity`, `ttl_minutes`) |
| `vellum_clear_alert` | Write | Clear an active alert pin by `key` |
| `vellum_get_playlist` | Read | Inspect a device's playlist order, time windows, and quiet-hours config |
| `vellum_set_playlist` | Write | Update playlist order, enabled flags, time windows, and quiet hours |
| `vellum_get_device_health` | Read | Return battery voltage, RSSI, firmware version, last wake, and recent telemetry trend |

---

### Live data and history

Keep the newest 50 snapshots per screen on revision writes and the newest 2,000 telemetry rows per device on insert. Revision numbers continue increasing after pruning. Rollback restores both definition and captured data. Webhooks and polled named sources replace the live payload in place without appending screen revisions. Polled sources run on a background scheduler (`60..=86400` s intervals) with SSRF IP validation (blocking loopback and link-local/metadata unconditionally, and RFC1918/CGNAT/ULA unless `VELLUM_ALLOW_PRIVATE_POLL_URLS=true`), DNS-pinned requests, no redirects, and a 128 KiB JSON response cap. Presets consume the payload, while DSL, SVG and raster screens render their definition. Cache cleanup periodically removes stale render mappings and unreferenced PNGs.

## 9. Generic OIDC & Embedded Admin UI

- **Auth (`OIDC_ISSUER_URL`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET`, `OIDC_ALLOWED_GROUPS`):**
  - Discovers `.well-known/openid-configuration` at startup/on-demand.
  - Callback URI is `<VELLUM_PUBLIC_BASE_URL>/auth/callback` (whereas `VELLUM_DEVICE_BASE_URL`, falling back to `VELLUM_PUBLIC_BASE_URL`, is used for device-facing `image_url` responses in `/api/setup` and `/api/display`).
  - Authorization Code flow with **PKCE `S256`**, `state`, and `nonce` persisted in `oidc_pending_auth` (single-use). The callback requires a matching short-lived HttpOnly browser cookie.
  - Validates ID token / userinfo, enforces `OIDC_ALLOWED_GROUPS` (comma-separated, e.g. `admins`) if non-empty.
  - Issues an opaque CSPRNG `HttpOnly; Secure; SameSite=Lax` session cookie stored SHA-256 hashed in `oidc_sessions.token_hash`.
  - When `VELLUM_AUTH_MODE=none` (dev only), bypasses OIDC with a prominent banner. Non-loopback binds require explicit VELLUM_ALLOW_UNSAFE_NO_AUTH_BIND=true. Login, client registration, token and setup limits use the TCP peer IP, shared by clients behind the same proxy.
- **Admin UI (`/` — planned Phase 3):**
  - Pure-Rust server-rendered HTML (`askama` compile-time-checked templates in `crates/vellum-server/templates/`) + static CSS/HTMX/JS assets in `web/` embedded via `rust-embed`, with zero Node.js build toolchain.
  - Focused on operations & inspection (day-to-day screen authoring lives in `/mcp`): Live e-ink preview gallery, delete/enable/reorder playlist & time-window settings, Active Alerts banner + clear button, Device Health (battery voltage & RSSI sparklines), Webhook & MCP Token manager, and Screen Revision history with 1-click rollback.

---

## 9a. Installable End-User Agent Skill (`skills/vellum/`, planned Phase 4)

In Phase 4, Vellum will ship a standalone, self-contained, user-installable skill at `skills/vellum/SKILL.md` (with progressive-disclosure guides under `skills/vellum/references/`, separate from contributor skills in `.agents/skills/`) so end users can install just that directory into their own AI agent (e.g. `~/.agents/skills/vellum`) without cloning the repo or pulling in contributor verification rules. It will cover:
- Deploying Vellum via Docker Compose or a single-command Proxmox LXC script (using bundled snippets or versioned release URLs rather than repo-relative `deploy/` paths),
- Configuring generic OIDC (PKCE `S256` + group allowlist) and reverse-proxy TLS,
- Pairing TRMNL devices (`/api/setup`, `/api/display`) and verifying firmware safety (`INV-FW-01`),
- Connecting an agent to `POST /mcp` to author, dry-run preview, push, schedule, and roll back e-ink screens and scoped webhooks.

---

## 10. Prometheus Metrics (`/metrics`)

Exposed exclusively on a dedicated internal Axum listener bound to `VELLUM_METRICS_BIND_ADDR` (default `127.0.0.1:9102`; never served on the main `VELLUM_BIND_ADDR` listener):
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
