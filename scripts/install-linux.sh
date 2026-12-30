#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
DESKTOP_FILE="$APP_DIR/io.starrift.starrift.desktop"
ICON_DEST="$ICON_DIR/io.starrift.starrift.svg"

if [[ "${1:-}" == "--uninstall" ]]; then
  rm -f "$BIN_DIR/starrift" "$BIN_DIR/starrift-cli" "$BIN_DIR/starrift-relay" "$DESKTOP_FILE" "$ICON_DEST"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" || true
  echo "[starrift] uninstalled from $BIN_DIR and $APP_DIR"
  exit 0
fi

GUI_BIN="$ROOT/target/release/starrift"
CLI_BIN="$ROOT/target/release/starrift-cli"
RELAY_BIN="$ROOT/target/release/starrift-relay"
if [[ ! -x "$GUI_BIN" || ! -x "$CLI_BIN" || ! -x "$RELAY_BIN" ]]; then
  echo "[starrift] building release binaries first..."
  cargo build --manifest-path "$ROOT/Cargo.toml" --release -p sr-cli -p sr-gpui -p sr-relay-server
fi

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"
install -m 0755 "$GUI_BIN" "$BIN_DIR/starrift"
install -m 0755 "$CLI_BIN" "$BIN_DIR/starrift-cli"
install -m 0755 "$RELAY_BIN" "$BIN_DIR/starrift-relay"

if [[ -f "$ROOT/res/starrift.svg" ]]; then
  install -m 0644 "$ROOT/res/starrift.svg" "$ICON_DEST"
fi

cat > "$DESKTOP_FILE" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=星隙 · StarRift
GenericName=Remote Desktop
Comment=Independent open-source remote desktop powered by Rust, GPUI Vulkan & Wayland Portal v2
Exec=$BIN_DIR/starrift
Icon=io.starrift.starrift
Terminal=false
Categories=Network;RemoteAccess;Utility;
StartupWMClass=starrift
Keywords=remote;desktop;wayland;pipewire;starrift;
EOF

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" || true
echo "[starrift] installed:"
echo "  GUI     : $BIN_DIR/starrift"
echo "  CLI     : $BIN_DIR/starrift-cli"
echo "  Relay   : $BIN_DIR/starrift-relay"
echo "  Desktop : $DESKTOP_FILE"
echo "  Icon    : $ICON_DEST"
