<p align="center">
  <img src="res/zireael.svg" width="108" height="108" alt="Zireael (飞燕) — Swallow Soaring Through a Spacetime Rift">
</p>

<h1 align="center">Zireael · 飞燕</h1>

<p align="center">
  <code>/zɪˈreɪ.ɛl/</code> (<em>zih-RAY-el</em>) · <strong>Zireael Remote Desktop · 飞燕远程桌面</strong><br/>
  <strong>Swift as a swallow across space — pure-Rust, GPU-native, end-to-end encrypted remote desktop.</strong><br/>
  Zero WebView, zero Electron, zero Flutter.
</p>

<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <img src="res/zireael-banner.svg" width="100%" alt="Zireael Concept Diagram — Swallow Spacetime Remote Desktop">
</p>

---

**Zireael** (*"Swallow"* in Elder Speech — the Elvish name of Cirilla from *The Witcher*, whose Elder Blood lets her tear through space and leap effortlessly between worlds) is an independent, open-source remote desktop suite written in pure Rust (`AGPL-3.0-only`). Built on Zed's **GPUI** GPU-accelerated rendering engine, **Wayland Desktop Portal v2**, direct **`libpipewire-0.3`** capture, a dual-mode **OpenH264 + 4K bit-exact lossless** media pipeline, and **X25519 / HKDF-SHA256 / ChaCha20-Poly1305 / Ed25519** mutual identity pinning, Zireael delivers ultra-low-latency desktop control with strict host-side security boundaries.

> Who can connect, what they can do, and when access ends — always stays in the device owner's hands.

## Dual-Mode Adaptive Media Pipeline

<p align="center">
  <img src="res/zireael-pipeline.svg" width="100%" alt="Zireael Dual-Mode Media Pipeline">
</p>

## Deployment Architecture

Zireael supports both **zero-server LAN direct connections** (`TCP :21199`) and **self-hosted relay deployment** using our pure-Rust `zireael-relay` (`~2.2 MB` single binary, 100% wire-compatible with `hbbs`/`hbbr` 1.1.16, zero artificial bandwidth throttling).

```mermaid
flowchart LR
    subgraph ClientSide["Controller (Linux / Windows / macOS)"]
        UI["zireael (GPUI Native)"]
        CLI["zireael-cli"]
    end

    subgraph RelayNode["Self-Hosted Relay Server (Docker / Bare Metal)"]
        RS["zireael-relay (~2.2 MB Rust)\nUDP/TCP 21116 Rendezvous\nTCP 21115 Online Check\nTCP 21117 Zero-Throttle Relay"]
    end

    subgraph HostSide["Host Machine (Wayland Portal v2 + PipeWire)"]
        HE["Host Engine & Policy Guard\n(UA-01/UA-02 · 0600 Store)"]
        PC["Multi-Monitor Privacy Curtain\n+ Idle Inhibit + DPMS"]
        PW["libpipewire-0.3 Capture\nOpenH264 + exact_tiles_v1"]
        FS["Whitelisted FileOnly\n& Clipboard Guard"]
    end

    UI <-->|"LAN Direct TCP :21199\n(X25519 + ChaCha20-Poly1305)"| HE
    UI <-->|"Rendezvous + Relay\n(21115-21117)"| RS
    CLI <-->|"Headless / CI E2E"| RS
    RS <-->|"E2E Encrypted Stream\n(Relay sees ciphertext only)"| HE
    HE --- PC
    HE --- PW
    HE --- FS
```

## Zero-Trust Session Handshake & Security Flow

```mermaid
sequenceDiagram
    autonumber
    participant C as Controller (zireael)
    participant R as zireael-relay (optional)
    participant H as Host (zireael / zireael-cli)

    C->>R: RequestRelay (Device ID + Access Key)
    R-->>H: Relay Pairing (Ciphertext Pipe)
    C<-->H: X25519 Ephemeral Key Exchange + Ed25519 Mutual Identity Pin
    C->>H: SessionAuth (Temp Password / Fixed Password / FileOnly flag)
    H->>H: Verify Auth (Lockout Guard) + UA-01/UA-02 Capability Intersection
    H->>H: Enter HostSessionGuard (IdleInhibit + Privacy Curtain / Mute)
    H-->>C: HostReady (Multi-Monitor Descriptors + Effective Permissions)
    loop Active Session
        H-->>C: OpenH264 P-Frame (Motion) / exact_tiles_v1 4K Lossless (Still)
        C->>H: Pointer / Keyboard / Wheel / Clipboard / FileOnly / HostAction
    end
    Note over H: On Disconnect or Live Revoke: Restore Curtain, Audio & Power Policy
```

## Key Features

- **GPU-Native UI (GPUI + Liora)**: Hardware-accelerated native desktop client (Vulkan/Wayland on Linux, DirectX/Win32 on Windows, Metal/Cocoa on macOS) with Light / Dark / System themes, system tray resident mode, and `--minimized` login autostart.
- **Dual-Mode 4K Media Pipeline**: Smooth low-latency OpenH264 P-frame streaming during motion, seamlessly settling to bit-exact 4K lossless (`exact_tiles_v1`) when still.
- **Wayland-First Capture & Exclusive Input**: Direct `libpipewire-0.3` multi-monitor capture without GStreamer, XDG Desktop Portal `RemoteDesktop` v2 persistent restore-token rotation, and native Wayland shortcut inhibition + pointer confinement (`Right Ctrl` instant release).
- **Zero-Trust Security & Access Control**:
  - 9-digit Device ID + rotating Temporary Password or salted Fixed Password (with 5-attempt lockout).
  - Mutual Ed25519 identity pinning, fail-closed `0600` policy store, live mid-session revocation, and path-traversal / symlink-escape guarded `FileOnly` file transfer.
- **Privacy Screen & Host Guard**:
  - Fullscreen multi-monitor **Privacy Curtain** (built-in dark shield, managed wallpaper library with SHA-256 deduplication & lightbox preview, live clock, and `Esc` / Fixed / Independent password unlock) or OS hardware DPMS blanking.
  - Automatic OS idle/sleep inhibition while controlled, optional audio mute on connect, and lock-on-disconnect.
- **Pure-Rust Zero-Throttling Relay Server (`zireael-relay`)**: Single `~2.2 MB` binary replacing `hbbs` + `hbbr` + `s6` + `SQLite` with 100% `hbbs`/`hbbr` 1.1.16 wire compatibility (`779 MB/s` / `p50 1.9ms` 4K relay throughput in local benchmarks vs `16.2 MB/s` / `104ms` upstream `hbbr`).

## Cross-Platform Support

| Capability | Linux (Wayland / X11) | Windows | macOS |
| :--- | :---: | :---: | :---: |
| Controller (Connect, Render, Input, Multi-Monitor, Tray, Device Book) | Full | Cross-checked (`x86_64`) | Adapted (pending macOS build) |
| Encrypted Bidirectional File Transfer (`FileOnly` Host & Controller) | Full | Cross-checked | Adapted |
| Bidirectional Text Clipboard Sync | `wl-clipboard` / `xclip` | PowerShell UTF-8 | `pbpaste` / `pbcopy` |
| Privacy Curtain, Idle Inhibit, Lock Screen, Autostart | Full | Implemented | Implemented |
| Host Screen Capture & Input Injection | **Full (Portal v2 + PipeWire)** | Planned (DXGI) | Planned (ScreenCaptureKit) |

## Quick Start

### Linux (Build & Install)

```bash
# Run full workspace tests (59 unit & integration tests, warnings = deny)
cargo test --workspace

# Build release binaries and install to ~/.local/bin + desktop app menu (.desktop + SVG icon)
./scripts/install-linux.sh

# Launch the native desktop client (set ZR_TIMING=1 for per-frame latency telemetry)
zireael

# Build Linux x86_64 tarball -> dist/zireael-linux-x86_64.tar.gz
./scripts/package-linux.sh

# Cross-compile Windows x86_64 CLI -> dist/windows/zireael-cli.exe
./scripts/build-windows.sh
```

### Self-Hosted Relay Server (`zireael-relay`)

```bash
# Run directly
zireael-relay --advertise-relay <server-ip>:21117 --key <your-shared-key>

# Or deploy via Docker Compose
SR_ADVERTISE_RELAY=<server-ip>:21117 ZR_RELAY_KEY=<your-shared-key> \
  docker compose -f docs/zireael/compose.zireael-relay.yaml up -d --build
```

## Workspace Architecture

9-crate pure-Rust workspace (`warnings = "deny"`, `unsafe_code = "forbid"` in all crates except the minimal `zr-wayland-grab` FFI bridge):

- `crates/zr-gpui` — Native desktop client (`zireael`): GPUI workbench, LAN direct & relay connect, device book, `FileOnly` transfer, privacy curtain, tray resident runtime, and Stage Control Center.
- `crates/zr-cli` — Headless CLI (`zireael-cli`) for hosting, connecting, profile import, policy control, and automated E2E benchmarks.
- `crates/zr-relay-server` — Pure-Rust rendezvous + relay server (`zireael-relay`), wire-compatible with `hbbs`/`hbbr` 1.1.16.
- `crates/zr-access` — Capability intersection (`UA-01`/`UA-02`), fail-closed `0600` policy persistence, auth lockout, and `files_guard` whitelist path containment.
- `crates/zr-media` — Dual-mode OpenH264 P-frame + `exact_tiles_v1` 4K lossless codec and session wire protocol.
- `crates/zr-relay` — Rendezvous client + `X25519` / `HKDF-SHA256` / `ChaCha20-Poly1305` / `Ed25519` pinned encrypted channel.
- `crates/zr-wayland` — Pure `zbus` XDG Desktop Portal `RemoteDesktop` v2 multi-monitor token persistence/rotation and input injection.
- `crates/zr-wayland-grab` — Isolated Wayland shortcut-inhibit, pointer-confine, and Right-Ctrl release bridge.
- `crates/zr-capture` — Direct `libpipewire-0.3` single-connection multi-monitor drop-stale capture with parallel BGRx→RGB24 normalization.

## Documentation

- [Product & Technical Design (zh-CN)](docs/zireael/README.md)
- [Engineering Progress](docs/zireael/PROGRESS.md)
- [Acceptance Checklist](docs/zireael/ACCEPTANCE-2026-12-29.zh-CN.csv)
- [Liora UI Performance & Upstream Issue Notes](docs/zireael/LIORA-PERF-NOTES.md)

## License

Licensed under [AGPL-3.0-only](LICENCE). Zireael is an independently developed and maintained open-source project.
