# Deploying Vellum with Docker & Docker Compose

Vellum's container image (`gcr.io/distroless/cc-debian12:nonroot`, `linux/amd64` and `linux/arm64`) contains only the stripped static Rust binary, bundled fonts, and embedded web UI assets. It uses **~10–15 MiB RAM** at steady state (set `mem_limit: 64m` as a safe ceiling).

## 1. Docker Compose Quickstart

Start from `deploy/compose.example.yaml` (or paste below into `compose.yaml`):

```yaml
services:
  vellum:
    image: ghcr.io/jusleg/vellum:latest
    container_name: vellum
    restart: unless-stopped
    mem_limit: 64m
    cpus: 1.0
    ports:
      - "2300:2300"
      - "127.0.0.1:9102:9102"
    environment:
      VELLUM_BIND_ADDR: "0.0.0.0:2300"
      VELLUM_METRICS_BIND_ADDR: "0.0.0.0:9102"
      VELLUM_DATA_DIR: "/data"
      VELLUM_TIMEZONE: "America/Toronto"
      VELLUM_PUBLIC_BASE_URL: "https://vellum.example.com"
      VELLUM_DEVICE_BASE_URL: "http://192.0.2.10:2300"
      VELLUM_ALLOW_DEVICE_SETUP: "false"
      VELLUM_AUTH_MODE: "oidc"
      OIDC_ISSUER_URL: "https://auth.example.com"
      OIDC_CLIENT_ID: "${OIDC_CLIENT_ID}"
      OIDC_CLIENT_SECRET: "${OIDC_CLIENT_SECRET}"
      OIDC_ALLOWED_GROUPS: "admins"
    volumes:
      - vellum_data:/data
    healthcheck:
      test: ["CMD", "/usr/local/bin/vellum-server", "--healthcheck"]
      interval: 30s
      timeout: 5s
      retries: 3
      start_period: 5s

volumes:
  vellum_data:
```

Launch and verify:

```sh
docker compose up -d
docker compose ps
curl -fsS http://127.0.0.1:2300/up
```

### Building from Source Locally

If you want to build the image from a local checkout instead of pulling from GHCR:

```sh
docker build -f deploy/Dockerfile -t vellum:local .
```

## 2. Reverse Proxy & Coolify Notes

- Route your HTTPS domain (e.g. `https://vellum.example.com`) to container port **`2300`**.
- **Never** route port `9102` through your public reverse proxy.
- Because the distroless image has no `curl` or `/bin/sh`, keep healthchecks using either:
  - Native binary check: `["CMD", "/usr/local/bin/vellum-server", "--healthcheck"]`, or
  - Platform HTTP check against `GET /up` on port `2300`.
- If running behind a reverse proxy with HTTPS, make sure `VELLUM_PUBLIC_BASE_URL` starts with `https://` so Vellum sets `Secure` session cookies and advertises HTTPS URLs in OIDC and MCP OAuth 2.1 metadata.

## 3. Optional Built-in Weather Poller

Set `WEATHER_LATITUDE` and `WEATHER_LONGITUDE` to enable background Open-Meteo polling for the built-in `weather` preset screen (no API key required):

```env
WEATHER_LATITUDE=45.50
WEATHER_LONGITUDE=-73.57
WEATHER_LOCATION_NAME=Montreal, QC
WEATHER_POLL_MINUTES=30
```

Minimum `WEATHER_POLL_MINUTES` is `5`. Omit latitude/longitude to disable polling.

## 4. Prometheus & Grafana

Scrape `http://<vellum-host-or-container>:9102/metrics` on your internal monitoring network. Import `deploy/grafana-dashboard.json` into Grafana for a prebuilt dashboard covering all 9 `vellum_*` metrics:

- `vellum_device_battery_volts`, `vellum_device_rssi_dbm`, `vellum_device_last_seen_timestamp_seconds`, `vellum_device_wakes_total`
- `vellum_screen_render_duration_seconds`, `vellum_screen_render_errors_total`
- `vellum_webhook_requests_total`, `vellum_mcp_tool_calls_total`, `vellum_active_alerts`

## 5. Backing Up & Restoring SQLite WAL Data

Vellum stores all state in `/data/vellum.db` (SQLite WAL mode); `/data/screens/` is a regenerable content-addressed PNG cache.

- **Consistent backup:** Either stop the container briefly (`docker compose stop vellum`), copy `/data/vellum.db` (plus `-wal` / `-shm` if present), or run `sqlite3 /path/to/vellum.db ".backup '/backup/vellum.db'"` if `/data` is bind-mounted on the host.
- **Volume permissions:** The container runs as UID/GID `65532:65532` (`nonroot`). If using a host bind mount instead of a named volume, `chown -R 65532:65532 /path/to/vellum-data` before starting.
