#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST_DIR="$ROOT/dist"
STAGE="$DIST_DIR/starrift-linux-x86_64"
ARCHIVE="$DIST_DIR/starrift-linux-x86_64.tar.gz"

cargo build --manifest-path "$ROOT/Cargo.toml" --release -p sr-cli -p sr-gpui -p sr-relay-server

rm -rf "$STAGE" "$ARCHIVE"
mkdir -p "$STAGE"
install -m 0755 "$ROOT/target/release/starrift" "$STAGE/starrift"
install -m 0755 "$ROOT/target/release/starrift-cli" "$STAGE/starrift-cli"
install -m 0755 "$ROOT/target/release/starrift-relay" "$STAGE/starrift-relay"
if [[ -f "$ROOT/res/starrift.svg" ]]; then
  install -m 0644 "$ROOT/res/starrift.svg" "$STAGE/io.starrift.starrift.svg"
fi

cat > "$STAGE/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"
install -m 0755 "$HERE/starrift" "$BIN_DIR/starrift"
install -m 0755 "$HERE/starrift-cli" "$BIN_DIR/starrift-cli"
install -m 0755 "$HERE/starrift-relay" "$BIN_DIR/starrift-relay"
[[ -f "$HERE/io.starrift.starrift.svg" ]] && install -m 0644 "$HERE/io.starrift.starrift.svg" "$ICON_DIR/io.starrift.starrift.svg"
cat > "$APP_DIR/io.starrift.starrift.desktop" <<DESKTOP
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
DESKTOP
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" || true
echo "Installed StarRift to $BIN_DIR and desktop launcher to $APP_DIR"
EOF
chmod +x "$STAGE/install.sh"

cat > "$STAGE/README.txt" <<'EOF'
星隙 · StarRift (Linux x86_64 — Pure Rust GPUI Vulkan + PipeWire + OpenH264)

1. Run directly:
   ./starrift
   (or with live timing logs: SR_TIMING=1 ./starrift)

2. Install into ~/.local/bin and desktop app menu (.desktop + SVG icon):
   ./install.sh

3. CLI & self-hosted relay server:
   ./starrift-cli --help
   ./starrift-relay --help
EOF

tar -C "$DIST_DIR" -czf "$ARCHIVE" "starrift-linux-x86_64"
rm -rf "$STAGE"
ls -lh "$ARCHIVE"
