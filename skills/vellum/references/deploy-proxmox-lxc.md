# Deploying Vellum in a Proxmox VE LXC Container

Vellum runs natively in a tiny unprivileged Debian 12 LXC container (`1 vCPU`, `256 MiB RAM`, `2 GiB disk`, systemd `MemoryMax=64M`) without needing Docker inside the container.

This skill bundles the installer script at **`scripts/proxmox-lxc.sh`** (relative to the skill directory — no Vellum Git checkout required).

## 1. Transfer & Preview `scripts/proxmox-lxc.sh`

Copy the bundled installer to your Proxmox VE host (`root@<proxmox-host>`), make it executable, and preview commands with `DRY_RUN=1`:

```sh
# From your workstation (replace <skill-dir> with e.g. ~/.agents/skills/vellum)
scp <skill-dir>/scripts/proxmox-lxc.sh root@<proxmox-host>:/root/proxmox-lxc.sh
ssh root@<proxmox-host> 'chmod +x /root/proxmox-lxc.sh && DRY_RUN=1 CTID=210 BRIDGE=vmbr0 STORAGE=local-lvm /root/proxmox-lxc.sh'
```

The script automatically matches your Proxmox host architecture (`amd64` or `arm64`) and **preflight-checks** binary availability before creating the container so a missing binary never leaves a half-configured LXC behind.

## 2. Create the Container

### Option A: From a Tagged GitHub Release (Public or Private)

Run on your **Proxmox VE host** as `root`:

```sh
CTID=210 \
CT_HOSTNAME=vellum \
BRIDGE=vmbr0 \
STORAGE=local-lvm \
IP_CONFIG=192.0.2.10/24,gw=192.0.2.1 \
VELLUM_PUBLIC_BASE_URL=https://vellum.example.com \
VELLUM_TIMEZONE=UTC \
/root/proxmox-lxc.sh
```

*(If pulling from a private GitHub Release, export `GITHUB_TOKEN=<token>` before running.)*

### Option B: From a Local Prebuilt Linux Binary (Before Public Release)

Build `vellum-server` on a **Linux machine matching your Proxmox host architecture** (e.g. Debian 12 `amd64` — do not pass a macOS binary; the script checks the ELF header):

```sh
# On a Linux amd64/arm64 build host with Rust installed:
git clone https://github.com/jusleg/vellum.git
cd vellum && cargo build --release --locked -p vellum-server
scp target/release/vellum-server root@<proxmox-host>:/root/vellum-server
```

Then run on the Proxmox VE host:

```sh
CTID=210 \
VELLUM_BINARY_PATH=/root/vellum-server \
VELLUM_PUBLIC_BASE_URL=https://vellum.example.com \
VELLUM_TIMEZONE=UTC \
/root/proxmox-lxc.sh
```

### Optional Network & Resource Overrides

| Variable | Default | Example |
|---|---|---|
| `CTID` | next free ID | `210` |
| `CT_HOSTNAME` | `vellum` | `vellum-01` |
| `BRIDGE` | `vmbr0` | `vmbr0` |
| `VLAN_TAG` | *(untagged)* | `20` |
| `IP_CONFIG` | `dhcp` | `192.0.2.10/24,gw=192.0.2.1` |
| `STORAGE` | `local-lvm` | `nvme-pool` |
| `CORES` / `MEMORY_MB` / `DISK_GB` | `1` / `256` / `2` | `1` / `256` / `4` |

## 3. Configure OIDC & Restart

`/etc/vellum/vellum.env` is created with `OIDC_ISSUER_URL`, `OIDC_CLIENT_ID`, and `OIDC_CLIENT_SECRET` left blank (so `/up` passes immediately while `/auth/login` cleanly returns `503 Service Unavailable` until real OIDC credentials are configured — see [oidc-tls.md](oidc-tls.md)).

Edit `/etc/vellum/vellum.env` safely using a private `0600` temp file (avoids world-readable temp files and needs no TTY inside `pct exec`):

```sh
TMP_ENV="$(mktemp)" && chmod 600 "$TMP_ENV"
pct pull 210 /etc/vellum/vellum.env "$TMP_ENV"
nano "$TMP_ENV"
pct push 210 "$TMP_ENV" /etc/vellum/vellum.env --perms 0640 --group vellum
rm -f "$TMP_ENV"
pct exec 210 -- systemctl restart vellum
pct exec 210 -- systemctl status vellum --no-pager
```

*(Alternatively, run `pct enter 210` to open an interactive shell inside the container.)*

Verify health:

```sh
pct exec 210 -- /usr/local/bin/vellum-server --healthcheck
curl -fsS http://<lxc-ip>:2300/up
```

## 4. Upgrading the Binary (with Backup & Rollback)

Back up the SQLite database, keep the previous binary as `.bak`, install the new binary, and verify with a retry loop:

```sh
pct exec 210 -- systemctl stop vellum
pct exec 210 -- cp -a /var/lib/vellum/vellum.db "/var/lib/vellum/vellum.db.bak-$(date -u +%Y%m%dT%H%M%SZ)"
pct push 210 /path/to/new/vellum-server /usr/local/bin/vellum-server.new --perms 0755
pct exec 210 -- bash -euo pipefail -c '
  cp -a /usr/local/bin/vellum-server /usr/local/bin/vellum-server.bak
  mv /usr/local/bin/vellum-server.new /usr/local/bin/vellum-server
  systemctl start vellum
  for _ in $(seq 1 10); do
    if /usr/local/bin/vellum-server --healthcheck; then exit 0; fi
    sleep 1
  done
  echo "Healthcheck failed — rolling back to previous binary" >&2
  mv /usr/local/bin/vellum-server.bak /usr/local/bin/vellum-server
  systemctl restart vellum
  exit 1
'
```

SQLite schema migrations run automatically and idempotently on startup.

## 5. Monitoring & Logs

- **Logs:** `pct exec 210 -- journalctl -u vellum -f`
- **Memory usage:** `pct exec 210 -- systemctl show vellum -p MemoryCurrent`
- **Prometheus:** By default `VELLUM_METRICS_BIND_ADDR=127.0.0.1:9102`. To scrape from a Prometheus host on a trusted LAN/VLAN, set `VELLUM_METRICS_BIND_ADDR=<lxc-ip>:9102`, restrict port `9102` to your Prometheus IP in Proxmox Firewall, and import this skill's bundled `assets/grafana-dashboard.json`.

## Next Steps

- Configure OIDC login and HTTPS/LAN URLs: [oidc-tls.md](oidc-tls.md)
- Pair your TRMNL display and set up playlists: [trmnl-pairing.md](trmnl-pairing.md)
