#!/usr/bin/env bash
# Proxmox VE unprivileged LXC installer for Vellum.
#
# Run this script on a Proxmox VE host (as root) to create a minimal Debian 12
# unprivileged LXC container (~10-20 MiB RSS, 256 MiB container RAM limit),
# install `vellum-server`, configure a hardened systemd unit, and verify `/up`.
#
# Usage:
#   CTID=210 BRIDGE=vmbr0 STORAGE=local-lvm ./proxmox-lxc.sh
#
# Optional environment overrides:
#   CTID                    Container ID (default: next free ID from `pvesh get /cluster/nextid`)
#   CT_HOSTNAME             Container hostname (default: vellum)
#   BRIDGE                  Proxmox network bridge (default: vmbr0)
#   VLAN_TAG                Optional 802.1Q VLAN tag (default: empty / untagged)
#   IP_CONFIG               Proxmox net0 ip= value (default: dhcp; e.g. 192.0.2.10/24,gw=192.0.2.1)
#   STORAGE                 Rootfs storage pool (default: local-lvm)
#   TEMPLATE_STORAGE        Template storage pool (default: local)
#   CORES                   vCPU count (default: 1)
#   MEMORY_MB               Container RAM limit in MiB (default: 256)
#   DISK_GB                 Rootfs size in GiB (default: 2)
#   VELLUM_VERSION          Release tag to download from GitHub Releases (default: latest)
#   VELLUM_REPO             GitHub repo slug (default: jusleg/vellum)
#   VELLUM_BINARY_PATH      Optional local prebuilt Linux `vellum-server` binary on the PVE host
#                           (skips GitHub Releases download — ideal for local/private builds)
#   GITHUB_TOKEN            Optional GitHub token used when downloading from a private release
#   VELLUM_PUBLIC_BASE_URL  Initial VELLUM_PUBLIC_BASE_URL written to /etc/vellum/vellum.env
#   VELLUM_TIMEZONE         Initial IANA timezone (default: UTC)
#   DRY_RUN                 Set to 1 to print commands without creating the container

set -euo pipefail

DRY_RUN="${DRY_RUN:-0}"
CT_HOSTNAME="${CT_HOSTNAME:-vellum}"
BRIDGE="${BRIDGE:-vmbr0}"
VLAN_TAG="${VLAN_TAG:-}"
IP_CONFIG="${IP_CONFIG:-dhcp}"
STORAGE="${STORAGE:-local-lvm}"
TEMPLATE_STORAGE="${TEMPLATE_STORAGE:-local}"
CORES="${CORES:-1}"
MEMORY_MB="${MEMORY_MB:-256}"
DISK_GB="${DISK_GB:-2}"
VELLUM_VERSION="${VELLUM_VERSION:-latest}"
VELLUM_REPO="${VELLUM_REPO:-jusleg/vellum}"
VELLUM_BINARY_PATH="${VELLUM_BINARY_PATH:-}"
GITHUB_TOKEN="${GITHUB_TOKEN:-}"
VELLUM_PUBLIC_BASE_URL="${VELLUM_PUBLIC_BASE_URL:-https://vellum.example.com}"
VELLUM_TIMEZONE="${VELLUM_TIMEZONE:-UTC}"

log() { printf '[vellum-lxc] %s\n' "$*"; }
die() { printf '[vellum-lxc] ERROR: %s\n' "$*" >&2; exit 1; }

run() {
  if [[ "$DRY_RUN" == "1" ]]; then
    printf '+ %q' "$1"; shift
    for arg in "$@"; do printf ' %q' "$arg"; done
    printf '\n'
  else
    "$@"
  fi
}

# Resolve target architecture matching the Proxmox VE host.
HOST_UNAME_M="$(uname -m)"
case "$HOST_UNAME_M" in
  x86_64|amd64)
    LXC_ARCH="amd64"
    RUST_TARGET="x86_64-unknown-linux-gnu"
    EXPECTED_ELF_MACHINE="3e00"
    ;;
  aarch64|arm64)
    LXC_ARCH="arm64"
    RUST_TARGET="aarch64-unknown-linux-gnu"
    EXPECTED_ELF_MACHINE="b700"
    ;;
  *)
    die "Unsupported host architecture: ${HOST_UNAME_M} (expected x86_64/amd64 or aarch64/arm64)"
    ;;
esac

ASSET_NAME="vellum-server-${RUST_TARGET}"
if [[ "$VELLUM_VERSION" == "latest" ]]; then
  RELEASE_URL="https://github.com/${VELLUM_REPO}/releases/latest/download/${ASSET_NAME}"
  RELEASE_API_URL="https://api.github.com/repos/${VELLUM_REPO}/releases/latest"
else
  RELEASE_URL="https://github.com/${VELLUM_REPO}/releases/download/${VELLUM_VERSION}/${ASSET_NAME}"
  RELEASE_API_URL="https://api.github.com/repos/${VELLUM_REPO}/releases/tags/${VELLUM_VERSION}"
fi
PRIVATE_ASSET_URL=""

# Preflight binary source BEFORE creating any Proxmox container so a missing binary
# or unreleased GitHub tag never leaves a half-configured LXC behind.
if [[ -n "$VELLUM_BINARY_PATH" ]]; then
  [[ -f "$VELLUM_BINARY_PATH" ]] || die "VELLUM_BINARY_PATH='${VELLUM_BINARY_PATH}' does not exist."
  if [[ "$DRY_RUN" != "1" ]]; then
    # Verify ELF magic (`7f 45 4c 46`) AND little-endian e_machine matching target arch.
    MAGIC="$(od -An -tx1 -N4 "$VELLUM_BINARY_PATH" | tr -d ' \n')"
    [[ "$MAGIC" == "7f454c46" ]] \
      || die "VELLUM_BINARY_PATH='${VELLUM_BINARY_PATH}' is not a Linux ELF binary (build on Linux ${LXC_ARCH})."
    ELF_MACHINE="$(od -An -tx1 -j18 -N2 "$VELLUM_BINARY_PATH" | tr -d ' \n')"
    [[ "$ELF_MACHINE" == "$EXPECTED_ELF_MACHINE" ]] \
      || die "VELLUM_BINARY_PATH='${VELLUM_BINARY_PATH}' ELF architecture (${ELF_MACHINE}) does not match host ${LXC_ARCH} (expected ${EXPECTED_ELF_MACHINE})."
  fi
else
  if [[ "$DRY_RUN" != "1" ]]; then
    if [[ -n "$GITHUB_TOKEN" ]]; then
      log "Preflight-checking private GitHub Release asset '${ASSET_NAME}' via API..."
      PRIVATE_ASSET_URL="$(curl -fsSL \
        -H "Authorization: Bearer ${GITHUB_TOKEN}" \
        -H "Accept: application/vnd.github+json" \
        "$RELEASE_API_URL" \
        | awk -v name="\"${ASSET_NAME}\"" '
            /"url":.*"releases\/assets\// { url=$2; gsub(/[",]/, "", url) }
            $0 ~ ("\"name\": *" name) { print url; exit }
          ')"
      [[ -n "$PRIVATE_ASSET_URL" ]] \
        || die "Asset '${ASSET_NAME}' not found via ${RELEASE_API_URL}. Publish a tagged release first, or pass VELLUM_BINARY_PATH."
    else
      log "Preflight-checking release binary URL: ${RELEASE_URL}"
      curl -fsIL -o /dev/null "$RELEASE_URL" \
        || die "Release binary not reachable at ${RELEASE_URL}. Publish a tagged release first, set GITHUB_TOKEN for private releases, or build on Linux ${LXC_ARCH} and pass VELLUM_BINARY_PATH."
    fi
  fi
fi

if [[ "$DRY_RUN" != "1" ]]; then
  [[ "$(id -u)" -eq 0 ]] || die "Run this script as root on a Proxmox VE host."
  command -v pct >/dev/null 2>&1 || die "Proxmox 'pct' CLI not found."
  command -v pveam >/dev/null 2>&1 || die "Proxmox 'pveam' CLI not found."
fi

if [[ -z "${CTID:-}" ]]; then
  if [[ "$DRY_RUN" == "1" ]]; then
    CTID=210
  else
    CTID="$(pvesh get /cluster/nextid)"
  fi
fi

if [[ "$DRY_RUN" != "1" ]] && pct status "$CTID" >/dev/null 2>&1; then
  die "Container CTID=${CTID} already exists. Choose another CTID."
fi

# Resolve latest Debian 12 standard LXC template for this host architecture.
if [[ "$DRY_RUN" == "1" ]]; then
  TEMPLATE_NAME="debian-12-standard_12.7-1_${LXC_ARCH}.tar.zst"
else
  log "Refreshing Proxmox LXC template index..."
  pveam update >/dev/null
  TEMPLATE_NAME="$(pveam available -section system | awk -v arch="$LXC_ARCH" '$2 ~ ("^debian-12-standard_.*_" arch "\\.tar\\.") {print $2}' | sort -V | tail -n1)"
  [[ -n "$TEMPLATE_NAME" ]] || die "Could not find a debian-12-standard (${LXC_ARCH}) template via pveam."
  if ! pveam list "$TEMPLATE_STORAGE" | grep -Fq "$TEMPLATE_NAME"; then
    log "Downloading ${TEMPLATE_NAME} to ${TEMPLATE_STORAGE}..."
    pveam download "$TEMPLATE_STORAGE" "$TEMPLATE_NAME"
  fi
fi

NET0="name=eth0,bridge=${BRIDGE},ip=${IP_CONFIG}"
if [[ -n "$VLAN_TAG" ]]; then
  NET0="${NET0},tag=${VLAN_TAG}"
fi

log "Creating unprivileged LXC CTID=${CTID} (${CT_HOSTNAME}, ${LXC_ARCH}, ${CORES} vCPU, ${MEMORY_MB} MiB RAM, ${DISK_GB} GiB disk)..."
run pct create "$CTID" "${TEMPLATE_STORAGE}:vztmpl/${TEMPLATE_NAME}" \
  --hostname "$CT_HOSTNAME" \
  --cores "$CORES" \
  --memory "$MEMORY_MB" \
  --swap 0 \
  --rootfs "${STORAGE}:${DISK_GB}" \
  --net0 "$NET0" \
  --unprivileged 1 \
  --features nesting=1 \
  --onboot 1 \
  --start 0

run pct start "$CTID"

# Wait briefly for networking inside the new container.
if [[ "$DRY_RUN" != "1" ]]; then
  for _ in $(seq 1 15); do
    if pct exec "$CTID" -- ip -4 -o addr show dev eth0 | grep -q 'inet '; then
      break
    fi
    sleep 1
  done
fi

log "Installing runtime packages and creating vellum system user..."
run pct exec "$CTID" -- bash -euo pipefail -c '
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends ca-certificates curl
  apt-get clean
  rm -rf /var/lib/apt/lists/*
  id -u vellum >/dev/null 2>&1 || useradd --system --home /var/lib/vellum --shell /usr/sbin/nologin vellum
  install -d -o vellum -g vellum -m 0750 /var/lib/vellum
  install -d -o root -g vellum -m 0750 /etc/vellum
'

if [[ -n "$VELLUM_BINARY_PATH" ]]; then
  log "Pushing local binary ${VELLUM_BINARY_PATH} into CTID=${CTID}..."
  run pct push "$CTID" "$VELLUM_BINARY_PATH" /usr/local/bin/vellum-server --perms 0755
else
  log "Downloading vellum-server (${RUST_TARGET}) from ${RELEASE_URL}..."
  if [[ "$DRY_RUN" == "1" ]]; then
    log "[dry-run] Would download ${RELEASE_URL} and push to /usr/local/bin/vellum-server in CTID=${CTID}"
  else
    TMP_BIN="$(mktemp)"
    trap 'rm -f "$TMP_BIN"' EXIT
    if [[ -n "$PRIVATE_ASSET_URL" ]]; then
      curl -fsSL \
        -H "Authorization: Bearer ${GITHUB_TOKEN}" \
        -H "Accept: application/octet-stream" \
        "$PRIVATE_ASSET_URL" -o "$TMP_BIN"
    else
      curl -fsSL "$RELEASE_URL" -o "$TMP_BIN"
    fi
    pct push "$CTID" "$TMP_BIN" /usr/local/bin/vellum-server --perms 0755
    rm -f "$TMP_BIN"
    trap - EXIT
  fi
fi

if [[ "$DRY_RUN" == "1" ]]; then
  log "[dry-run] Would write /etc/vellum/vellum.env (mode 0640) and /etc/systemd/system/vellum.service"
  log "[dry-run] Would enable & start vellum.service and verify --healthcheck"
  log "[dry-run] Complete — no Proxmox container was created."
  exit 0
fi

LXC_IP="$(pct exec "$CTID" -- ip -4 -o addr show dev eth0 | awk '{print $4}' | cut -d/ -f1 | head -n1)"
LXC_IP="${LXC_IP:-127.0.0.1}"

log "Writing /etc/vellum/vellum.env (mode 0640, root:vellum) and hardened systemd service..."
pct exec "$CTID" -- bash -euo pipefail -c "cat > /etc/vellum/vellum.env <<'ENVEOF'
# Vellum runtime configuration.
# IMPORTANT: Replace the placeholder OIDC_* values below before opening the Admin UI
# (otherwise /up passes while /auth/login returns 503).
VELLUM_BIND_ADDR=0.0.0.0:2300
VELLUM_METRICS_BIND_ADDR=127.0.0.1:9102
VELLUM_PUBLIC_BASE_URL=${VELLUM_PUBLIC_BASE_URL}
VELLUM_DEVICE_BASE_URL=http://${LXC_IP}:2300
VELLUM_DATA_DIR=/var/lib/vellum
VELLUM_TIMEZONE=${VELLUM_TIMEZONE}
RUST_LOG=info,vellum_server=info

VELLUM_ALLOW_DEVICE_SETUP=false
VELLUM_CRITICAL_BATTERY_VOLTS=3.30

# Configure generic OIDC (PKCE S256), then run: systemctl restart vellum
# Left blank initially so /auth/login cleanly returns 503 until configured.
VELLUM_AUTH_MODE=oidc
OIDC_ISSUER_URL=
OIDC_CLIENT_ID=
OIDC_CLIENT_SECRET=
OIDC_ALLOWED_GROUPS=admins
ENVEOF
chown root:vellum /etc/vellum/vellum.env
chmod 0640 /etc/vellum/vellum.env

cat > /etc/systemd/system/vellum.service <<'UNITEOF'
[Unit]
Description=Vellum TRMNL BYOS E-Ink Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=vellum
Group=vellum
EnvironmentFile=/etc/vellum/vellum.env
ExecStart=/usr/local/bin/vellum-server
Restart=on-failure
RestartSec=3s
MemoryMax=64M
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/vellum
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
CapabilityBoundingSet=

[Install]
WantedBy=multi-user.target
UNITEOF

systemctl daemon-reload
systemctl enable --now vellum.service
"

log "Verifying /up healthcheck inside CTID=${CTID}..."
for _ in $(seq 1 10); do
  if pct exec "$CTID" -- /usr/local/bin/vellum-server --healthcheck; then
    break
  fi
  sleep 1
done
pct exec "$CTID" -- /usr/local/bin/vellum-server --healthcheck \
  || die "vellum-server did not pass /up healthcheck; inspect: pct exec ${CTID} -- journalctl -u vellum -n 50"

log "Vellum LXC ready!"
log "  CTID:      ${CTID}"
log "  LAN IP:    ${LXC_IP}"
log "  Health:    http://${LXC_IP}:2300/up"
log "  Next step: fill in OIDC_* values in /etc/vellum/vellum.env, then restart:"
log "    TMP_ENV=\"\$(mktemp)\" && chmod 600 \"\$TMP_ENV\""
log "    pct pull ${CTID} /etc/vellum/vellum.env \"\$TMP_ENV\" && nano \"\$TMP_ENV\""
log "    pct push ${CTID} \"\$TMP_ENV\" /etc/vellum/vellum.env --perms 0640 --group vellum && rm -f \"\$TMP_ENV\""
log "    pct exec ${CTID} -- systemctl restart vellum"
log "  Metrics:   127.0.0.1:9102/metrics (change VELLUM_METRICS_BIND_ADDR only on a trusted LAN/VLAN)"
