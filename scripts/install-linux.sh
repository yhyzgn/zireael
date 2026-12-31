#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
DESKTOP_FILE="$APP_DIR/io.zireael.zireael.desktop"
ICON_DEST="$ICON_DIR/io.zireael.zireael.svg"

if [[ "${1:-}" == "--uninstall" ]]; then
  rm -f "$BIN_DIR/zireael" "$BIN_DIR/zireael-cli" "$BIN_DIR/zireael-relay" "$DESKTOP_FILE" "$ICON_DEST"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" || true
rm -f "${XDG_CACHE_HOME:-$HOME/.cache}/icon-cache.kcache" \
      "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/icon-theme.cache" \
      "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/.icon-theme.cache"
command -v kbuildsycoca6 >/dev/null 2>&1 && kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
command -v dbus-send >/dev/null 2>&1 && dbus-send --session --type=signal /KIconLoader org.kde.KIconLoader.iconChanged int32:0 >/dev/null 2>&1 || true
  echo "[zireael] uninstalled from $BIN_DIR and $APP_DIR"
  exit 0
fi

GUI_BIN="$ROOT/target/release/zireael"
CLI_BIN="$ROOT/target/release/zireael-cli"
RELAY_BIN="$ROOT/target/release/zireael-relay"
if [[ ! -x "$GUI_BIN" || ! -x "$CLI_BIN" || ! -x "$RELAY_BIN" ]]; then
  echo "[zireael] building release binaries first..."
  cargo build --manifest-path "$ROOT/Cargo.toml" --release -p ciri-cli -p ciri-desktop -p ciri-relay
fi

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"
install -m 0755 "$GUI_BIN" "$BIN_DIR/zireael"
install -m 0755 "$CLI_BIN" "$BIN_DIR/zireael-cli"
install -m 0755 "$RELAY_BIN" "$BIN_DIR/zireael-relay"

if [[ -f "$ROOT/res/zireael.svg" ]]; then
  install -m 0644 "$ROOT/res/zireael.svg" "$ICON_DEST"
fi

cat > "$DESKTOP_FILE" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=Zireael Remote Desktop
Name[zh_CN]=飞燕远程桌面
GenericName=Remote Desktop
Comment=Independent open-source remote desktop powered by Rust, GPUI Vulkan & Wayland Portal v2
Exec=$BIN_DIR/zireael
Icon=io.zireael.zireael
Terminal=false
Categories=Network;RemoteAccess;Utility;
StartupWMClass=zireael
Keywords=remote;desktop;wayland;pipewire;zireael;
EOF

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" || true
rm -f "${XDG_CACHE_HOME:-$HOME/.cache}/icon-cache.kcache" \
      "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/icon-theme.cache" \
      "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/.icon-theme.cache"
command -v kbuildsycoca6 >/dev/null 2>&1 && kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
command -v dbus-send >/dev/null 2>&1 && dbus-send --session --type=signal /KIconLoader org.kde.KIconLoader.iconChanged int32:0 >/dev/null 2>&1 || true
echo "[zireael] installed:"
echo "  GUI     : $BIN_DIR/zireael"
echo "  CLI     : $BIN_DIR/zireael-cli"
echo "  Relay   : $BIN_DIR/zireael-relay"
echo "  Desktop : $DESKTOP_FILE"
echo "  Icon    : $ICON_DEST"
