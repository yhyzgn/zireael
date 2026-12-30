#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${OUT_DIR:-$ROOT/dist/windows}"
IMAGE="starrift-win-cross:local"

mkdir -p "$OUT_DIR"

if command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
  echo "[starrift] using host x86_64-w64-mingw32-gcc"
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
  export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
  export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
  if command -v x86_64-w64-mingw32-g++ >/dev/null 2>&1; then
    export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++
    cargo build --manifest-path "$ROOT/Cargo.toml" --release \
      --target x86_64-pc-windows-gnu \
      -p sr-cli
  else
    echo "[starrift] host mingw32-g++ not found; building Windows CLI without openh264 feature (exact + motion-jpeg)"
    cargo build --manifest-path "$ROOT/Cargo.toml" --release \
      --target x86_64-pc-windows-gnu \
      -p sr-cli --no-default-features
  fi
else
  echo "[starrift] host mingw-w64 not found; building inside Docker ($IMAGE)"
  docker build -f "$ROOT/Dockerfile.windows" -t "$IMAGE" "$ROOT"
  docker run --rm \
    -v "$ROOT:/src" \
    -v "${CARGO_HOME:-$HOME/.cargo}/registry:/usr/local/cargo/registry" \
    "$IMAGE"
fi

cp "$ROOT/target/x86_64-pc-windows-gnu/release/starrift-cli.exe" "$OUT_DIR/starrift-cli.exe"
ls -lh "$OUT_DIR/starrift-cli.exe"
file "$OUT_DIR/starrift-cli.exe" || true
