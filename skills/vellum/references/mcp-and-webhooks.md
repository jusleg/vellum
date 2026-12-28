# AI Agent MCP Integration & Scoped Webhooks

Vellum exposes a built-in **Streamable HTTP MCP server** at `POST /mcp` (JSON-RPC 2.0, protocol `2025-03-26`) and **scoped per-screen webhooks** at `POST /api/webhooks/:slug`.

## 1. Connecting an AI Client to `/mcp`

### Option A: One-Click OAuth 2.1 with Granular Consent (Recommended for Desktop/IDE Clients)

Vellum implements RFC 9728 (`/.well-known/oauth-protected-resource`), RFC 8414 (`/.well-known/oauth-authorization-server`), and RFC 7591 Dynamic Client Registration (`POST /oauth/register`).

1. Add Vellum as a remote HTTP MCP server in your AI client (Claude Desktop, Cursor, VS Code, T3 Code, etc.):
   - **URL:** `https://vellum.example.com/mcp`
2. Your client automatically discovers OAuth 2.1, opens your browser to sign in through your OIDC IdP, and shows Vellum's **permission consent screen** where you pick exact scopes:
   - `mcp:read` — list/inspect screens, dry-run previews, playlists, device health
   - `mcp:write` — create/update screens, push data, roll back revisions
   - `mcp:alerts` — pin and clear priority alerts
   - `mcp:playlists` — edit device playlists, time windows, quiet hours
   - `mcp:delete` — delete screens *(unchecked by default)*
3. Manage or revoke connected AI clients anytime on **`/ui/tokens`** under **Connected OAuth 2.1 MCP Clients**.

### Option B: Static Bearer Token (Headless Scripts / CLI Agents)

1. Open `/ui/tokens`, create a token with scope **`mcp`**, and copy the one-time `vlm_mcp_...` value.
2. Send `Authorization: Bearer vlm_mcp_...` to `POST https://vellum.example.com/mcp`. Static `mcp` tokens grant full MCP tool access and can be revoked individually on `/ui/tokens`.

## 2. Built-in MCP Tools Reference

| Tool | Required scope | Purpose |
|---|---|---|
| `vellum_list_screens` | `mcp:read` | List all screens, kinds, revision numbers, render hashes, and playlist membership |
| `vellum_get_screen` | `mcp:read` | Fetch a screen's `definition_json`, `data_json`, and recent revision history |
| `vellum_preview_screen` | `mcp:read` | **Dry-run** validate and render DSL, SVG, image, or preset; returns inline base64 PNG |
| `vellum_upsert_screen` | `mcp:write` | Save a screen (`dsl`, `svg`, `image`, or `preset`), append a revision, and render PNG |
| `vellum_push_data` | `mcp:write` | Update `data_json`, append a revision, and re-render immediately |
| `vellum_rollback_screen` | `mcp:write` | Non-destructively restore a prior revision (appends a new monotonic revision) |
| `vellum_delete_screen` | `mcp:delete` | Delete a screen (blocked if sole enabled item in any playlist unless `force: true`) |
| `vellum_pin_alert` | `mcp:alerts` | Pin a priority alert (`warn` or `critical`, optional `ttl_minutes` `1..=525600`) |
| `vellum_clear_alert` | `mcp:alerts` | Clear an active alert pin by `key` |
| `vellum_get_playlist` | `mcp:read` | Inspect a device's playlist items, windows, `days_mask`, and quiet hours |
| `vellum_set_playlist` | `mcp:playlists` | Replace playlist order, windows, `days_mask`, quiet hours, and refresh intervals (`>= 60` s) |
| `vellum_get_device_health` | `mcp:read` | Read battery voltage, RSSI, firmware version, last wake, telemetry trend, and active alerts |

> **Alert key rule:** Manual/MCP alert keys cannot start with `webhook:` or `battery:` (those prefixes are reserved for automatic webhook and critical-battery alerts).

## 3. Recommended Agent Authoring Workflow

1. **Inspect first:** Call `vellum_list_screens` and `vellum_get_device_health` to learn the target device's `width`, `height`, and `bit_depth`.
2. **Choose the right rendering mode:**
   - `preset` — Built-in layouts: `homelab-command`, `infra-containers`, `weather`, `alert-pin`.
   - `dsl` — Typed E-Ink JSON layout (`header`, `columns`, `rows`, `grid`, `status_list`, `host_card`, `bar_chart`, `sparkline`, `forecast_strip`, `metric_banner`, `brief_card`, `weather_hero`).
   - `svg` — Custom vector diagrams/art. Vellum strictly sanitizes SVG (strips `<script>`, `<foreignObject>`, `on*`, external URLs, DTDs, CSS `@`-rules/comments, and nested `<use>` inside `<defs>`).
   - `image` — Base64 PNG/JPEG/WebP (max `2 MiB`) resized with Lanczos3 and dithered (`atkinson`, `floyd_steinberg`, `ordered`, or `threshold`).
3. **Dry-run preview:** Call `vellum_preview_screen` with the device's `width`/`height`/`bit_depth` and inspect the returned PNG for readability, contrast, and zero clipped text.
4. **Commit:** Call `vellum_upsert_screen` with a concise `note` (e.g. `"add daily agenda brief"`).
5. **Undo if needed:** Call `vellum_rollback_screen` with the previous revision number.

## 4. Scoped Webhooks (`POST /api/webhooks/:slug`)

Use webhooks to push live telemetry (Uptime Kuma, Home Assistant, cron scripts, CI) directly into a screen without giving Vellum inbound access to your infrastructure.

1. In `/ui/tokens`, create a **`webhook`** token scoped to one exact screen slug (e.g. `homelab-command`).
2. Push JSON (`<= 128 KiB`):

```sh
curl -fsS -X POST https://vellum.example.com/api/webhooks/homelab-command \
  -H "Authorization: Bearer vlm_wh_<token>" \
  -H "Content-Type: application/json" \
  -d '{
    "cluster": "HOMELAB",
    "down_count": 0,
    "services": [
      {"name": "Gateway", "status": "up", "detail": "12ms"},
      {"name": "Auth", "status": "up", "detail": "8ms"}
    ]
  }'
```

### Webhook Guarantees

- **In-place updates:** Webhook pushes update `data_json` and re-render immediately **without** growing `screen_revisions`.
- **Automatic outage alert (`auto_alert: true`):** If the screen has `auto_alert` enabled and the JSON includes numeric `"down_count"`:
  - `down_count > 0` upserts critical alert `webhook:<slug>` (preempting devices with `<= 300` s refresh).
  - `down_count == 0` clears **only** `webhook:<slug>` — manual and battery alerts are never touched.
