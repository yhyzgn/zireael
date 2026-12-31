#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/release/zireael-cli"
if [ ! -x "$BIN" ]; then
  echo "Building zireael-cli release binary..."
  cargo build --manifest-path "$ROOT/Cargo.toml" --release -p ciri-cli
fi

HOST_IP="${HOST_IP:-172.16.103.126}"
HOST_ID="${HOST_ID:-zr-fedora-host}"
RELAY_KEY="${RELAY_KEY:-RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=}"

echo "Starting Zireael LAN Host:"
echo "  hbbs : ${HOST_IP}:21116"
echo "  relay: ${HOST_IP}:21117"
echo "  id   : ${HOST_ID}"
echo "  (Use Ctrl+C to stop. First LAN test uses --accept-any-once; pass --allow-peer-fp <hex> to pin controller.)"

exec "$BIN" host \
  --hbbs "${HOST_IP}:21116" \
  --id "${HOST_ID}" \
  --relay "${HOST_IP}:21117" \
  --relay-key "${RELAY_KEY}" \
  --accept-any-once \
  --allow-input \
  --persistent \
  --wait-secs 0 \
  --initial-stream 0 \
  "$@"
