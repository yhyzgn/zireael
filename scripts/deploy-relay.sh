#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEPLOY_DIR="$ROOT/deploy/relay"

MODE="docker-compose"
HOST_ADDR=""
RELAY_KEY=""
OPEN_KEY="false"
RENDEZVOUS_PORT="21116"
RELAY_PORT="21117"
RELAY_BUF_KIB="256"
UNINSTALL="false"
GEN_KEY_ONLY="false"

usage() {
  cat <<'EOF'
Zireael Relay One-Click Deployment Script

Usage:
  ./scripts/deploy-relay.sh [OPTIONS]

Modes:
  --mode docker-compose   Deploy via Docker Compose (default, uses deploy/relay/docker-compose.yml)
  --mode docker-run       Build & run standalone Docker container (zireael-relay)
  --mode systemd          Build/install /usr/local/bin/zireael-relay + systemd service (requires sudo)
  --mode binary           Build & run zireael-relay directly in current shell

Options:
  --host <IP_OR_DOMAIN>   Reachable server IPv4 or domain (e.g. 10.10.0.89 or relay.example.com)
                          Auto-detects primary LAN IPv4 if omitted.
  --key <SHARED_KEY>      Shared access key (auto-generates a 256-bit random Base64 key if omitted)
  --open                  Disable shared key requirement (trusted isolated LAN only)
  --rendezvous-port <N>   Rendezvous UDP+TCP port (default: 21116; online check uses N-1)
  --relay-port <N>        Relay TCP port (default: 21117)
  --buf-kib <N>           Bidirectional relay buffer size in KiB (default: 256)
  --gen-key               Generate a cryptographically secure shared key and exit
  --uninstall             Stop and remove the deployed relay service for the selected --mode
  -h, --help              Show this help message

Examples:
  ./scripts/deploy-relay.sh --gen-key
  ./scripts/deploy-relay.sh --mode docker-compose --host relay.example.com
  ./scripts/deploy-relay.sh --mode systemd --host 203.0.113.10
  ./scripts/deploy-relay.sh --mode binary --host 10.10.0.89
EOF
}

generate_shared_key() {
  if command -v openssl >/dev/null 2>&1; then
    openssl rand -base64 32
  elif command -v python3 >/dev/null 2>&1; then
    python3 -c 'import os, base64; print(base64.b64encode(os.urandom(32)).decode())'
  elif [[ -r /dev/urandom ]] && command -v base64 >/dev/null 2>&1; then
    head -c 32 /dev/urandom | base64 | tr -d '\n'
    echo
  else
    echo "ERROR: need openssl, python3, or /dev/urandom + base64 to generate key" >&2
    exit 1
  fi
}

detect_default_host() {
  if command -v ip >/dev/null 2>&1; then
    local ip_addr
    ip_addr="$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for(i=1;i<=NF;i++) if($i=="src"){print $(i+1); exit}}')"
    if [[ -n "$ip_addr" ]]; then
      echo "$ip_addr"
      return
    fi
  fi
  if command -v hostname >/dev/null 2>&1; then
    local ip_addr
    ip_addr="$(hostname -I 2>/dev/null | awk '{print $1}')"
    if [[ -n "$ip_addr" ]]; then
      echo "$ip_addr"
      return
    fi
  fi
  echo "127.0.0.1"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --mode)
      MODE="${2:?missing value for --mode}"
      shift 2
      ;;
    --host)
      HOST_ADDR="${2:?missing value for --host}"
      shift 2
      ;;
    --key)
      RELAY_KEY="${2:?missing value for --key}"
      shift 2
      ;;
    --open)
      OPEN_KEY="true"
      shift
      ;;
    --rendezvous-port)
      RENDEZVOUS_PORT="${2:?missing value for --rendezvous-port}"
      shift 2
      ;;
    --relay-port)
      RELAY_PORT="${2:?missing value for --relay-port}"
      shift 2
      ;;
    --buf-kib)
      RELAY_BUF_KIB="${2:?missing value for --buf-kib}"
      shift 2
      ;;
    --gen-key)
      GEN_KEY_ONLY="true"
      shift
      ;;
    --uninstall)
      UNINSTALL="true"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if [[ "$GEN_KEY_ONLY" == "true" ]]; then
  generate_shared_key
  exit 0
fi

ONLINE_PORT="$((RENDEZVOUS_PORT - 1))"

if [[ "$UNINSTALL" == "true" ]]; then
  case "$MODE" in
    docker-compose)
      docker compose -f "$DEPLOY_DIR/docker-compose.yml" down
      echo "[zireael-relay] Docker Compose stack stopped and removed."
      ;;
    docker-run)
      docker rm -f zireael-relay 2>/dev/null || true
      echo "[zireael-relay] Docker container zireael-relay removed."
      ;;
    systemd)
      sudo systemctl disable --now zireael-relay.service 2>/dev/null || true
      sudo rm -f /etc/systemd/system/zireael-relay.service /usr/local/bin/zireael-relay
      sudo systemctl daemon-reload
      echo "[zireael-relay] systemd service removed (preserved /etc/zireael/relay.env)."
      ;;
    binary)
      echo "[zireael-relay] Stop the foreground zireael-relay process with Ctrl+C."
      ;;
    *)
      echo "Unsupported mode: $MODE" >&2
      exit 1
      ;;
  esac
  exit 0
fi

if [[ -z "$HOST_ADDR" ]]; then
  HOST_ADDR="$(detect_default_host)"
fi
ADVERTISE_RELAY="${HOST_ADDR}:${RELAY_PORT}"

if [[ "$OPEN_KEY" == "true" ]]; then
  RELAY_KEY=""
elif [[ -z "$RELAY_KEY" ]]; then
  RELAY_KEY="$(generate_shared_key)"
fi

write_env_file() {
  local dest="$1"
  cat > "$dest" <<EOF
SR_ADVERTISE_RELAY=${ADVERTISE_RELAY}
ZR_RELAY_KEY=${RELAY_KEY}
ZR_RELAY_BIND=0.0.0.0
SR_RENDEZVOUS_PORT=${RENDEZVOUS_PORT}
ZR_RELAY_PORT=${RELAY_PORT}
SR_PEER_TTL_SECS=90
SR_PENDING_RELAY_TTL_SECS=30
ZR_RELAY_BUF_KIB=${RELAY_BUF_KIB}
SR_METRICS_INTERVAL_SECS=60
EOF
  chmod 600 "$dest"
}

print_summary() {
  echo
  echo "============================================================"
  echo "  Zireael Relay Server Ready ($MODE)"
  echo "============================================================"
  echo "  ID / Rendezvous : ${HOST_ADDR}:${RENDEZVOUS_PORT}"
  echo "  Relay Server    : ${ADVERTISE_RELAY}"
  if [[ -n "$RELAY_KEY" ]]; then
    echo "  Shared Key      : ${RELAY_KEY}"
  else
    echo "  Shared Key      : (empty — open LAN mode)"
  fi
  echo "  Ports to Open   : ${ONLINE_PORT}/tcp, ${RENDEZVOUS_PORT}/tcp+udp, ${RELAY_PORT}/tcp"
  echo "------------------------------------------------------------"
  echo "  Verify from client:"
  echo "    zireael-cli relay-check --server ${HOST_ADDR}:${RENDEZVOUS_PORT} --relay ${ADVERTISE_RELAY} --key '${RELAY_KEY}'"
  echo "============================================================"
}

case "$MODE" in
  docker-compose)
    write_env_file "$DEPLOY_DIR/.env"
    docker compose -f "$DEPLOY_DIR/docker-compose.yml" up -d --build
    sleep 2
    docker ps --filter name=zireael-relay
    print_summary
    ;;
  docker-run)
    docker build -f "$ROOT/deploy/relay/Dockerfile" -t zireael-relay:local "$ROOT"
    docker rm -f zireael-relay 2>/dev/null || true
    docker run -d \
      --name zireael-relay \
      --restart unless-stopped \
      -p "${ONLINE_PORT}:${ONLINE_PORT}/tcp" \
      -p "${RENDEZVOUS_PORT}:${RENDEZVOUS_PORT}/tcp" \
      -p "${RENDEZVOUS_PORT}:${RENDEZVOUS_PORT}/udp" \
      -p "${RELAY_PORT}:${RELAY_PORT}/tcp" \
      -e ZR_RELAY_BIND=0.0.0.0 \
      -e SR_RENDEZVOUS_PORT="${RENDEZVOUS_PORT}" \
      -e ZR_RELAY_PORT="${RELAY_PORT}" \
      -e SR_ADVERTISE_RELAY="${ADVERTISE_RELAY}" \
      -e ZR_RELAY_KEY="${RELAY_KEY}" \
      -e ZR_RELAY_BUF_KIB="${RELAY_BUF_KIB}" \
      zireael-relay:local
    sleep 2
    docker ps --filter name=zireael-relay
    print_summary
    ;;
  systemd)
    BIN="$ROOT/target/release/zireael-relay"
    if [[ ! -x "$BIN" ]]; then
      echo "[zireael-relay] building release binary..."
      cargo build --manifest-path "$ROOT/Cargo.toml" --release -p ciri-relay --bin zireael-relay
    fi
    if ! id -u zireael >/dev/null 2>&1; then
      sudo useradd --system --no-create-home --shell /usr/sbin/nologin zireael
    fi
    sudo install -m 0755 "$BIN" /usr/local/bin/zireael-relay
    sudo mkdir -p /etc/zireael
    TMP_ENV="$(mktemp)"
    write_env_file "$TMP_ENV"
    sudo install -m 0600 -o root -g zireael "$TMP_ENV" /etc/zireael/relay.env
    rm -f "$TMP_ENV"
    sudo install -m 0644 "$DEPLOY_DIR/zireael-relay.service" /etc/systemd/system/zireael-relay.service
    sudo systemctl daemon-reload
    sudo systemctl enable --now zireael-relay.service
    sleep 1
    sudo systemctl --no-pager status zireael-relay.service || true
    print_summary
    ;;
  binary)
    BIN="$ROOT/target/release/zireael-relay"
    if [[ ! -x "$BIN" ]]; then
      echo "[zireael-relay] building release binary..."
      cargo build --manifest-path "$ROOT/Cargo.toml" --release -p ciri-relay --bin zireael-relay
    fi
    print_summary
    exec "$BIN" \
      --bind 0.0.0.0 \
      --rendezvous-port "${RENDEZVOUS_PORT}" \
      --relay-port "${RELAY_PORT}" \
      --advertise-relay "${ADVERTISE_RELAY}" \
      --key "${RELAY_KEY}" \
      --relay-buf-kib "${RELAY_BUF_KIB}"
    ;;
  *)
    echo "Unsupported --mode: $MODE (expected: docker-compose | docker-run | systemd | binary)" >&2
    exit 1
    ;;
esac
