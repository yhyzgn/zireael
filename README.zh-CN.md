<p align="center">
  <img src="res/zireael.svg" width="108" height="108" alt="飞燕 · Zireael 穿隙飞燕徽标">
</p>

<h1 align="center">飞燕 · Zireael</h1>

<p align="center">
  读音 <code>/zɪˈreɪ.ɛl/</code>（兹-瑞-艾尔） · <strong>飞燕远程桌面 · Zireael Remote Desktop</strong><br/>
  <strong>如燕穿隙，轻快直达远方桌面。</strong><br/>
  纯 Rust 原生 GPU 渲染、端到端加密的开源远程桌面 —— 零 WebView、零 Electron、零 Flutter。
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  <img src="res/zireael-banner.svg" width="100%" alt="飞燕 Zireael 时空穿隙远程桌面概念动图">
</p>

---

**飞燕（Zireael，读音 `/zɪˈreɪ.ɛl/`）** 取自《猎魔人》女主角希里（Ciri）的精灵语名字，意为**「燕子」**——身负上古之血、能撕裂空间瞬间跨越距离，亦寓意轻快迅捷、来去自如。本项目是一款独立开发与维护的纯 Rust 开源远程桌面套件（`AGPL-3.0-only`），基于 Zed **GPUI** 原生 GPU 渲染框架、**Wayland Desktop Portal v2**、直连 **`libpipewire-0.3`** 多屏采集、**OpenH264 + 4K 逐像素无损双模传输**以及 **`X25519 / HKDF-SHA256 / ChaCha20-Poly1305 / Ed25519`** 双向加密认证，在提供丝滑低延迟体验的同时，将安全控制权牢牢掌握在设备主人手中。

> 谁能连接、可以做什么、何时停止，始终由设备主人决定。

## 双模自适应媒体链路（动态示意）

<p align="center">
  <img src="res/zireael-pipeline.svg" width="100%" alt="飞燕双模自适应媒体与零信任传输链路">
</p>

## 部署架构图

飞燕同时支持**零服务端局域网直连（`TCP :21199`）**与**自建纯 Rust 中继服务端部署（`zireael-relay`，单文件约 `2.2 MB`，100% 兼容 `hbbs`/`hbbr` 1.1.16 协议，零人为限速）**。

```mermaid
flowchart LR
    subgraph ClientSide["主控端 (Linux / Windows / macOS)"]
        UI["zireael (GPUI 原生客户端)"]
        CLI["zireael-cli (命令行工具)"]
    end

    subgraph RelayNode["自建中继服务端 (Docker / 裸机单二进制)"]
        RS["zireael-relay (~2.2 MB 纯 Rust)\nUDP/TCP 21116 会合信令\nTCP 21115 在线状态探测\nTCP 21117 零限速数据中继"]
    end

    subgraph HostSide["被控端 (Wayland Portal v2 + PipeWire)"]
        HE["宿主引擎与策略守卫\n(UA-01/UA-02 · 0600 策略库)"]
        PC["多屏隐私幕布 / DPMS\n+ 防空闲休眠抑制"]
        PW["libpipewire-0.3 多屏采集\nOpenH264 + exact_tiles_v1"]
        FS["白名单 FileOnly 文件传输\n与双向剪贴板受控同步"]
    end

    UI <-->|"局域网直连 TCP :21199\n(X25519 + ChaCha20-Poly1305)"| HE
    UI <-->|"会合与中继\n(21115-21117)"| RS
    CLI <-->|"无头模式 / 自动化测试"| RS
    RS <-->|"端到端密文通道\n(中继节点全程不可见明文)"| HE
    HE --- PC
    HE --- PW
    HE --- FS
```

## 零信任握手与安全控制时序

```mermaid
sequenceDiagram
    autonumber
    participant C as 主控端 (zireael)
    participant R as 自建中继 zireael-relay (可选)
    participant H as 被控端 (zireael / zireael-cli)

    C->>R: RequestRelay (设备识别码 + 访问密钥)
    R-->>H: 中继配对 (仅透传密文流)
    C<-->H: X25519 临时密钥协商 + Ed25519 双向身份钉扎
    C->>H: SessionAuth (临时密码 / 固定密码 / FileOnly 标志)
    H->>H: 密码防爆破校验 + UA-01/UA-02 权限交集评估
    H->>H: 进入 HostSessionGuard (防休眠抑制 + 隐私幕布 / 静音)
    H-->>C: HostReady (多显示器列表 + 实际生效权限)
    loop 实时会话
        H-->>C: 画面运动 OpenH264 P帧 / 画面静止 4K 无损 exact_tiles_v1
        C->>H: 键鼠滚轮注入 / 剪贴板 / FileOnly 文件流 / 远程锁屏与隐私控制
    end
    Note over H: 断开或实时撤销时自动恢复隐私幕布、扬声器与电源策略
```

## 核心特性

- **原生 GPU 桌面端（GPUI + Liora）**：Linux Vulkan/Wayland、Windows DirectX/Win32、macOS Metal/Cocoa 原生渲染；支持浅色 / 深色 / 跟随系统三态主题、系统托盘常驻与 `--minimized` 开机静默自启。
- **双模 4K 低延迟编解码**：画面运动时自动切换低延迟 OpenH264 实时流，静止后瞬时收敛为 `exact_tiles_v1` 4K 逐像素无损清晰画质。
- **Wayland 原生多屏采集与键鼠独占**：直连 `libpipewire-0.3` 零 GStreamer 采集，支持 XDG Desktop Portal `RemoteDesktop` v2 持久令牌自动轮换，以及 Wayland 原生快捷键独占与指针约束（单按**右 Ctrl** 一键释放到本机）。
- **零信任安全与细粒度权限**：
  - 9 位设备识别码 + 断开自动刷新的临时密码 / 固定密码认证（含 5 次错误自动锁定）。
  - 双向 Ed25519 身份钉扎、`0600` 原子失败关闭策略库、会话中实时一键撤销，以及防目录穿越与软链接逃逸的独立 `FileOnly` 文件传输。
- **多屏隐私幕布与宿主防护**：
  - 支持全屏多显示器**隐私幕布**（内置护眼暗幕 / 自动独立备份的自定义壁纸库与大图预览 / 实时本地时钟 / 支持 `Esc`、固定密码或独立解锁密码解锁），并支持系统级 DPMS 物理息屏。
  - 受控期间自动开启 OS 防空闲息屏/休眠抑制，支持接入静音与断开自动锁屏。
- **纯 Rust 零限速自研中继服务端（`zireael-relay`）**：单个约 `2.2 MB` 的纯 Rust 二进制即可替代 `hbbs` + `hbbr` + `s6` + `SQLite`，100% 线协议兼容 `hbbs`/`hbbr` 1.1.16（实测 4K 中继吞吐 `779 MB/s` / `p50 1.9ms`，对比上游 `hbbr` `16.2 MB/s` / `104ms`）。

## 跨平台支持现状

| 功能模块 | Linux (Wayland / X11) | Windows | macOS |
| :--- | :---: | :---: | :---: |
| 主控端（连接/渲染/键鼠/多屏/托盘/设备列表/设置） | 完整支持 | 已通过 `x86_64` 编译校验 | 代码已适配（待真机编译） |
| 双向安全文件传输（主控 & `FileOnly` 被控） | 完整支持 | 已通过编译校验 | 代码已适配 |
| 双向文本剪贴板同步 | `wl-clipboard` / `xclip` | PowerShell UTF-8 | `pbpaste` / `pbcopy` |
| 隐私幕布 / 防休眠 / 锁屏 / 开机自启 | 完整支持 | 已实现 | 已实现 |
| 被控端桌面画面采集与键鼠注入 | **完整支持（Portal v2 + PipeWire）** | 规划中（DXGI） | 规划中（ScreenCaptureKit） |

## 快速开始

### Linux 构建与安装

```bash
# 运行全工作区 59 项单测与集成测试（warnings = deny）
cargo test --workspace

# 编译并安装到 ~/.local/bin 与系统桌面菜单 (.desktop + SVG 图标)
./scripts/install-linux.sh

# 启动飞燕桌面客户端（可加 ZR_TIMING=1 输出逐帧端到端延迟）
zireael

# 打 Linux x86_64 发行包 -> dist/zireael-linux-x86_64.tar.gz
./scripts/package-linux.sh

# 交叉编译 Windows x86_64 CLI -> dist/windows/zireael-cli.exe
./scripts/build-windows.sh
```

### 自建纯 Rust 会合 + 中继服务端（`zireael-relay`）

```bash
# 直接运行
zireael-relay --advertise-relay <server-ip>:21117 --key <your-shared-key>

# 或通过 Docker Compose 一键部署
SR_ADVERTISE_RELAY=<server-ip>:21117 ZR_RELAY_KEY=<your-shared-key> \
  docker compose -f docs/zireael/compose.zireael-relay.yaml up -d --build
```

## 工作区架构

9-crate 纯 Rust 工作区（全局 `warnings = "deny"`，除极简 FFI 桥接 `zr-wayland-grab` 外全仓 `unsafe_code = "forbid"`）：

- `crates/zr-gpui` — 原生桌面客户端 `zireael`（GPUI 工作台、局域网直连/中继连接、设备管理、文件传输、多屏隐私幕布、系统托盘常驻与 Stage 浮动控制中心）。
- `crates/zr-cli` — 跨平台命令行工具 `zireael-cli`（无头宿主服务、连接测试、配置导入、策略控制与端到端基准测试）。
- `crates/zr-relay-server` — 纯 Rust 零限速会合+中继服务端 `zireael-relay`（100% 兼容 `hbbs`/`hbbr` 1.1.16 协议）。
- `crates/zr-access` — `UA-01`/`UA-02` 能力交集评估、`0600` 原子策略持久化、认证锁定与文件白名单防逃逸守卫。
- `crates/zr-media` — OpenH264 实时 P 帧 + `exact_tiles_v1` 4K 无损双模编解码与二进制线协议。
- `crates/zr-relay` — 会合客户端与 `X25519` / `HKDF-SHA256` / `ChaCha20-Poly1305` / `Ed25519` 双向钉扎加密通道。
- `crates/zr-wayland` — 纯 `zbus` XDG Desktop Portal `RemoteDesktop` v2 多屏令牌持久轮换与键鼠滚轮注入。
- `crates/zr-wayland-grab` — 隔离的 Wayland 快捷键独占、指针约束与右 Ctrl 即时释放桥接。
- `crates/zr-capture` — `libpipewire-0.3` 单连接多屏丢旧取新抓帧与并行色彩转换。

## 相关文档

- [产品与技术设计](docs/zireael/README.md)
- [工程进展表](docs/zireael/PROGRESS.md)
- [验收清单](docs/zireael/ACCEPTANCE-2026-12-29.zh-CN.csv)
- [Liora UI 性能与上游 Issue 跟踪](docs/zireael/LIORA-PERF-NOTES.md)

## 开源许可证

本项目基于 [AGPL-3.0-only](LICENCE) 开源，由本项目独立开发与维护。
