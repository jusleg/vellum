#!/usr/bin/env bash
# End-to-end local Pocket ID + Vellum OIDC PKCE S256 walkthrough & MP4 recorder.
# Runs purely against ephemeral Docker containers + temporary SQLite DB (zero secrets in Git).
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
POCKET_ID_CONTAINER="vellum-pocket-id-e2e"
VELLUM_BIN="${VELLUM_BIN:-$ROOT_DIR/target/debug/vellum-server}"
TEMP_DATA="$(mktemp -d /tmp/vellum-e2e-data.XXXXXX)"
TMP_HEADERS="$(mktemp /tmp/vellum-pid-headers.XXXXXX)"
VELLUM_PID=""

cleanup() {
  if [[ -n "$VELLUM_PID" ]]; then
    kill "$VELLUM_PID" 2>/dev/null || true
  fi
  docker rm -f "$POCKET_ID_CONTAINER" >/dev/null 2>&1 || true
  rm -rf "$TEMP_DATA" "$TMP_HEADERS"
}
trap cleanup EXIT

if [[ ! -x "$VELLUM_BIN" ]]; then
  echo "Building vellum-server..."
  (cd "$ROOT_DIR" && cargo build -p vellum-server)
fi

echo "1/4 Starting fresh local Pocket ID container on http://localhost:1411 ..."
docker rm -f "$POCKET_ID_CONTAINER" >/dev/null 2>&1 || true
ENC_KEY="$(openssl rand -base64 32)"
docker run -d --name "$POCKET_ID_CONTAINER" --network host \
  -e APP_URL=http://localhost:1411 \
  -e PORT=1411 \
  -e ENCRYPTION_KEY="$ENC_KEY" \
  -e TRUST_PROXY=false \
  -e ANALYTICS_DISABLED=true \
  ghcr.io/pocket-id/pocket-id:latest >/dev/null

for _ in $(seq 1 30); do
  curl -sf http://localhost:1411/.well-known/openid-configuration >/dev/null 2>&1 && break
  sleep 1
done

echo "2/4 Bootstrapping Pocket ID admin, 'admins' group, and Vellum OIDC PKCE client ..."
SETUP_JSON=$(curl -sS -D "$TMP_HEADERS" -X POST http://localhost:1411/api/signup/setup \
  -H "Content-Type: application/json" \
  -d '{"username":"vellum-admin","email":"admin@example.com","firstName":"Alex","lastName":"Admin"}')
COOKIE=$(grep -i "^Set-Cookie:" "$TMP_HEADERS" | sed -n 's/^[Ss]et-[Cc]ookie: *\([^;]*\).*/\1/p' | head -n1)
USER_ID=$(echo "$SETUP_JSON" | python3 -c 'import sys,json; print(json.load(sys.stdin)["id"])')

GROUP_ID=$(curl -sS -H "Cookie: ${COOKIE}" -X POST http://localhost:1411/api/admin/user-groups \
  -H "Content-Type: application/json" \
  -d '{"friendlyName":"Admins","name":"admins"}' \
  | python3 -c 'import sys,json; print(json.load(sys.stdin)["id"])')

curl -sS -H "Cookie: ${COOKIE}" -X PUT "http://localhost:1411/api/admin/user-groups/${GROUP_ID}/users" \
  -H "Content-Type: application/json" \
  -d "{\"userIds\":[\"${USER_ID}\"]}" >/dev/null

CLIENT_RESP=$(curl -sS -H "Cookie: ${COOKIE}" -X POST http://localhost:1411/api/admin/clients \
  -H "Content-Type: application/json" \
  -d '{"name":"Vellum","callbackURLs":["http://localhost:2300/auth/callback"],"isPublic":false,"pkceEnabled":true}')
CLIENT_ID=$(echo "$CLIENT_RESP" | python3 -c 'import sys,json; print(json.load(sys.stdin)["id"])')
CLIENT_SECRET=$(echo "$CLIENT_RESP" | python3 -c 'import sys,json; print(json.load(sys.stdin)["createdSecret"]["secret"])')

ENROLL_URL=$(docker exec "$POCKET_ID_CONTAINER" /app/pocket-id one-time-access-token vellum-admin 2>&1 \
  | grep -oE 'http://localhost:1411/lc/[A-Za-z0-9_-]+' | tail -n1)

echo "3/4 Starting vellum-server in VELLUM_AUTH_MODE=oidc on http://localhost:2300 ..."
VELLUM_BIND_ADDR=127.0.0.1:2300 \
VELLUM_METRICS_BIND_ADDR=127.0.0.1:19102 \
VELLUM_PUBLIC_BASE_URL=http://localhost:2300 \
VELLUM_DEVICE_BASE_URL=http://localhost:2300 \
VELLUM_DATA_DIR="$TEMP_DATA" \
VELLUM_AUTH_MODE=oidc \
OIDC_ISSUER_URL=http://localhost:1411 \
OIDC_CLIENT_ID="$CLIENT_ID" \
OIDC_CLIENT_SECRET="$CLIENT_SECRET" \
OIDC_ALLOWED_GROUPS=admins \
RUST_LOG=info,vellum_server=debug \
  "$VELLUM_BIN" > "$TEMP_DATA/vellum.log" 2>&1 &
VELLUM_PID=$!

for _ in $(seq 1 20); do
  curl -sf http://localhost:2300/up >/dev/null && break
  sleep 0.5
done

echo "4/4 Recording Playwright Chromium WebAuthn Passkey walkthrough (${WALKTHROUGH_SCRIPT:-walkthrough.mjs}) ..."
HOST_UID=$(id -u)
HOST_GID=$(id -g)
SCRIPT_NAME="${WALKTHROUGH_SCRIPT:-walkthrough.mjs}"
OUT_SUBDIR="${OUT_SUBDIR:-walkthrough}"
docker run --rm --network host \
  -v "$ROOT_DIR:/work" \
  -w /work/tools/walkthrough \
  -e WALKTHROUGH_MODE=pocket-id \
  -e VELLUM_URL=http://localhost:2300 \
  -e POCKET_ID_URL=http://localhost:1411 \
  -e POCKET_ID_SETUP_URL="$ENROLL_URL" \
  -e OUT_DIR="/work/.artifacts/${OUT_SUBDIR}" \
  mcr.microsoft.com/playwright:v1.52.0-noble \
  bash -lc "rm -rf /work/.artifacts/${OUT_SUBDIR} && mkdir -p /work/.artifacts/${OUT_SUBDIR} && (test -d node_modules/playwright || npm install --no-audit --no-fund --silent) && (command -v ffmpeg >/dev/null || (apt-get update -qq && apt-get install -y -qq ffmpeg >/dev/null)) && node ${SCRIPT_NAME}; EXIT=\$?; chown -R ${HOST_UID}:${HOST_GID} /work/.artifacts/${OUT_SUBDIR}; exit \$EXIT"

echo "Done! Walkthrough artifacts:"
ls -lh "$ROOT_DIR/.artifacts/${OUT_SUBDIR}/"
