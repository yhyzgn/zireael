# 星隙 · StarRift 工程进展表

**架构**：**路线 C — 纯 Rust 零包袱桌面客户端（已彻底删除旧 Flutter 目录 `starrift-app/`）**：`` 单一 Rust workspace（7 crates：5 核心 + `sr-cli` + **`sr-gpui` 仿 KuKu Remote 风格原生 Vulkan/Wayland 客户端**），对接本机隔离 Docker `hbbs`/`hbbr` 1.1.16；旧 RustDesk 源码保持只读参考。  
**本轮环境**：Fedora 45（`7.3.11-300.fc45.x86_64`），双 4K KDE Plasma Wayland（`DP-1` 横屏 `3840×2160` + `HDMI-A-1` 竖屏 `2160×3840`）；`RemoteDesktop` v2、`ScreenCast` v6、PipeWire `1.6.12`、`libzstd 1.6.0`、Vulkan `1.4.363` / Mesa `26.3.2`；`rustc/cargo 1.99.1`；Docker `29.10.2`。  
**设备缺口**：暂无 Windows 11 测试机、暂无 macOS / Android / iOS 真机、暂无 GNOME Wayland / X11 环境。  
**本轮验收表**：[ACCEPTANCE-2026-12-29.zh-CN.csv](ACCEPTANCE-2026-12-29.zh-CN.csv)（不覆盖模板）。

---

## 本地测试服（NET-01）

- **容器**：`starrift-relay-native-starrift-relay-1`（纯 Rust 自研 `starrift-relay`，`healthy`，常驻内存 `2.6~3.25 MiB`，替代原 `rustdesk-server-s6:1.1.16`）
- **端口**：TCP `21115`/`21116`/`21117`，UDP `21116`（100% 兼容 1.1.16 线协议）
- **广播地址与共享密钥**：`172.16.103.126:21117` / `RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=`（与既有配置无缝兼容）
- **Docker 实测**：`relay-bench` 4K 1.78 MB `p50 = 1.90 ms`（`776.13 MB/s`）、4 KiB `p50 = 0.05 ms`；`verify-docker-controller.sh` **8/8 全过**（`HDMI-A-1` 1.65 MB 4K 定格帧由 `hbbr` 的 `103 ms` 降至 **`32 ms`**）
- **启停**：`docker compose -f docs/starrift/compose.starrift-relay.yaml up -d` / `down`

---

## 零包袱交付清单（已实测通过）

### 1. ``（纯 Rust 8-crate workspace，`unsafe_code = "forbid"`，`warnings = "deny"`）
- **自研中继+信令服务端 `crates/sr-relay-server`（`starrift-relay`，`2.2 MB` 单文件）**：
  - 彻底替代上游 `rustdesk-server-s6`（`hbbs` + `hbbr` + `s6-overlay` + `SQLite`），100% 兼容 `21115/tcp`、`21116/udp+tcp`、`21117/tcp` 线协议；内置恒定时间密钥校验、Peer ID 防劫持、pipelined 握手余留字节保真（零 sleep 零丢包）、实时流量指标、到期清理器与可控 `256 KiB` 双向缓冲。
  - **同机同加密 A/B 实测（`starrift-cli relay-bench --small-iters 30 --large-iters 10 --large-bytes 1780000`）**：
    - 上游 Docker `hbbs`/`hbbr 1.1.16`：4K 帧（1.78 MB）**`p50 = 104.24 ms`**（受 `hbbr` 单连接 `16 MB/s` 限速器拖累，`16.24 MB/s`），4 KiB 小包 `p50 = 0.10 ms`，配对+握手 `0.73 ms`。
    - 纯 Rust `starrift-relay`：4K 帧（1.78 MB）**`p50 = 1.90 ms`**（**`779.66 MB/s`，快 54.9× / 吞吐 48.0×**），4 KiB 小包 **`p50 = 0.05 ms`**（2.0×），配对+握手 **`0.51 ms`**。
  - 同步优化 `crates/sr-relay`：`SecureChannel` 复用 `recv_scratch`/`seal_buf`/`send_wire` 并原地解密（消除每包 64 KB 堆分配与二次整帧拷贝），保留 `15ms` 上游 `hbbr 1.1.16` 配对兼容错峰，新增 20s UDP NAT 保活心跳与服务端重启后自动重注册 `RegisterPk`，全链路 `TCP_NODELAY` 与结构化 `RelayError::Refused(reason)`。
  - 配套 [Dockerfile.relay](../../Dockerfile.relay) 与 [compose.starrift-relay.yaml](compose.starrift-relay.yaml)。
- **构建与测试**：`cargo test --manifest-path Cargo.toml --workspace` → **44 passed, 0 failed, 0 warnings**（Linux release `starrift` 29 MB + `starrift-cli` 9.4 MB + `starrift-relay` 2.2 MB，已打包 `starrift-linux-x86_64.tar.gz` **14 MB** 并安装至 `~/.local/bin/` 与 `~/.local/share/applications/io.starrift.starrift.desktop`；Windows 交叉 `starrift-cli.exe` 7.2 MB / `starrift-windows-lan-test.zip`）。
- **二进制审计（`ldd`）**：`starrift`（29 MB，GPUI Vulkan + Wayland + PipeWire + OpenH264 单文件）仅链接 **6** 个基础共享库（`libstdc++` / `libpipewire-0.3` / `libxkbcommon` / `libgcc_s` / `libm` / `libc`），**零** Flutter / WebView / Sciter / OpenSSL / GStreamer / Pulse / xdo。

| 模块 | 状态 | 验证证据 |
|---|---|---|
| `crates/sr-gpui` | **仿 KuKu Remote 风格纯 Rust 原生桌面窗口（`starrift`，浅色/深色双主题，8 模块拆分）** | 6/6 单测（含加密 `FileOnly` 端到端上传/SHA-256/权限剥离测试、`DeviceBook`、修饰键防粘键、4K 坐标映射）+ 左侧导航栏（`主页` / `远程连接` / `设备管理` / `文件传输` / `安全策略` + 我的设备快捷区）+ Bento 首页工作台 + **① 局域网直连手填表单（支持打字/粘贴/直连优先）与直连监听 `:21199`** + **② 策略受控双向剪贴板（显式推送/拉取）** + **③ 独立 `FileOnly` 双栏文件传输页（白名单目录 + 方向控制 + SHA-256）** + **④ Stage 顶部多屏标签 + 浮动「控制中心」（`720p 极速` / `900p 均衡` / `1080p 超清` / `4K 无损`、双模切换、剪贴板、全屏、断开）** |
| `crates/sr-access` | **已打通持久化授权、全局暂停、实时撤销与文件白名单防逃逸** | 7/7 单测（新增 `files_guard.rs` 3 项单测：拦截 `../`、NUL、软链逃逸，以及 `FilesSend`/`FilesReceive` 独立方向拒绝）+ `policy_cmd` 2/2 单测 + 宿主机实测会话中撤销立即下发 `RevokeNotice` 并退出 `0`，重启保持 `GrantRevoked` / `HostPolicyPaused` |
| `crates/sr-media` | **已完成低延迟 H.264（720p/900p/1080p 动态档位）+ `exact_tiles_v1` 4K 无损双模 + 剪贴板/文件协议** | 11/11 单测（新增 `SetMaxEdge=17`、`ClipboardText=18`、`ClipboardPullReq=19`、`File*=20..25` 往返验证）；4K→720p H.264 单测 I 帧 `12.7 KB`（`25.5ms`）、P 帧 **`670 B`**（`11.8ms` 编码 / `2.8ms` 解码）；真实双 4K 直连 `DP-1` IDR `43.9 KB`（`27ms`）、`HDMI-A-1` 切屏 `58ms`（跨 `hbbr` `32ms`、P 帧 `5.6 KB / 3ms`），静止 `600ms` 自动沉降真 4K 无损（`diff_px=0`） |
| `crates/sr-relay` | 已真机通过自动会合 + 加密中继 | 7/7 单测（含 `recv` `tokio::select!` cancel-safety 回归测试）+ `relay-check` + 5/5 `relay-e2e-check` + `hbbs` 1.1.16 按 ID 自动会合 + `X25519/HKDF-SHA256/ChaCha20-Poly1305/Ed25519` 指纹钉扎 + `TCP_NODELAY` + 256 KB 批量发送 |
| `crates/sr-wayland` | **已通过 10/10 连续冷启动免弹窗回归 + 滚轮轴注入** | 4/4 单测 + 首次 `Saved`（2856ms）→ `--clear-token` 重弹 `Saved`（2146ms）→ **连续 10 次冷启动零弹窗 `Rotated`、`devices=7`、`streams=2`（`DP-1`+`HDMI-A-1`）：`min=27ms p50=28ms p95=43ms max=43ms`** + `PortalInputController` 按流坐标钳位、`NotifyPointerAxis` 滚轮注入与 `release_all` |
| `crates/sr-capture` | **已完成 4 线程并行 BGRx→RGB24、零二次拷贝与 Notify 事件唤醒** | 2/2 单测 + `pipewire 0.10.1`（零 GStreamer）+ 单 `CoreRc` 单线程 `MultiPipeWireCapture::start_with_wake`（`Drop` 自动停线程）+ `.process()` 丢旧取新 + `Arc<Vec<u8>>` 消除 25MB 二次拷贝 + `captured_at_ms` 真实采集时间戳 |
| `crates/sr-cli` | 已真机跑通 Linux↔Linux、Docker 8/8 与 Windows↔Linux 全链路 | 4/4 单测 + 支持 `host` / `connect`（含 `--mode auto\|motion\|exact`）/ `host-info` / `probe` / `portal-session` / `capture-probe` / `import-config` / `show-config` / `connect-profile` / `check-profile` / `policy-*`；Docker 8/8 回归全过（含 `hbbr` 上 4K 增量 `min=5ms p50=17ms` + H.264 P 帧 `3ms` + 实时撤销与重启持久化拒绝） |

### 2. 仓库肃清、打包与桌面集成（2026-12-30）
- **全面肃清旧 RustDesk 遗留**：已彻底删除旧 RustDesk `src/`、`libs/`（并注销移除 `libs/hbb_common` git submodule 与 `.gitmodules`）、`flutter/`、`starrift-app/`、`examples/`、`appimage/`、`fastlane/`、`flatpak/`、根 `Cargo.toml`/`Cargo.lock`/`build.py`/`build.rs`/`vcpkg.json`/`Dockerfile`/`entrypoint.sh`/`.cargo/`/`README.upstream.md`、12 个旧 GitHub workflow 与补丁/资助配置、40+ 份旧多语文档以及 `res/` 下除 `res/starrift.svg` 外的全部旧图标/打包脚本；保留 `LICENCE`（`AGPL-3.0-only`）与仓库 git 历史归属。同步重写 `.gitignore`、`README.md`、`AGENTS.md`。
- **Linux 一键安装/卸载**：[install-linux.sh](../../scripts/install-linux.sh) 已实测安装 `starrift` + `starrift-cli` 到 `~/.local/bin/`、SVG 图标到 `~/.local/share/icons/hicolor/scalable/apps/io.starrift.starrift.svg`、桌面入口到 `~/.local/share/applications/io.starrift.starrift.desktop`（支持 `--uninstall`）。
- **Linux 发行压缩包**：[package-linux.sh](../../scripts/package-linux.sh) 已产出 `dist/starrift-linux-x86_64.tar.gz`（**14 MB**，内含单文件客户端、CLI、图标与自带 `install.sh`）。
- **Windows 工作流清理**：[.github/workflows/starrift-windows.yml](../../.github/workflows/starrift-windows.yml) 已移除旧 Flutter 步骤，改为纯 Rust MSVC 构建（`workflow_dispatch` only）。以下保留早期排障记录供追溯：
- **应用身份**：`starrift` / `io.starrift.starrift` / 窗口标题 `星隙 · StarRift`（与旧 RustDesk 彻底隔离）。
- **页面**：首页（连接设备 + 自动加载已导入配置并一键连接 + **一键「本机回环联调」（默认禁输入防自反馈死循环）** + 中文结构化被控日志 + `Wrap` 自适应防溢出 + 暂停/启停）、我的设备（收藏与钉扎指纹分离）、安全中心（真实令牌状态 + 一键撤销 + 6 格无人值守矩阵）、诊断（实调 `probe` / `relay-check` / `exact-selftest` / `access-demo`）、会话工作台（原生 `RawImage` 渲染 4K RGBA32 + 键鼠注入与横竖屏 letterbox 精确坐标映射 + **补齐修饰键/`F1`–`F12`/导航键/空格与失焦/销毁自动释放防粘键** + 多屏切换芯片 + 1:1/适应缩放 + 状态栏 + 一键结束）。
- **测试**：`flutter test` → **9 passed, 0 failed**（含 `tag=1/2/3/4` 分片流解析器、**33 MB 4K 64 KB 分片 O(N) 性能回归**、桌面导航/无溢出回归、已导入配置横幅、状态日志格式化、扩展 keysym 映射、横竖双 4K 坐标映射单测）。
- **双模工具栏（2026-12-29）**：新增 **`双模` / `流畅` / `无损`** 切换按钮（默认 `双模`）；`ViewerSession` 支持 `tag=4` Motion JPEG（调用 Flutter 内置 C++ SIMD `instantiateImageCodec` 解码，按 `origWidth×origHeight` 绘制保证鼠标准确），并在动态停止 `200 ms` 或连续 3 帧小变动后无缝切回真 4K `exact_tiles` 无损定格。
- **已修复实测 GUI 卡死与高延迟根因（2026-12-29）**：
  1. `ViewerStreamParser.addChunk()` 在 64 KB 管道分片下对 33 MB 4K 首帧做了 **O(N²)** 重拷（约 16.4 GB 同步拷贝阻塞 UI 线程）；已改为 `Queue<Uint8List>` O(N) 实现，并消除 `tag=2` 多分片帧的二次 33 MB 拷贝。
  2. 原 `run_host` 同步阻塞在 `next_frame(5s)` 且 `run_connect --viewer-stream` 仅在收到帧后才 `try_recv()` 控制指令，导致闲置副屏（`HDMI-A-1` 静止 ~3.5 s）上切屏/输入/结束都要卡等 3.5–5 秒。已补 `LivePipeWireStream::try_take_latest()` 并把两端改为全双工 `tokio::select!`，同时修复 `SecureChannel::recv` 在 `select!` 取消时提前递增 `recv_seq` 的 cancel-safety 隐患（新增单测，Rust **29/29**）。
  3. 实测 `127.0.0.1` 双 4K 回环延迟：`host_ready 25 ms`、首帧 `DP-1` **`277.8 ms`（`core_ms=31ms`）**；新增 `SecureChannel::send_batch`（256 KB 批次合并 `write_all`/`flush`）与副屏后台预热常驻 `LivePipeWireStream`（`last_good()`）后，**`HDMI-A-1 → DP-1` 热切屏降至 `110.7 ms`（自 `3,520–5,000 ms` 下降 >30×）**、**`DP-1 → HDMI-A-1` 热切屏 `186.9 ms`**（自 `322.7 ms` 下降）。
  4. 用户实测截图定位客户端渲染瓶颈为 **`2160×3840 · 55 fps · 传输0ms / 解码122ms`**（证明中继与 Rust 核心无延迟，瓶颈在 `picture.toImage(4K)` 每次重分配/整屏拷 33 MB 离屏 GPU 纹理）；已改为 **Base 底图 + `Map<int, ui.Image>` 脏块叠加层 + `CustomPainter` 直绘**（零 `toImage(4K)`），实测解码从 **`122 ms` 降至 `32 ms`（4×）**。
  5. 直连 TCP vs `hbbr 1.1.16` A/B 实测定位 `HDMI-A-1`（`1.78 MB`）全帧 `传输 106 ms` 含 `hbbr` 额外 `+69 ms` 限速/开销；「本机回环联调」已切为 **`--listen 127.0.0.1:0` / `--direct` 随机端口直连 TCP**（不占固定端口，无固定 `sleep`）。
  6. **修复重大系统级断流 bug（2026-12-29，导致 4–10 秒旧画面/停在 2 帧）**：此前 `prewarm_done` 对 `portal.pipewire_fd` 调用 `try_clone_to_owned()`（即 `dup()` 同一个 Unix socket）并启第二条 PipeWire 线程 `connect_fd_rc`，导致双线程并发读写同一 PipeWire socket 互相抢包并卡死（实测复现为 **4 秒仅 2 帧 `0.5 fps` 后挂死 20 秒 `BrokenPipe`**）。已在 [pipewire_stream.rs](../../crates/sr-capture/src/pipewire_stream.rs) 新增单 `CoreRc` 单线程 `MultiPipeWireCapture` 托管全部显示器流（副屏首帧后跳过非活跃流 CPU 转换），并补齐空闲 `SecureError::Timeout` 不误断连。复测：**2 秒连续 `66` 帧（`33 fps`，`core=0ms`）**、4 连快速切屏 **`151.8 / 115.5 / 119.7 / 106.0 ms`（`core_ms=27–37 ms`）**、`verify-docker-controller.sh` **8/8 全过**（`HDMI-A-1` 经 `hbbr` 亦降至 `37 ms`）。
- **静态检查**：`flutter analyze --no-fatal-infos` → **0 errors, 0 warnings**（仅 Flutter 3.50 提示 `package:flutter/material.dart` 未来废弃的 8 条 `info`）。
- **发布产物**：`starrift-app/build/linux/x64/release/bundle/starrift`（已并置最新 `starrift-cli` sidecar `8.3M`，`ldd` 验证 **零 WebView / Sciter / OpenSSL**）。
- **`--viewer-stream` 增量脏块通道（`tag=3`，2026-12-29）**：新增 `write_viewer_rgba_tiles` + Dart `ViewerSession` 复用单缓冲按行原地补丁（同时校验宽高与 `streamIndex`）；Docker 实测 20-tile 4K 稀疏帧管道流量自 **`33,177,621 B` 降至 `319,909 B`（缩减 103.7×，`16 ms`）**，单块闪烁可降至 `16,421 B`（**2,020×**），全帧/切屏保持 `tag=2` 兼容。Windows `starrift-cli.exe` 与 `starrift-windows-lan-test.zip` 已同步重打。

- **隔离 Docker 主控 ↔ Fedora 45 宿主全量验证已通过（2026-12-29，8/8 全过）**：[verify-docker-controller.sh](../../scripts/verify-docker-controller.sh)（使用本地缓存 `python:3.12-slim` + 独立网络命名空间/hostname/Ed25519 身份 + 独立 `--policy-file`，零镜像拉取、零宿主污染），顺带发现并修复无 D-Bus 环境下 `host-info` 崩溃与 `policy-pause --paused true|false` 的 `clap` 参数解析缺陷。8 项全过：
  1. `import-config` + `check-profile`（`reported_online=true`, `relay_bytes_verified=58`）；
  2. MITM 伪造 `peer_fp` 拒绝（`ctrl_rc=1`, `host_rc=1`, `peer fingerprint mismatch`）；
  3. 宿主 `--allow-peer-fp` 拒收未信任主控（`ctrl_rc=1`, `host_rc=1`）；
  4. 钉扎 Docker 主控指纹后 10 帧 4K `DP-1` 经 `172.16.103.126` 传输：`FULL 153 ms`、9 帧增量 **`min=6ms p50=14ms max=22ms`**、`diff_px=0`、`host_rc=0 ctrl_rc=0`；
  5. Docker `--viewer-stream` 二进制 RGBA32 + `tag=3` 增量补丁 + `pointer_abs` + `DP-1`→`HDMI-A-1` 切屏 + `stop`（`153ms / 15-tile 246,081 B 21ms / 259ms`, `docker_viewer_rc=0`, `viewer_host_rc=0`）；
  6. 连续 3 次冷启动重连免弹窗（`3/3: ctrl_rc=0 host_rc=0`）；
  7. 会话中实时撤销（`policy-revoke --peer-fp`）立即下发 `RevokeNotice` 并停止被控（`live_revoke_ctrl_rc=1`, `revoked_event=True`, `live_revoke_host_rc=0`, `session_revoked`）；
  8. 宿主重启后持久 fail-closed：`GrantRevoked`（`ctrl_rc=1 host_rc=1`）与全局暂停 `HostPolicyPaused`（`paused_host_rc=1`）。

- **Windows 交叉打包（2026-12-29，已产出 `starrift-cli.exe`）**：
  - 已完成 `starrift-cli` 跨平台条件编译隔离（`sr-capture` / `sr-wayland` / `OpenOptionsExt` / `host` 仅 Linux 编译；`sr-access` / `sr-media` / `sr-relay` / `sr-cli connect` 全平台共用，Linux 22/22 测试保持通过）。
  - **局域网 Windows 一键测试包（已实测 `172.16.103.126`）**：Docker `hbbs` 已保持原 `server-data` 卷切为 `RD_HOST=172.16.103.126`（公钥不变），防火墙已放行 `1025-65535`。交付包 `dist/starrift-windows-lan-test.zip`（**2.5 MB**）含 `starrift-cli.exe`（**6.9 MB**，`PE32+ x86-64`）、`starrift-profile.json`、`import-and-test.bat`、`connect-fedora.bat`、`README-LAN.txt`。Linux 侧 `import-config` → `check-profile` → `start-host-linux.sh` ↔ `connect-profile` 经 `172.16.103.126` 实测全部通过（`can_input=true`，`DP-1` `172ms` + `HDMI-A-1` `188ms` + SPARSE `0B`，`diff_px=0`，`host_rc=0 ctrl_rc=0`）。
  - 已补齐 `starrift-app/windows/` 原生工程脚手架（`io.starrift` / `starrift.exe` / `星隙 · StarRift`）、[build-windows.sh](../../scripts/build-windows.sh)、[Dockerfile.windows](../../Dockerfile.windows) 与手动 CI 工作流 [.github/workflows/starrift-windows.yml](../../.github/workflows/starrift-windows.yml)（`workflow_dispatch` only）。
  - **真机 Windows ↔ Fedora 45 双 4K 实测已通过（2026-12-29）**：局域网物理 Windows 机运行 `starrift-cli.exe` 经 `172.16.103.126` Docker `hbbs`/`hbbr` 1.1.16 成功接收 Fedora `DP-1` `3840×2160` FULL（`260,552 B / 228ms / diff_px=0`）→ 在线切屏 `HDMI-A-1` `2160×3840` FULL（`1,692,166 B / 332ms / diff_px=0`）→ 3 帧静止增量（`0 B / diff_px=0`），`can_input=true`；同步修复 Fedora `host` 在对端收完 `--frames N` 主动断开时误报 `Broken pipe` 栈的问题（现优雅输出 `peer_disconnected`、释放键鼠并 `host_rc=0` 退出，已复测通过）。因 `exact_tiles_v1` 摘要升级为增量 XOR tile-SHA256，已同步重新交叉编译 `dist/windows/starrift-cli.exe`（`6.9M`）并重打 `dist/starrift-windows-lan-test.zip`（`2.6M`），下次 Windows 测试请使用新包以保持线协议一致。
  - **诚实边界**：①当前 `starrift-cli.exe` 支持主控 `connect` / `--viewer-stream` / `relay-check` / `relay-e2e-check` / `exact-selftest` / `access-demo` / `host-info`（Windows 被控采集与键鼠/服务/锁屏待接入 DXGI/WGC + `SendInput`）；②`flutter build windows --release` 受 Flutter 官方限制必须在 Windows 或 `windows-latest` CI（如上述手动工作流）执行。

---

## 仍未完成的真实缺口（诚实记录，不标完成）

- **桌面交互与硬件编码实测待补**：
  - 用户已真机验证纯 Rust GPUI 客户端本机回环双 4K 渲染「很丝滑」；本轮新增的鼠标滚轮、修饰键组合（`Ctrl`/`Alt`/`Shift`/`Super`）、`F11` 全屏、剪贴板导入与持久多会话被控需在真实远控会话中做中文 IME、系统设置主动撤权与显示器热插拔专项回归；
  - 本机 Fedora 默认 `mesa-va-drivers` 仅支持解码不支持硬件 H.264 编码，当前使用纯软件 OpenH264（P 帧编码 `~20ms`）；后续如主机安装 `mesa-va-drivers-freeworld` 或运行在 NVENC/QSV 硬件上，可接入硬件编码进一步将编码压至 `<5ms`；
- **平台与正式发布缺口**：无 Windows 11 / GNOME Wayland / X11 / macOS / Android / iOS 真机；Windows 原生 GPUI GUI 需在 Windows 环境编译（当前 `starrift-cli.exe` 已交叉产出 `7.1 MB` 并打包为 `starrift-windows-lan-test.zip` `5.2 MB`，因宿主缺 `mingw32-g++` 未启用 OpenH264 特性，保留 `exact + motion-jpeg`）；`BASE-01` 正式组织签名与自有更新链待定。
