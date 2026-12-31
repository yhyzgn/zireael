<p align="center">
  <img src="res/zireael.svg" width="104" height="104" alt="Zireael (飞燕) — Minimalist Swallow Mark">
</p>

<h1 align="center">Zireael · 飞燕</h1>

<p align="center">
  <code>/zɪˈreɪ.ɛl/</code> (<em>zih-RAY-el</em>) · <strong>Zireael Remote Desktop · 飞燕远程桌面</strong><br/>
  <strong>Swift as a swallow across space — pure-Rust, GPU-native, end-to-end encrypted remote desktop.</strong><br/>
  Zero WebView · Zero Electron · Zero Flutter
</p>

<p align="center">
  <a href="https://github.com/yhyzgn/zireael/blob/main/LICENCE"><img src="https://img.shields.io/badge/License-AGPL--3.0--only-18181B?style=flat-square" alt="License: AGPL-3.0-only"></a>
  <img src="https://img.shields.io/badge/Rust-Pure_Rust_9--Crate-27272A?style=flat-square&logo=rust&logoColor=white" alt="Pure Rust">
  <img src="https://img.shields.io/badge/UI-GPUI_Native_GPU-3F3F46?style=flat-square" alt="GPUI Native">
  <img src="https://img.shields.io/badge/Crypto-X25519_%2B_ChaCha20_%2B_Ed25519-52525B?style=flat-square" alt="E2E Encrypted">
  <img src="https://img.shields.io/badge/Relay-2.2_MB_%C2%B7_779_MB%2Fs-2E6F52?style=flat-square" alt="Zero-Throttle Relay">
  <img src="https://img.shields.io/badge/4K_Lossless-0_Pixel_Diff-3B5B7A?style=flat-square" alt="4K Bit-Exact">
</p>

<p align="center">
  <a href="https://github.com/yhyzgn/zireael/stargazers"><img src="https://img.shields.io/github/stars/yhyzgn/zireael?style=flat-square&color=18181B&labelColor=F4F4F5" alt="GitHub Stars"></a>
  <a href="https://github.com/yhyzgn/zireael/issues"><img src="https://img.shields.io/github/issues/yhyzgn/zireael?style=flat-square&color=52525B&labelColor=F4F4F5" alt="GitHub Issues"></a>
  <a href="https://github.com/yhyzgn/zireael/actions/workflows/zireael-windows.yml"><img src="https://img.shields.io/github/actions/workflow/status/yhyzgn/zireael/zireael-windows.yml?style=flat-square&label=Windows%20MSVC&labelColor=F4F4F5" alt="Windows Build"></a>
</p>

<p align="center">
  <strong>🌐 English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <img src="res/zireael-banner.svg" width="100%" alt="Zireael Concept Diagram — Pure-Rust Remote Desktop">
</p>

---

🕊️ **Zireael** (*"Swallow"* in Elder Speech — the Elvish name of Cirilla from *The Witcher*, whose Elder Blood lets her tear through space and leap effortlessly between worlds) is an independent, open-source remote desktop suite written in pure Rust (`AGPL-3.0-only`).

Built on Zed's **GPUI** GPU-accelerated rendering engine, **Wayland Desktop Portal v2**, direct **`libpipewire-0.3`** multi-monitor capture, a dual-mode **OpenH264 + 4K bit-exact lossless** media pipeline, and **X25519 / HKDF-SHA256 / ChaCha20-Poly1305 / Ed25519** mutual identity pinning, Zireael delivers ultra-low-latency desktop control with strict host-side security boundaries.

> 🔐 **Core Principle**: Who can connect, what they can do, and when access ends — always stays in the device owner's hands.

---

## ✨ Highlights

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>🖥️ GPU-Native Minimalist UI</h3>
      Built with Zed's <strong>GPUI</strong> (Vulkan/Wayland on Linux, DirectX/Win32 on Windows, Metal/Cocoa on macOS). Crisp Light / Dark / System themes, borderless monochrome tray resident mode, and <code>--minimized</code> login autostart.
    </td>
    <td width="50%" valign="top">
      <h3>⚡ Dual-Mode 4K Adaptive Codec</h3>
      Low-latency <strong>OpenH264 P-frame</strong> streaming during motion, seamlessly converging to bit-exact 4K lossless (<code>exact_tiles_v1</code>, 0 pixel diff) the moment the screen settles.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🐧 Wayland-First Multi-Monitor</h3>
      Direct <code>libpipewire-0.3</code> drop-stale capture (zero GStreamer overhead), XDG Desktop Portal <code>RemoteDesktop</code> v2 persistent restore-token rotation, and native shortcut inhibition + pointer confinement (<strong>Right Ctrl</strong> instant release).
    </td>
    <td width="50%" valign="top">
      <h3>🛡️ Zero-Trust Security &amp; Privacy Curtain</h3>
      9-digit Device ID, rotating Temporary Password &amp; salted Fixed Password (5-attempt lockout), mutual Ed25519 pinning, fail-closed <code>0600</code> policy store, live mid-session revocation, and multi-monitor <strong>Privacy Curtain / DPMS</strong>.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>📡 LAN Direct &amp; Configurable Discovery</h3>
      Zero-server LAN direct connect (<code>TCP :21199</code>) with independent <strong>Active Scan</strong> &amp; <strong>Passive Discoverable</strong> switches (<code>UDP :21198</code>) in Settings → Network. Stay completely stealthy whenever desired.
    </td>
    <td width="50%" valign="top">
      <h3>🚀 2.2 MB Zero-Throttle Relay Server</h3>
      Pure-Rust <code>zireael-relay</code> replaces <code>hbbs</code> + <code>hbbr</code> + <code>s6</code> + <code>SQLite</code> with 100% 1.1.16 wire compatibility — delivering <strong>779 MB/s</strong> throughput and <strong>1.9 ms p50</strong> relay latency.
    </td>
  </tr>
</table>

---

## 🎬 Dual-Mode Adaptive Media Pipeline

<p align="center">
  <img src="res/zireael-pipeline.svg" width="100%" alt="Zireael Dual-Mode Media Pipeline">
</p>

## 📊 Measured Performance Benchmarks

| Metric | Zireael (`zireael` + `zireael-relay`) | Upstream `hbbr` 1.1.16 |
| :--- | :---: | :---: |
| Relay Throughput (4K stream, local benchmark) | **779 MB/s** | 16.2 MB/s |
| Relay Median Latency (`p50`) | **1.9 ms** | 104 ms |
| 4K DP-1 Sparse Delta End-to-End Latency (`p50`) | **16–22 ms** | — |
| Still Frame Pixel Accuracy (`exact_tiles_v1`) | **0 pixel diff (Bit-Exact)** | Lossy |
| Relay Server Single Binary Size | **~2.2 MB** (zero runtime deps) | Multi-daemon + SQLite |

---

## 🧭 Deployment Architecture

Zireael supports **zero-server LAN direct connections** (`TCP :21199` + optional `UDP :21198` discovery) and **self-hosted relay deployment** (`zireael-relay`, `TCP/UDP 21115–21117`).

```mermaid
flowchart LR
    subgraph ClientSide["Controller (Linux / Windows / macOS)"]
        UI["zireael GPUI Native"]
        CLI["zireael-cli Headless"]
    end

    subgraph RelayNode["Self-Hosted Relay (Docker / Single Binary)"]
        RS["zireael-relay ~2.2 MB Rust<br/>21116 Rendezvous · 21115 Online · 21117 Relay"]
    end

    subgraph HostSide["Host Machine (Wayland Portal v2 + PipeWire)"]
        HE["Host Engine & Policy Guard<br/>UA-01/UA-02 · 0600 Store"]
        PC["Privacy Curtain & DPMS<br/>Idle Inhibit · Lock"]
        PW["libpipewire-0.3 Capture<br/>OpenH264 + exact_tiles_v1"]
        FS["Whitelisted FileOnly<br/>Clipboard Guard"]
    end

    UI <-->|"LAN Direct TCP 21199<br/>X25519 + ChaCha20"| HE
    UI <-->|"Rendezvous + Relay<br/>21115-21117"| RS
    CLI <-->|"Headless / E2E"| RS
    RS <-->|"E2E Ciphertext Stream<br/>Relay sees ciphertext only"| HE
    HE --- PC
    HE --- PW
    HE --- FS
```

## 🔐 Zero-Trust Session Handshake & Security Flow

```mermaid
sequenceDiagram
    autonumber
    participant C as Controller
    participant R as zireael-relay
    participant H as Host

    C->>R: RequestRelay (Device ID + Access Key)
    R-->>H: Relay Pairing (Ciphertext Pipe)
    C<<->>H: X25519 Ephemeral Key Exchange + Ed25519 Mutual Pin
    C->>H: SessionAuth (Temp / Fixed Password + FileOnly Flag)
    H->>H: Lockout Guard + UA-01/UA-02 Capability Intersection
    H->>H: Enter HostSessionGuard (IdleInhibit + Privacy Curtain / Mute)
    H-->>C: HostReady (Multi-Monitor Descriptors + Effective Permissions)
    loop Active Session
        H-->>C: OpenH264 P-Frame (Motion) / exact_tiles_v1 4K Lossless (Still)
        C->>H: Pointer / Keyboard / Wheel / Clipboard / FileOnly / HostAction
    end
    Note over H: On Disconnect or Live Revoke: Restore Curtain, Audio & Power Policy
```

---

## 💻 Cross-Platform Support

| Capability | Linux (Wayland / X11) | Windows (`x86_64`) | macOS |
| :--- | :---: | :---: | :---: |
| 🖥️ Controller (Render, Input, Multi-Monitor, Tray, Device Book, LAN Discovery) | ✅ Full | ✅ MSVC Release | 🛠️ Adapted |
| 📁 Encrypted Bidirectional File Transfer (`FileOnly` Host & Controller) | ✅ Full | ✅ Verified | 🛠️ Adapted |
| 📋 Bidirectional Text Clipboard Sync | ✅ `wl-clipboard` / `xclip` | ✅ PowerShell UTF-8 | ✅ `pbpaste` / `pbcopy` |
| 🛡️ Privacy Curtain, Idle Inhibit, Lock Screen, Autostart | ✅ Full | ✅ Implemented | ✅ Implemented |
| 🎥 Host Screen Capture & Input Injection | ✅ **Portal v2 + PipeWire** | 🗺️ Planned (DXGI) | 🗺️ Planned (ScreenCaptureKit) |

---

## ⌨️ Controls & Shortcuts

| Action | Shortcut / Trigger |
| :--- | :--- |
| Release Exclusive Keyboard & Pointer Grab | **`Right Ctrl`** (single tap, instant release to local desktop) |
| Toggle Control Center | Floating toolbar **`控制中心`** button |
| Unlock Privacy Curtain (Shortcut Mode) | **`Esc`** (or Fixed Password / Custom PIN when configured) |
| Silent Tray-Resident Autostart | `zireael --minimized` |
| Per-Frame Latency Telemetry | `ZR_TIMING=1 zireael` |

---

## 🚀 Quick Start

### 🐧 Linux (Build & Install)

```bash
# Run full workspace tests (63 unit & integration tests, warnings = deny)
cargo test --workspace

# Build release binaries and install to ~/.local/bin + desktop menu (.desktop + SVG icon)
./scripts/install-linux.sh

# Launch the native desktop client
zireael

# Build Linux x86_64 tarball -> dist/zireael-linux-x86_64.tar.gz
./scripts/package-linux.sh

# Cross-compile Windows x86_64 CLI -> dist/windows/zireael-cli.exe
./scripts/build-windows.sh
```

### 📡 Self-Hosted Relay Server (`zireael-relay`)

```bash
# Run directly (single ~2.2 MB binary)
zireael-relay --advertise-relay <server-ip>:21117 --key <your-shared-key>

# Or deploy via Docker Compose
SR_ADVERTISE_RELAY=<server-ip>:21117 ZR_RELAY_KEY=<your-shared-key> \
  docker compose -f docs/zireael/compose.zireael-relay.yaml up -d --build
```

---

## 📦 Workspace Architecture

9-crate pure-Rust workspace (`warnings = "deny"`, `unsafe_code = "forbid"` across all crates except the isolated `zr-wayland-grab` FFI bridge):

| Crate | Responsibility |
| :--- | :--- |
| `crates/zr-gpui` | Native GPUI desktop client (`zireael`): Bento workbench, LAN direct/discovery & relay connect, device book, `FileOnly` transfer, privacy curtain, tray resident runtime, and Control Center |
| `crates/zr-cli` | Headless CLI (`zireael-cli`) for hosting, connecting, profile import, policy control, and automated E2E benchmarks |
| `crates/zr-relay-server` | Pure-Rust zero-throttling rendezvous + relay server (`zireael-relay`), 100% wire-compatible with `hbbs`/`hbbr` 1.1.16 |
| `crates/zr-access` | `UA-01`/`UA-02` capability intersection, fail-closed `0600` policy store, auth lockout, and `files_guard` symlink/path-traversal containment |
| `crates/zr-media` | Dual-mode OpenH264 P-frame + `exact_tiles_v1` 4K lossless codec and session wire protocol |
| `crates/zr-relay` | Rendezvous client + `X25519` / `HKDF-SHA256` / `ChaCha20-Poly1305` / `Ed25519` mutually pinned secure channel |
| `crates/zr-wayland` | Pure `zbus` XDG Desktop Portal `RemoteDesktop` v2 multi-monitor token persistence/rotation and input injection |
| `crates/zr-wayland-grab` | Isolated Wayland shortcut-inhibit, pointer-confine, and Right-Ctrl instant release bridge |
| `crates/zr-capture` | Direct `libpipewire-0.3` single-connection multi-monitor drop-stale capture with parallel BGRx→RGB24 normalization |

---

## 📚 Documentation

- 📖 [Product & Technical Design (zh-CN)](docs/zireael/README.md)
- 📈 [Engineering Progress](docs/zireael/PROGRESS.md)
- ✅ [Acceptance Checklist](docs/zireael/ACCEPTANCE-2026-12-29.zh-CN.csv)
- 🧪 [Liora UI Performance & Upstream Notes](docs/zireael/LIORA-PERF-NOTES.md)

## ⚖️ License

Licensed under [AGPL-3.0-only](LICENCE). Zireael is an independently developed and maintained open-source project.
