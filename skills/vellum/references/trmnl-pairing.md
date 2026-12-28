# Pairing TRMNL Devices & Configuring Playlists

Vellum implements the TRMNL OG BYOS protocol (`GET /api/setup`, `GET /api/display`, `POST /api/log`, `GET /screens/:hash.png`) with **zero firmware modifications** required.

## Firmware Safety Guarantee

Vellum **never** pushes firmware updates or firmware resets to your display:
- Every `/api/display` response hardcodes `"update_firmware": false` and `"reset_firmware": false`.
- `"firmware_url"` is always `null` by construction.

## 1. Choose the Right Pairing Method FIRST

Check how your TRMNL firmware obtains its API key **before** creating a device in Vellum:

- **Stock TRMNL firmware** (only asks for a Custom Server URL and fetches its key from `GET /api/setup`) → Use **Method A** below. **Do NOT pre-register the MAC in `/ui/devices` first**, because `/api/setup` returns `409 Conflict` for an already-registered MAC and `/ui/devices` has no delete or key-rotation button.
- **Custom / DIY firmware with manual API key entry** (accepts both Custom Server URL and API key directly) → Use **Method B** below so `VELLUM_ALLOW_DEVICE_SETUP` stays `false` permanently.

### Method A: Stock TRMNL Auto-Provisioning (`GET /api/setup`)

1. Set `VELLUM_ALLOW_DEVICE_SETUP=true` and apply the change (`docker compose up -d` for Docker Compose — note `docker compose restart` does **not** reload updated env vars — or `systemctl restart vellum` on Proxmox LXC).
2. Put your TRMNL device into Wi-Fi setup portal mode, set **Custom Server** to `VELLUM_DEVICE_BASE_URL` (e.g. `http://192.0.2.10:2300`), and save.
3. On first boot, the device calls `GET /api/setup` with header `ID: <MAC>`, receives its `api_key`, `friendly_id`, and welcome PNG, and starts polling `/api/display`.
4. Confirm the device appears in `/ui/devices`, then optionally update its name, dimensions, bit depth (`1-bit` B&W vs. `2-bit` 4-level grayscale), and IANA timezone under **Device Settings**.
5. **Immediately set `VELLUM_ALLOW_DEVICE_SETUP=false` and apply the change (`docker compose up -d` or `systemctl restart vellum`)** so unauthenticated clients cannot register rogue devices.

### Method B: Pre-Register in Admin UI (Manual API Key Entry Only)

1. Open `/ui/devices` in Vellum.
2. Enter a device name (e.g. `Desk TRMNL`), MAC address (`AA:BB:CC:DD:EE:FF`), dimensions (default `800×480`; higher-res panels like `1872×1404` are supported automatically), bit depth (`1` for B&W OG panels, `2` for 4-level grayscale), and IANA timezone.
3. Click **Register Device** and **save the one-time API key immediately** — Vellum stores only its SHA-256 hash and cannot display it again.
4. Configure your firmware with `VELLUM_DEVICE_BASE_URL` and that API key.

> **Initial empty playlist:** Newly registered devices start with an **empty playlist** and display Vellum's built-in fallback screen until you enable at least one screen in `/ui/devices` (or via `vellum_set_playlist`).

## 2. Testing `/api/display` Manually

```sh
curl -fsS http://<vellum-lan-ip>:2300/api/display \
  -H "Access-Token: <device-api-key>" \
  -H "ID: AA:BB:CC:DD:EE:FF" \
  -H "Battery-Voltage: 3.92" \
  -H "RSSI: -58" \
  -H "FW-Version: 1.8.22" \
  -H "Width: 800" \
  -H "Height: 480"
```

Expected response shape:

```json
{
  "status": 0,
  "image_url": "http://192.0.2.10:2300/screens/<sha256>.png",
  "filename": "<sha256>.png",
  "refresh_rate": 900,
  "reset_firmware": false,
  "update_firmware": false,
  "firmware_url": null,
  "special_function": "none"
}
```

> **Multi-resolution support:** If the device sends `Width` and `Height` headers (`64..=4096` per axis and `<= 4,194,304` total pixels), Vellum renders and caches a PNG tailored to those exact dimensions.

## 3. Smart Scheduler: Playlists, Time Windows & Quiet Hours

Configure per-device schedules in `/ui/devices` or via MCP (`vellum_set_playlist`):

- **Time windows (`start_hour`, `end_hour`):** Both must be `null` (always eligible) or both `0..=23`. Midnight wrap works automatically (e.g. `22` to `6` means `22:00..05:59` local time). An equal start and end hour (`start_hour == end_hour`) is never active.
- **Soft window fallback:** If at least one playlist item is enabled, but **none** match the current hour/day window, Vellum falls back to rotating across all enabled items rather than showing a blank screen.
- **Day-of-week bitmask (`days_mask`):** 7-bit mask `Mon=1`, `Tue=2`, `Wed=4`, `Thu=8`, `Fri=16`, `Sat=32`, `Sun=64` (`127` = every day, `31` = weekdays, `96` = weekends). Configured via MCP (`vellum_set_playlist`); saving quiet hours or screen order in `/ui/devices` preserves existing `days_mask` values.
- **Quiet hours:** When device local time is inside `[quiet_start_hour, quiet_end_hour)`, Vellum returns `quiet_refresh_secs` (default `3600` = 1 hour, minimum `60`) instead of `default_refresh_secs` (default `900` = 15 min, minimum `60`) to stretch battery life.
- **Alert overrides:** Active alerts (`critical` > `warn`, device-specific > global) temporarily preempt the playlist and cap `refresh_rate <= 300` s while pausing the playlist cursor so rotation resumes cleanly when cleared.
- **Critical battery hysteresis:** If reported `Battery-Voltage < VELLUM_CRITICAL_BATTERY_VOLTS` (default `3.30` V), Vellum automatically pins a low-battery alert for that device until voltage recovers to `>= critical + 0.15` V (`3.45` V).

## Next Steps

- Connect AI agents via `/mcp` and push live webhook dashboards: [mcp-and-webhooks.md](mcp-and-webhooks.md)
