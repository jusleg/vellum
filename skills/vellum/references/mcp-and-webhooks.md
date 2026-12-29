# AI Agent MCP Integration & Scoped Webhooks

Vellum exposes a built-in **Streamable HTTP MCP server** at `POST /mcp` (JSON-RPC 2.0, protocol `2025-03-26`, `POST`-only with no `GET` SSE event stream) and **scoped per-screen webhooks** at `POST /api/webhooks/:slug`.

## 1. Connecting an AI Client to `/mcp`

### Option A: One-Click OAuth 2.1 with Granular Consent (Recommended for Desktop/IDE Clients)

Vellum implements RFC 9728 (`/.well-known/oauth-protected-resource`), RFC 8414 (`/.well-known/oauth-authorization-server`), and RFC 7591 Dynamic Client Registration (`POST /oauth/register`).

1. Add Vellum as a remote HTTP MCP server in your AI client (Claude Desktop, Cursor, VS Code, T3 Code, etc.):
   - **URL:** `https://vellum.example.com/mcp`
2. Your client discovers OAuth 2.1 automatically, opens your browser to sign in through your OIDC IdP, and shows Vellum's **permission consent screen**:
   - `mcp:read` — list/inspect screens, dry-run previews, playlists, device health
   - `mcp:write` — create/update screens, push data, roll back revisions
   - `mcp:alerts` — pin and clear priority alerts
   - `mcp:playlists` — edit device playlists, time windows, quiet hours
   - `mcp:delete` — delete screens *(always unchecked by default — explicit opt-in required)*
   - If the client omits `scope`, `mcp:read` and `mcp:write` are pre-checked by default.
3. Manage or revoke connected AI clients anytime on **`/ui/tokens`** under **Connected OAuth 2.1 MCP Clients**.

### Option B: Static Bearer Token (Headless Scripts / CLI Agents)

1. Open `/ui/tokens`, create a token with scope **`mcp`**, and copy the one-time `vlm_mcp_...` value.
2. Send `Authorization: Bearer vlm_mcp_...` to `POST https://vellum.example.com/mcp`. Static `mcp` tokens grant full MCP tool access and can be revoked individually on `/ui/tokens`.

## 2. Built-in MCP Tools Reference

| Tool | Required scope | Purpose |
|---|---|---|
| `vellum_list_screens` | `mcp:read` | List all screens, kinds, revision numbers, render hashes, and playlist membership |
| `vellum_get_screen` | `mcp:read` | Fetch a screen's `definition_json`, `data_json`, settings, and recent revision history |
| `vellum_preview_screen` | `mcp:read` | **Dry-run** validate and render DSL, SVG, image, or preset; returns inline base64 PNG |
| `vellum_upsert_screen` | `mcp:write` | Save a screen (`dsl`, `svg`, `image`, or `preset`), append a revision, and render PNG |
| `vellum_list_sources` | `mcp:read` | List names, freshness, polling config/status, last update time and screen counts |
| `vellum_get_source` | `mcp:read` | Get metadata, polling status (header values redacted), latest JSON and inferred schema |
| `vellum_upsert_source` | `mcp:write` | Create/configure a push or HTTP-polled source (`poll_url`, `poll_interval_secs`, write-only `poll_headers`) |
| `vellum_push_source` | `mcp:write` | Replace one source's JSON without creating a screen revision |
| `vellum_poll_source` | `mcp:write` | Immediately fetch a configured polled source's HTTP JSON endpoint and return status + schema |
| `vellum_delete_source` | `mcp:delete` | Delete an unused source and revoke its tokens |
| `vellum_push_data` | `mcp:write` | Update `data_json`, append a revision, and re-render immediately (presets only) |
| `vellum_rollback_screen` | `mcp:write` | Non-destructively restore a prior revision's definition, data, kind, preset, dither & bit depth |
| `vellum_delete_screen` | `mcp:delete` | Delete a screen (blocked if sole enabled item in any playlist unless `force: true`) |
| `vellum_pin_alert` | `mcp:alerts` | Pin a priority alert (`warn` or `critical`, optional `ttl_minutes` `1..=525600`) |
| `vellum_clear_alert` | `mcp:alerts` | Clear an active alert pin by `key` |
| `vellum_get_playlist` | `mcp:read` | Inspect a device's playlist items, windows, `days_mask`, and quiet hours |
| `vellum_set_playlist` | `mcp:playlists` | Replace playlist order, windows, `days_mask`, quiet hours, and refresh intervals (`>= 60` s) |
| `vellum_get_device_health` | `mcp:read` | Read battery voltage, RSSI, firmware version, last wake, telemetry trend, and active alerts |

> **Multi-device UUID tip:** `vellum_get_device_health`, `vellum_get_playlist`, and `vellum_set_playlist` allow omitting `device_id` only when exactly 1 device is registered. When multiple devices exist, copy the device UUID from `/ui/devices` (visible in each device's playlist form URL `/ui/devices/<device-uuid>/playlist`).
>
> **Alert key rule:** Manual/MCP alert keys cannot start with `webhook:` or `battery:` (reserved for automatic webhook and critical-battery alerts).

## 3. Recommended Agent Authoring Workflow

1. **Inspect existing state first:**
   - Call `vellum_list_screens` and `vellum_get_device_health` to learn the target device's `width`, `height`, and `bit_depth`.
   - **When editing an existing screen**, ALWAYS call `vellum_get_screen` first and note its `current_revision`, `auto_alert`, `dither`, `bit_depth`, `definition_json`, and `data_json` (`definition_json` and `data_json` are returned as JSON strings, so JSON-decode them before passing `definition`/`data` back as objects). Omitting optional fields in `vellum_upsert_screen` resets them to defaults (`auto_alert: false`, `data: {}`, `bit_depth: 1`), so pass the existing values back!
2. **Dry-run preview:** Call `vellum_preview_screen` with the device's `width`/`height`/`bit_depth` and inspect the returned base64 PNG for contrast and zero clipped text.
3. **Commit:** Call `vellum_upsert_screen` with a concise `note` (e.g. `"add daily brief"`).
4. **Undo if needed:** Call `vellum_rollback_screen` with the previous revision number. *(Note: rollback restores `definition`, `data`, `kind`, `preset_name`, `dither`, and `bit_depth`, while keeping the screen's current `title` and `auto_alert`.)*

## 4. Screen Modes & Minimal Working Examples

### Mode 1: Typed E-Ink DSL (`kind: "dsl"`)

Top-level `definition` fields: `version` (`1`), `title`, optional `header` (`{ eyebrow, headline, inverted, badges }`), required `body` (tagged by `"type"`), and optional `footer`.

Available `body` block `"type"` values (11): `columns`, `rows`, `grid`, `status_list`, `host_card`, `bar_chart`, `sparkline`, `forecast_strip`, `metric_banner`, `brief_card`, `weather_hero`.

Preview first (`vellum_preview_screen`), then save with `vellum_upsert_screen` (adding `"slug"`, `"title"`, and `"note"`):

```json
{
  "name": "vellum_preview_screen",
  "arguments": {
    "kind": "dsl",
    "width": 800,
    "height": 480,
    "bit_depth": 1,
    "definition": {
      "version": 1,
      "title": "Morning Brief",
      "header": {
        "eyebrow": "DAILY BRIEF",
        "headline": "TODAY AT A GLANCE",
        "inverted": false,
        "badges": [{ "value": "3", "label": "TASKS", "inverted": true }]
      },
      "body": {
        "type": "brief_card",
        "title": "Clear morning — 2 meetings after 13:00",
        "subtitle": "Updated 08:00",
        "bullets": [
          "13:30 — Architecture sync",
          "16:00 — Weekly homelab review"
        ],
        "paragraphs": [],
        "inverted": false
      },
      "footer": "VELLUM · MCP"
    }
  }
}
```

### Mode 2: Sanitized Raw SVG (`kind: "svg"`)

Pass `definition` as an SVG string (max **`2 MiB`**). Vellum strips disallowed elements (`<script>`, `<foreignObject>`, `on*`, external URLs, unsafe CSS) and **rejects** XML DTDs (`<!DOCTYPE`/`<!ENTITY`), nesting depth > 48, and nested `<use>` reference chains. Preview with `vellum_preview_screen` (omit `slug`/`title`/`note`), then commit with `vellum_upsert_screen`:

```json
{
  "name": "vellum_upsert_screen",
  "arguments": {
    "slug": "office-sign",
    "title": "Office Sign",
    "kind": "svg",
    "definition": "<svg viewBox=\"0 0 800 480\"><rect x=\"20\" y=\"20\" width=\"760\" height=\"440\" fill=\"none\" stroke=\"#000\" stroke-width=\"6\"/><text x=\"400\" y=\"260\" font-family=\"IBM Plex Sans\" font-size=\"64\" font-weight=\"700\" text-anchor=\"middle\" fill=\"#000\">ON AIR</text></svg>",
    "note": "create office sign"
  }
}
```

### Mode 3: Raster Image Passthrough (`kind: "image"`)

Pass base64-encoded PNG/JPEG/WebP (max **`2 MiB`** decoded) in `definition` (or `{ "image_base64": "..." }`) with `dither` (`atkinson`, `floyd_steinberg`, `ordered`, or `threshold`) and `bit_depth` (`1` or `2`). Preview first (`vellum_preview_screen`), then commit with `vellum_upsert_screen` (adding `slug`/`title`/`note`):

```json
{
  "name": "vellum_preview_screen",
  "arguments": {
    "kind": "image",
    "dither": "atkinson",
    "bit_depth": 2,
    "definition": {
      "image_base64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
    }
  }
}
```

### Mode 4: Built-in Presets (`kind: "preset"`)

**Only `preset` screens consume `data_json` during rendering** (DSL, SVG, and image screens render strictly from `definition_json`). Built-in `preset_name` values:

| `preset_name` | Key `data` fields |
|---|---|
| `homelab-command` | `eyebrow`, `headline`, `down_count` (nonnegative int), `services` (`[{ name, up (bool), ping_ms (int), uptime_pct (float), beats (bool[]) }]`), `hosts` (`[{ name, meta, cpu_pct, ram_pct, disk_pct }]`), `updated_at` |
| `infra-containers` | `eyebrow`, `headline`, `hosts` (`[{ name, meta, cpu_pct, ram_pct, disk_pct }]`), `containers` (`[{ label, value, display_value }]`), `updated_at` |
| `weather` | `location`, `timezone_abbreviation`, `temp_unit`, `current` (`temperature_2m`, `apparent_temperature`, `relative_humidity_2m`, `weather_code`, `wind_speed_10m`, `surface_pressure`, `uv_index`), `hourly`, `daily`, `updated_at` |
| `alert-pin` | `title`, `message`, `severity` (`warn` \| `critical`), `key` |

Example `preset` call (preview with `vellum_preview_screen` omitting `slug`/`title`/`auto_alert`/`note`, or save with `vellum_upsert_screen`):

```json
{
  "name": "vellum_upsert_screen",
  "arguments": {
    "slug": "homelab-command",
    "title": "Homelab Command Center",
    "kind": "preset",
    "preset_name": "homelab-command",
    "auto_alert": true,
    "bit_depth": 1,
    "data": {
      "eyebrow": "HOMELAB COMMAND",
      "down_count": 0,
      "services": [
        { "name": "Gateway", "up": true, "ping_ms": 12, "uptime_pct": 99.98 }
      ],
      "hosts": [
        { "name": "node-01", "meta": "4c / 16G", "cpu_pct": 22, "ram_pct": 48, "disk_pct": 35 }
      ]
    },
    "note": "configure homelab preset"
  }
}
```

## Named sources (push or HTTP polling)

Create both sources before previewing the layout. A source can either **poll any HTTP/HTTPS JSON API automatically** (`poll_url` + `poll_interval_secs` from `60` to `86400` s, optional write-only `poll_headers`) or receive **pushed JSON** via MCP / a scoped `POST /api/sources/{name}` token.

For Open-Meteo weather (no API key required), configure `weather.local` as a polled source via `vellum_upsert_source` and trigger the first fetch with `vellum_poll_source`:

```json
{
  "name": "weather.local",
  "stale_after_secs": 3600,
  "poll_url": "https://api.open-meteo.com/v1/forecast?latitude=45.50&longitude=-73.57&current=temperature_2m,apparent_temperature,relative_humidity_2m,weather_code,wind_speed_10m&hourly=temperature_2m,precipitation_probability&daily=weather_code,temperature_2m_max,temperature_2m_min&forecast_days=5&timezone=auto",
  "poll_interval_secs": 1800
}
```

Poller guardrails: DNS-pinned HTTP `GET` with redirects disabled, 15 s timeout, 128 KiB JSON response cap, `poll_headers` values redacted on read, and failed polls record `last_poll_error` while keeping the last known good payload intact. Private LAN URLs require `VELLUM_ALLOW_PRIVATE_POLL_URLS=true` (loopback and cloud metadata are always blocked). Pass `"poll_url": null` to disable polling on a source.

For a push-only source like `home.energy`, call `vellum_upsert_source` with `{"name":"home.energy"}`, then push via `vellum_push_source` or create a `source`-scoped token on `/ui/tokens`:

```sh
curl -fsS https://vellum.example.com/api/sources/home.energy \
  -H "Authorization: Bearer $ENERGY_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"usage":"Power use: 1.8 kW"}'
```

Pass these arguments to `vellum_preview_screen`. To save the layout, use the same definition in `vellum_upsert_screen` with a slug and title.

```json
{
  "kind": "dsl", "width": 800, "height": 480, "bit_depth": 1,
  "definition": {
    "version": 1, "title": "Home",
    "body": {
      "type": "metric_banner", "title": "Outside",
      "value": {"source": "weather.local", "path": "current.temperature_2m", "fallback": "N/A"},
      "unit": "°C",
      "subtitle": {"source": "home.energy", "path": "usage"}
    }
  }
}
```

Use `vellum_get_source` to inspect the latest payload. Paths use dots for keys and zero-based array indexes, such as `hourly.temperature_2m.0`. An empty path selects the whole value. Bind text fields, `sparkline` arrays (`values`, `secondary_bars`, `labels`), or `bar_chart` `items` directly. Missing or non-scalar text fields use the fallback, which defaults to `—`. Expired text readings show ` (stale)`.

### Chart arrays & opt-in Liquid

For conditionals, formatting, or computed chart arrays, declare a top-level `sources` map (1–16 aliases → source names) inside `definition` and use Liquid in layout strings:

```json
{
  "kind": "dsl", "width": 800, "height": 480, "bit_depth": 1,
  "definition": {
    "version": 1,
    "sources": { "power": "home.energy", "grid": "home.grid" },
    "title": "{% if stale.power %}Power (stale){% else %}Power{% endif %}",
    "body": {
      "type": "rows",
      "children": [
        {
          "type": "metric_banner",
          "title": "Grid",
          "value": "{% if grid.status == 'ok' %}ONLINE{% else %}{{ grid.status | upcase }}{% endif %}"
        },
        {
          "type": "sparkline",
          "title": "Watts",
          "unit": "W",
          "values": "[{% for w in power.watts %}{{ w | round }}{% unless forloop.last %},{% endunless %}{% endfor %}]"
        }
      ]
    }
  }
}
```

- **Opt-in & safe:** Layouts without `definition.sources` treat `{{` and `{%` as literal text. Source values are never re-evaluated as Liquid and cannot change block `type`, `glyph`, `dither`, or `bit_depth`.
- **Supported subset:** `if`, `unless`, `for item in alias.path` (one loop per field, automatically capped at 128 iterations), `stale.<alias>`, and core string/math/date filters (`default`, `upcase`, `downcase`, `capitalize`, `strip`, `size`, `first`, `last`, `date`, `plus`, `minus`, `times`, `divided_by`, `round`, `floor`, `ceil`). No partials, assignments, or range loops.
- **Bounds:** Up to 4 KiB and 32 tags per field, 128 Liquid fields and 64 KiB total rendered text per screen.

Each push replaces the entire JSON value, up to 128 KiB. A screen can reference 16 sources across 128 bindings. To delete a source, remove it from every current layout first. Recreate the name before restoring an older layout that needs it.

## 5. Scoped Webhooks (`POST /api/webhooks/:slug`)

Use webhooks to push live JSON telemetry directly into a `preset` screen without giving Vellum inbound access to your infrastructure.

1. In `/ui/tokens`, create a **`webhook`** token scoped to one exact screen slug (e.g. `homelab-command`).
2. Push JSON (`<= 128 KiB`) matching the preset's schema (`up` is a boolean — omitting `up` defaults to `true`, so always set `up` explicitly!):

```sh
curl -fsS -X POST https://vellum.example.com/api/webhooks/homelab-command \
  -H "Authorization: Bearer vlm_wh_<token>" \
  -H "Content-Type: application/json" \
  -d '{
    "eyebrow": "HOMELAB COMMAND",
    "down_count": 0,
    "services": [
      {"name": "Gateway", "up": true, "ping_ms": 12, "uptime_pct": 99.98},
      {"name": "Auth", "up": true, "ping_ms": 8, "uptime_pct": 100.0}
    ]
  }'
```

### Webhook Guarantees

- **In-place updates:** Webhook pushes update `data_json` and re-render immediately **without** appending to `screen_revisions`.
- **Automatic outage alert (`auto_alert: true`):** If the screen has `auto_alert` enabled and the JSON includes a **nonnegative integer** `"down_count"`:
  - `down_count > 0` upserts critical alert `webhook:<slug>` (preempting devices with `<= 300` s refresh).
  - `down_count == 0` clears **only** `webhook:<slug>` — manual and battery alerts are never touched.
