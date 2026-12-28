# Deploying Vellum in a Proxmox VE LXC Container

Vellum runs natively in a tiny unprivileged Debian 12 LXC container (`1 vCPU`, `256 MiB RAM`, `2 GiB disk`, systemd `MemoryMax=64M`) without needing Docker inside the container.

## 1. Create the Container with `deploy/proxmox-lxc.sh`

Run on your **Proxmox VE host** as `root`. Preview commands first with `DRY_RUN=1` if desired:

```sh
# Preview without modifying Proxmox
DRY_RUN=1 CTID=210 BRIDGE=vmbr0 STORAGE=local-lvm ./deploy/proxmox-lxc.sh

# Create container using a GitHub Release binary
CTID=210 \
CT_HOSTNAME=vellum \
BRIDGE=vmbr0 \
STORAGE=local-lvm \
IP_CONFIG=192.0.2.10/24,gw=192.0.2.1 \
VELLUM_PUBLIC_BASE_URL=https://vellum.example.com \
VELLUM_TIMEZONE=America/Toronto \
./deploy/proxmox-lxc.sh
```

### Installing from a Local Prebuilt Binary

If you built `vellum-server` yourself (e.g. `cargo build --release -p vellum-server`), pass `VELLUM_BINARY_PATH` to skip downloading from GitHub Releases:

```sh
CTID=210 \
VELLUM_BINARY_PATH=/root/vellum-server \
./deploy/proxmox-lxc.sh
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

## 2. Configure OIDC & Restart

Edit `/etc/vellum/vellum.env` inside the container (mode `0640`, `root:vellum`):

```sh
pct exec 210 -- editor /etc/vellum/vellum.env
pct exec 210 -- systemctl restart vellum
pct exec 210 -- systemctl status vellum --no-pager
```

Verify health:

```sh
pct exec 210 -- /usr/local/bin/vellum-server --healthcheck
curl -fsS http://<lxc-ip>:2300/up
```

## 3. Upgrading the Binary

```sh
pct push 210 /path/to/new/vellum-server /usr/local/bin/vellum-server.new --perms 0755
pct exec 210 -- bash -euo pipefail -c '
  mv /usr/local/bin/vellum-server.new /usr/local/bin/vellum-server
  systemctl restart vellum
  /usr/local/bin/vellum-server --healthcheck
'
```

SQLite migrations run automatically and idempotently on startup (`BEGIN IMMEDIATE`).

## 4. Monitoring & Logs

- **Logs:** `pct exec 210 -- journalctl -u vellum -f`
- **Memory usage:** `pct exec 210 -- systemctl show vellum -p MemoryCurrent`
- **Prometheus:** By default `VELLUM_METRICS_BIND_ADDR=127.0.0.1:9102`. To scrape from another host on a trusted LAN/VLAN, set `VELLUM_METRICS_BIND_ADDR=<lxc-ip>:9102` and restrict port `9102` to your Prometheus server IP in Proxmox Firewall.
