# 飞燕 · Zireael — Independent open-source remote desktop project

## Project mandate / 项目定位

项目名为「飞燕」（Zireael），仓库短名为 `zireael`。这是独立开发、独立维护和发行的纯 Rust 开源远程桌面项目，不是向 RustDesk 官方提交 PR 的任务。先读 `docs/zireael/README.md` 与 `docs/zireael/DEVELOPMENT-PROMPT.zh-CN.md`。

* Deliver working code, tests, documentation and build evidence for **this project**. Its maintainers decide the roadmap, architecture, branding and releases. Keep repository history, notices, licenses (`LICENCE`, `AGPL-3.0-only`) and attribution intact.
* No upstream pushes, issues, PRs or CI runs. Do not create repositories, push, dispatch workflows, publish artifacts or change live services without explicit authorization.
* Prioritize authorized, visible, revocable unattended access on Linux/Windows, low-latency native rendering (`gpui` Vulkan/Wayland, zero WebView/Electron/Flutter/Sciter), and stable self-hosted `hbbs`/`hbbr` 1.1.16 interoperability. Do not trade safety or relay stability for feature coverage.

## Project Layout

* Pure Rust 8-crate workspace (`ciri-*` prefix, `unsafe_code = "forbid"`, `warnings = "deny"` except isolated `ciri-wayland-grab`):
  * `crates/ciri-desktop/` — Native desktop client (`zireael`) built with Zed's `gpui` (Vulkan/Wayland, DirectX/Win32, Metal/Cocoa), in-process session engine, Bento workbench, LAN direct & relay connect, device book, `FileOnly` file transfer, policy center, and live Stage with floating Control Center.
  * `crates/ciri-cli/` — Cross-platform CLI (`zireael-cli`) for headless hosting, connecting, profile management, policy control, relay benchmarking, and automated E2E verification.
  * `crates/ciri-relay/` — Pure-Rust zero-throttling rendezvous + relay server (`zireael-relay`, ~2.2 MB).
  * `crates/ciri-access/` — `UA-01`/`UA-02` capability intersection, fail-closed `0600` policy store, live revocation, and path-traversal/symlink-escape file whitelist guard (`files_guard`).
  * `crates/ciri-media/` — Low-latency OpenH264 P-frame + `exact_tiles_v1` 4K lossless dual-mode codec and session wire protocol (`wire.rs`).
  * `crates/ciri-transport/` — Rendezvous client + `X25519`/`HKDF-SHA256`/`ChaCha20-Poly1305`/`Ed25519` pinned secure channel.
  * `crates/ciri-platform/` — Cross-platform multi-monitor capture (`libpipewire-0.3` on Linux, `xcap` on Windows/macOS) + Linux Wayland Portal `RemoteDesktop` v2 session/token persistence/rotation and input/axis injection.
  * `crates/ciri-wayland-grab/` — Isolated Wayland shortcut-inhibit & pointer-confine FFI bridge.
  * `deploy/` — Deployment templates (`deploy/relay/{Dockerfile,docker-compose.yml,.env.example,zireael-relay.service}`, `deploy/windows/Dockerfile`).
  * `scripts/` — `deploy-relay.sh`, `install-linux.sh`, `package-linux.sh`, `build-windows.sh`, `start-host-linux.sh`, `verify-docker-controller.sh`.
* `docs/zireael/` — Design docs, `compose.yaml` for isolated local `hbbs`/`hbbr`, `PROGRESS.md`, and acceptance CSVs.
* `res/zireael.svg` — Application icon.
* `.github/workflows/zireael-windows.yml` — Manual-only (`workflow_dispatch`) Windows MSVC build workflow.

## Rust Rules

* `unsafe_code = "forbid"` and `warnings = "deny"` across the workspace. Never add `#[allow(...)]` or `#[expect(...)]` suppressions; fix root causes.
* Avoid `unwrap()` / `expect()` in production code (allowed only in tests or poison lock handling). Prefer `Result` + `?` or explicit error handling.
* Do not ignore errors silently.
* Avoid unnecessary `.clone()`. Prefer borrowing when practical.
* Do not add dependencies unless clearly justified.
* Keep entry files (`main.rs`, `lib.rs`, `mod.rs`) thin; split implementation by responsibility into focused submodules.

## Tokio Rules

* Never create nested Tokio runtimes or call `Runtime::block_on()` inside async code.
* In `zr-gpui`, keep a single top-level Tokio runtime handle created in `main.rs` and communicate with GPUI via lock-free/bounded wakeups and single-slot mailboxes.
* Do not hold locks across `.await`.
* Use `spawn_blocking` or dedicated threads for blocking OS/clipboard/capture work.
* Do not use `std::thread::sleep()` in async code.

## Editing & Verification Hygiene

* Change only what is required; keep naming/style consistent with nearby code.
* Avoid comments unless explaining a non-obvious constraint, invariant, or workaround.
* Run `cargo test --manifest-path Cargo.toml --workspace` after Rust changes.
* Keep `scripts/verify-docker-controller.sh` (8/8 checks) and `scripts/build-windows.sh` green before delivery.
* Use authorized, isolated test hosts and local Docker relay. Keep private keys, tokens, and user data out of logs, git commits, and artifacts.
