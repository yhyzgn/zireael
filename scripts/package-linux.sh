#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST_DIR="$ROOT/dist"
STAGE="$DIST_DIR/zireael-linux-x86_64"
ARCHIVE="$DIST_DIR/zireael-linux-x86_64.tar.gz"

cargo build --manifest-path "$ROOT/Cargo.toml" --release -p ciri-cli -p ciri-desktop -p ciri-relay

rm -rf "$STAGE" "$ARCHIVE"
mkdir -p "$STAGE"
install -m 0755 "$ROOT/target/release/zireael" "$STAGE/zireael"
install -m 0755 "$ROOT/target/release/zireael-cli" "$STAGE/zireael-cli"
install -m 0755 "$ROOT/target/release/zireael-relay" "$STAGE/zireael-relay"
if [[ -f "$ROOT/res/zireael.svg" ]]; then
  install -m 0644 "$ROOT/res/zireael.svg" "$STAGE/io.zireael.zireael.svg"
fi

cat > "$STAGE/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"
install -m 0755 "$HERE/zireael" "$BIN_DIR/zireael"
install -m 0755 "$HERE/zireael-cli" "$BIN_DIR/zireael-cli"
install -m 0755 "$HERE/zireael-relay" "$BIN_DIR/zireael-relay"
[[ -f "$HERE/io.zireael.zireael.svg" ]] && install -m 0644 "$HERE/io.zireael.zireael.svg" "$ICON_DIR/io.zireael.zireael.svg"
cat > "$APP_DIR/io.zireael.zireael.desktop" <<DESKTOP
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
DESKTOP
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" || true
echo "Installed Zireael to $BIN_DIR and desktop launcher to $APP_DIR"
EOF
chmod +x "$STAGE/install.sh"

cat > "$STAGE/README.txt" <<'EOF'
飞燕 · Zireael (Linux x86_64 — Pure Rust GPUI Vulkan + PipeWire + OpenH264)

1. Run directly:
   ./zireael
   (or with live timing logs: ZR_TIMING=1 ./zireael)

2. Install into ~/.local/bin and desktop app menu (.desktop + SVG icon):
   ./install.sh

3. CLI & self-hosted relay server:
   ./zireael-cli --help
   ./zireael-relay --help
EOF

tar -C "$DIST_DIR" -czf "$ARCHIVE" "zireael-linux-x86_64"
rm -rf "$STAGE"
ls -lh "$ARCHIVE"
