# Deploying Vellum with Docker & Docker Compose

Vellum's container image (`gcr.io/distroless/cc-debian12:nonroot`, `58.7 MB` on `linux/amd64`) contains only the stripped Rust binary, bundled fonts, and embedded web UI assets — zero headless browser, zero Node.js, and zero shell. Measured post-render memory usage is **`~8.6 MiB`** container memory (`~19.1 MiB` `VmRSS`), so `mem_limit: 64m` provides comfortable headroom.

> **Release availability:** Prebuilt multi-arch images (`ghcr.io/jusleg/vellum:latest`, `linux/amd64` and `linux/arm64`) are published on tagged releases (`v*`). If you are deploying before a public tag is published or from a private checkout, follow [Section 2 (Building Locally from Source)](#2-building-locally-from-source) first and set `image: vellum:local`.

## 1. Docker Compose Quickstart

Create a working directory (e.g. `mkdir -p ~/vellum && cd ~/vellum`), save the file below as `compose.yaml`, and **replace every placeholder** before starting:

```yaml
services:
  vellum:
    # Replace with `vellum:local` if you built locally from source (Section 2).
    image: ghcr.io/jusleg/vellum:latest
    container_name: vellum
    restart: unless-stopped
    mem_limit: 64m
    cpus: 1.0
    ports:
      - "2300:2300"
      # Metrics bound to host loopback only (or omit and scrape via a private Docker network)
      - "127.0.0.1:9102:9102"
    environment:
      VELLUM_BIND_ADDR: "0.0.0.0:2300"
      # Bind 0.0.0.0 inside the container so Docker's host loopback mapping can reach /metrics
      VELLUM_METRICS_BIND_ADDR: "0.0.0.0:9102"
      VELLUM_DATA_DIR: "/data"
      VELLUM_TIMEZONE: "UTC"
      RUST_LOG: "info,vellum_server=info"
      VELLUM_PUBLIC_BASE_URL: "https://vellum.example.com"
      VELLUM_DEVICE_BASE_URL: "http://192.0.2.10:2300"
      VELLUM_ALLOW_DEVICE_SETUP: "false"
      VELLUM_CRITICAL_BATTERY_VOLTS: "3.30"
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

Create an adjacent `.env` file (`chmod 600 .env`, never commit it to Git) with your real OIDC client credentials from [oidc-tls.md](oidc-tls.md):

```env
OIDC_CLIENT_ID=your-real-client-id
OIDC_CLIENT_SECRET=your-real-client-secret
```

### Replace-Before-Starting Checklist

- `VELLUM_PUBLIC_BASE_URL` → your real HTTPS domain (behind your reverse proxy)
- `VELLUM_DEVICE_BASE_URL` → your host's LAN IP (`http://<lan-ip>:2300`) or your HTTPS domain
- `VELLUM_TIMEZONE` → your IANA timezone (e.g. `America/New_York`, `Europe/London`)
- `OIDC_ISSUER_URL`, `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET`, `OIDC_ALLOWED_GROUPS` → your IdP values

Launch and verify both `/up` **and** a real browser login (remember: `/up` returns `200 OK` even if OIDC variables are empty, while `/auth/login` returns `503`):

```sh
docker compose up -d
docker compose ps
curl -fsS http://127.0.0.1:2300/up
docker exec vellum /usr/local/bin/vellum-server --healthcheck
```

## 2. Building Locally from Source

If no GHCR tag is available yet (or you want to build from a private repo):

```sh
git clone https://github.com/jusleg/vellum.git
cd vellum
docker build -f deploy/Dockerfile -t vellum:local .
```

Then set `image: vellum:local` in your `compose.yaml` (or uncomment the `build:` block in `deploy/compose.example.yaml` copied to the repo root as `compose.yaml`).

## 3. Reverse Proxy & Coolify Notes

- Route your HTTPS domain (e.g. `https://vellum.example.com`) to container port **`2300`**.
- **Never** route port `9102` through your public reverse proxy.
- Because the distroless image has no `curl` or `/bin/sh`, use either:
  - Native binary healthcheck: `["CMD", "/usr/local/bin/vellum-server", "--healthcheck"]`, or
  - Platform HTTP check against `GET /up` on port `2300`.
- Ensure `VELLUM_PUBLIC_BASE_URL` starts with `https://` when behind TLS so Vellum sets `Secure` session cookies and advertises HTTPS URLs in OIDC and MCP OAuth 2.1 metadata.

## 4. Polled Data Sources & SSRF Policy

Any named data source can poll an HTTP/HTTPS JSON endpoint automatically (`poll_url` + `poll_interval_secs` via `vellum_upsert_source` — e.g. Open-Meteo for weather, public transit APIs, or JSON status feeds).

- By default, Vellum blocks private RFC1918 / Tailscale CGNAT / IPv6 ULA targets, redirects, loopback (`127.0.0.0/8`, `::1`), and link-local / cloud metadata (`169.254.0.0/16`, `fe80::/10`).
- To let polled sources fetch local homelab endpoints (such as Home Assistant or Prometheus on your LAN), opt in explicitly:

```env
VELLUM_ALLOW_PRIVATE_POLL_URLS=true
```

Loopback and link-local/cloud metadata addresses remain blocked unconditionally. See `references/mcp-and-webhooks.md` for an Open-Meteo polling example.

## 5. Prometheus & Grafana

Scrape `http://<vellum-host-or-container>:9102/metrics` on your internal monitoring network. Import the bundled Grafana dashboard from this skill directory at **`assets/grafana-dashboard.json`** for all 9 `vellum_*` metrics:

- `vellum_device_battery_volts`, `vellum_device_rssi_dbm`, `vellum_device_last_seen_timestamp_seconds`, `vellum_device_wakes_total`
- `vellum_screen_render_duration_seconds`, `vellum_screen_render_errors_total`
- `vellum_webhook_requests_total`, `vellum_mcp_tool_calls_total`, `vellum_active_alerts`

## 6. Backing Up & Restoring SQLite WAL Data

Vellum stores all persistent state in `/data/vellum.db` (SQLite WAL mode); `/data/screens/` is a regenerable PNG cache. The container runs as UID/GID **`65532:65532`** (`nonroot`).

### Backup (Default Named Volume `vellum_data`)

Stop Vellum briefly so SQLite WAL files are consistent, then archive `vellum.db` (plus `-wal` / `-shm` if present) **inside** the helper container:

```sh
BACKUP_FILE="vellum-backup-$(date -u +%Y%m%dT%H%M%SZ).tar.gz"
docker compose stop vellum
VOL="$(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/data"}}{{.Name}}{{end}}{{end}}' vellum)"
docker run --rm -v "${VOL}:/data:ro" -v "$PWD:/backup" alpine:3.21 sh -eu -c '
  cd /data
  files="vellum.db"
  [ -f vellum.db-wal ] && files="$files vellum.db-wal"
  [ -f vellum.db-shm ] && files="$files vellum.db-shm"
  tar -czf "/backup/$1" $files
' -- "$BACKUP_FILE"
docker compose start vellum
echo "Created $BACKUP_FILE"
```

### Restore (Default Named Volume `vellum_data`)

1. Verify the archive contains `vellum.db` **before** touching the live volume, then stop Vellum, clear stale `-wal`/`-shm` files, extract, and restore UID/GID `65532:65532` ownership:

```sh
BACKUP_FILE="vellum-backup-YYYYMMDDTHHMMSSZ.tar.gz"  # set to your backup filename
tar -tzf "$BACKUP_FILE" vellum.db >/dev/null         # fails fast if archive is missing or invalid
docker compose stop vellum
VOL="$(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/data"}}{{.Name}}{{end}}{{end}}' vellum)"
docker run --rm -v "${VOL}:/data" -v "$PWD:/backup:ro" alpine:3.21 sh -eu -c '
  rm -f /data/vellum.db /data/vellum.db-wal /data/vellum.db-shm
  tar -xzf "/backup/$1" -C /data
  chown -R 65532:65532 /data
' -- "$BACKUP_FILE"
docker compose start vellum
docker exec vellum /usr/local/bin/vellum-server --healthcheck
```

2. If using a host bind mount instead of a named volume, always run `chown -R 65532:65532 /path/to/vellum-data` before starting Vellum.

## Next Steps

- Configure OIDC login and HTTPS/LAN URLs: [oidc-tls.md](oidc-tls.md)
- Pair your TRMNL display and set up playlists: [trmnl-pairing.md](trmnl-pairing.md)
