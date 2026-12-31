<p align="center">
  <img src="res/zireael.svg" width="104" height="104" alt="飞燕 · Zireael 极简水墨飞燕徽标">
</p>

<h1 align="center">飞燕 · Zireael</h1>

<p align="center">
  读音 <code>/zɪˈreɪ.ɛl/</code>（兹-瑞-艾尔） · <strong>飞燕远程桌面 · Zireael Remote Desktop</strong><br/>
  <strong>如燕穿隙，轻快直达远方桌面。</strong><br/>
  纯 Rust 原生 GPU 渲染 · 端到端加密 · 零 WebView · 零 Electron · 零 Flutter
</p>

<p align="center">
  <a href="https://github.com/yhyzgn/zireael/blob/main/LICENCE"><img src="https://img.shields.io/badge/License-AGPL--3.0--only-18181B?style=flat-square" alt="License: AGPL-3.0-only"></a>
  <img src="https://img.shields.io/badge/Rust-Pure_Rust_8--Crate-27272A?style=flat-square&logo=rust&logoColor=white" alt="Pure Rust">
  <img src="https://img.shields.io/badge/UI-GPUI_原生渲染-3F3F46?style=flat-square" alt="GPUI Native">
  <img src="https://img.shields.io/badge/加密-X25519_%2B_ChaCha20_%2B_Ed25519-52525B?style=flat-square" alt="E2E Encrypted">
  <img src="https://img.shields.io/badge/中继-2.2_MB_%C2%B7_779_MB%2Fs-2E6F52?style=flat-square" alt="Zero-Throttle Relay">
  <img src="https://img.shields.io/badge/4K_无损-0_像素误差-3B5B7A?style=flat-square" alt="4K Bit-Exact">
</p>

<p align="center">
  <a href="https://github.com/yhyzgn/zireael/stargazers"><img src="https://img.shields.io/github/stars/yhyzgn/zireael?style=flat-square&color=18181B&labelColor=F4F4F5" alt="GitHub Stars"></a>
  <a href="https://github.com/yhyzgn/zireael/issues"><img src="https://img.shields.io/github/issues/yhyzgn/zireael?style=flat-square&color=52525B&labelColor=F4F4F5" alt="GitHub Issues"></a>
  <a href="https://github.com/yhyzgn/zireael/actions/workflows/zireael-windows.yml"><img src="https://img.shields.io/github/actions/workflow/status/yhyzgn/zireael/zireael-windows.yml?style=flat-square&label=Windows%20MSVC&labelColor=F4F4F5" alt="Windows Build"></a>
</p>

<p align="center">
  <a href="README.md">🌐 English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  <img src="res/zireael-banner.zh-CN.svg" width="100%" alt="飞燕 Zireael 纯 Rust 远程桌面概念动图">
</p>

---

🕊️ **飞燕（Zireael，读音 `/zɪˈreɪ.ɛl/`）** 取自《猎魔人》女主角希里（Ciri）的精灵语名字，意为**「燕子」**——身负上古之血、能撕裂空间瞬间跨越距离，亦寓意轻快迅捷、来去自如。

本项目是一款独立开发与维护的纯 Rust 开源远程桌面套件（`AGPL-3.0-only`），基于 Zed **GPUI** 原生 GPU 渲染框架、**Wayland Desktop Portal v2**、直连 **`libpipewire-0.3`** 多屏采集、**OpenH264 + 4K 逐像素无损双模传输**以及 **`X25519 / HKDF-SHA256 / ChaCha20-Poly1305 / Ed25519`** 双向加密认证，在提供丝滑低延迟体验的同时，将安全控制权牢牢掌握在设备主人手中。

> 🔐 **核心原则**：谁能连接、可以做什么、何时停止，始终由设备主人决定。

---

## ✨ 核心亮点

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>🖥️ 原生 GPU 极简桌面端</h3>
      基于 Zed <strong>GPUI</strong> 原生渲染（Linux Vulkan/Wayland、Windows DirectX/Win32、macOS Metal/Cocoa），支持浅色 / 深色 / 跟随系统三态主题、无边框水墨托盘常驻与 <code>--minimized</code> 开机静默自启。
    </td>
    <td width="50%" valign="top">
      <h3>⚡ 双模 4K 自适应编解码</h3>
      画面运动时自动切换低延迟 <strong>OpenH264 P 帧</strong>实时流，画面静止后瞬时收敛为 <code>exact_tiles_v1</code> 4K 逐像素无损清晰画质（0 像素误差）。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🐧 Wayland 原生多屏与键鼠独占</h3>
      直连 <code>libpipewire-0.3</code> 零 GStreamer 多屏采集，支持 XDG Desktop Portal <code>RemoteDesktop</code> v2 持久令牌自动轮换，以及 Wayland 原生快捷键独占与指针约束（单按<strong>右 Ctrl</strong> 一键释放）。
    </td>
    <td width="50%" valign="top">
      <h3>🛡️ 零信任安全与多屏隐私幕布</h3>
      9 位识别码、临时密码自动轮换 &amp; 固定密码（5 次防爆破锁定）、Ed25519 双向身份钉扎、<code>0600</code> 失败关闭策略库、实时撤销，以及多显示器全屏<strong>隐私幕布 / DPMS 息屏</strong>。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>📡 局域网直连与可控发现</h3>
      支持零服务端局域网直连（<code>TCP :21199</code>），并在「设置中心 → 网络」独立提供<strong>主动发现</strong>与<strong>被动响应</strong>开关（<code>UDP :21198</code>），关闭后本机在局域网完全隐身。
    </td>
    <td width="50%" valign="top">
      <h3>🚀 2.2 MB 零限速自研中继</h3>
      纯 Rust 单二进制 <code>zireael-relay</code> 集成会合信令、在线探测与零限速密文中继，无需数据库与外部运行库，实测中继吞吐 <strong>779 MB/s</strong>、延迟 <strong>1.9 ms p50</strong>。
    </td>
  </tr>
</table>

---

## 🎬 双模自适应媒体链路（动态示意）

<p align="center">
  <img src="res/zireael-pipeline.zh-CN.svg" width="100%" alt="飞燕双模自适应媒体与零信任传输链路">
</p>

## 📊 实测性能基准

| 指标 | 实测表现（`zireael` + `zireael-relay`） |
| :--- | :---: |
| 4K 中继吞吐（本地基准实测） | **779 MB/s** |
| 中继中位延迟（`p50`） | **1.9 ms** |
| 4K DP-1 稀疏增量端到端延迟（`p50`） | **16–22 ms** |
| 静止画面精度（`exact_tiles_v1`） | **0 像素误差（逐像素无损）** |
| 中继服务端单文件体积 | **约 2.2 MB**（零外部依赖 / 无需数据库） |

---

## 🧭 部署架构图

飞燕同时支持**零服务端局域网直连（`TCP :21199` + 可选 `UDP :21198` 局域网发现）**与**自建纯 Rust 中继服务端部署（`zireael-relay`，`TCP/UDP 21115–21117`）**。

```mermaid
flowchart LR
    subgraph ClientSide["主控端 (Linux / Windows / macOS)"]
        UI["zireael GPUI 原生客户端"]
        CLI["zireael-cli 命令行工具"]
    end

    subgraph RelayNode["自建中继服务端 (Docker / 裸机单二进制)"]
        RS["zireael-relay ~2.2 MB 纯 Rust<br/>21116 会合信令 · 21115 在线探测 · 21117 零限速中继"]
    end

    subgraph HostSide["被控端 (Wayland Portal v2 + PipeWire)"]
        HE["宿主引擎与策略守卫<br/>UA-01/UA-02 · 0600 策略库"]
        PC["多屏隐私幕布 / DPMS<br/>防空闲休眠抑制 · 锁屏"]
        PW["libpipewire-0.3 多屏采集<br/>OpenH264 + exact_tiles_v1"]
        FS["白名单 FileOnly 文件传输<br/>双向剪贴板受控同步"]
    end

    UI <-->|"局域网直连 TCP 21199<br/>X25519 + ChaCha20"| HE
    UI <-->|"会合与中继<br/>21115-21117"| RS
    CLI <-->|"无头模式 / 自动化测试"| RS
    RS <-->|"端到端密文通道<br/>中继全程不可见明文"| HE
    HE --- PC
    HE --- PW
    HE --- FS
```

## 🔐 零信任握手与安全控制时序

```mermaid
sequenceDiagram
    autonumber
    participant C as 主控端
    participant R as zireael-relay
    participant H as 被控端

    C->>R: RequestRelay (设备识别码 + 访问密钥)
    R-->>H: 中继配对 (仅透传密文流)
    C<<->>H: X25519 临时密钥协商 + Ed25519 双向身份钉扎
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

---

## 💻 跨平台支持现状

| 功能模块 | Linux (Wayland / X11) | Windows (`x86_64`) | macOS |
| :--- | :---: | :---: | :---: |
| 🖥️ 主控端（连接/渲染/键鼠/多屏/托盘/设备列表/局域网发现） | ✅ 完整支持 | ✅ MSVC 正式编译 | 🛠️ 代码已适配 |
| 📁 双向安全文件传输（主控 & `FileOnly` 被控） | ✅ 完整支持 | ✅ 已验证 | 🛠️ 代码已适配 |
| 📋 双向文本剪贴板同步 | ✅ `wl-clipboard` / `xclip` | ✅ PowerShell UTF-8 | ✅ `pbpaste` / `pbcopy` |
| 🛡️ 隐私幕布 / 防休眠 / 锁屏 / 开机自启 | ✅ 完整支持 | ✅ 已实现 | ✅ 已实现 |
| 🎥 被控端桌面画面采集与键鼠注入 | ✅ **Portal v2 + PipeWire** | ✅ **xcap + SendInput**（已实现，待真机回归） | ✅ **xcap + CGEvent**（已实现，待真机回归） |

---

## ⌨️ 常用快捷键与运行参数

| 操作 | 快捷键 / 用法 |
| :--- | :--- |
| 释放键鼠独占与指针锁定 | 单按 **`右 Ctrl`**（瞬间释放回本机桌面） |
| 展开 / 收起远控控制中心 | 顶部工具栏 **`控制中心`** 按钮 |
| 解除本地隐私幕布（快捷键模式） | **`Esc`**（或按配置输入固定密码 / 独立解锁码） |
| 托盘静默后台启动 | `zireael --minimized` |
| 开启逐帧端到端延迟遥测 | `ZR_TIMING=1 zireael` |

---

## 🚀 快速开始

### 🐧 Linux 构建与安装

```bash
# 运行全工作区 63 项单测与集成测试（warnings = deny）
cargo test --workspace

# 编译并安装到 ~/.local/bin 与系统桌面菜单 (.desktop + SVG 图标)
./scripts/install-linux.sh

# 启动飞燕桌面客户端
zireael

# 打 Linux x86_64 发行包 -> dist/zireael-linux-x86_64.tar.gz
./scripts/package-linux.sh

# 交叉编译 Windows x86_64 CLI -> dist/windows/zireael-cli.exe
./scripts/build-windows.sh
```

### 📡 自建纯 Rust 会合 + 中继服务端（`zireael-relay`）

#### 1. 共享密钥（`ZR_RELAY_KEY`）如何生成？
`ZR_RELAY_KEY` 是中继服务端的**准入共享密钥**（恒定时间校验，防止未授权设备占用中继带宽；实际会话数据由主被控两端独立端到端加密，中继全程不可见明文）。推荐使用 **32 字节（256-bit）随机 Base64 字符串**（留空则仅限可信隔离局域网开放接入）：

```bash
# 一键生成（自动选择 openssl / python3 / urandom）
./scripts/deploy-relay.sh --gen-key

# 或手动生成（Linux / macOS）
openssl rand -base64 32
# 或使用 Python（全平台）
python3 -c 'import os, base64; print(base64.b64encode(os.urandom(32)).decode())'
```

Windows PowerShell 生成：
```powershell
$b = New-Object byte[] 32; [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b); [Convert]::ToBase64String($b)
```

#### 2. 四种一键部署方式（需放行 `21115/tcp`、`21116/tcp+udp`、`21117/tcp`）

仓库提供统一一键部署脚本 [`scripts/deploy-relay.sh`](scripts/deploy-relay.sh) 与配置模板 [`deploy/relay/`](deploy/relay/)（不传 `--key` 时自动生成强随机密钥）：

```bash
# 方式 A：Docker Compose 一键部署（推荐，自动生成 deploy/relay/.env）
./scripts/deploy-relay.sh --mode docker-compose --host <服务器IP或域名>

# 方式 B：Docker 单容器一键部署
./scripts/deploy-relay.sh --mode docker-run --host <服务器IP或域名>

# 方式 C：Linux 裸机 systemd 服务一键部署（/etc/zireael/relay.env + 开机自启）
./scripts/deploy-relay.sh --mode systemd --host <服务器IP或域名>

# 方式 D：单文件直接运行（约 2.2 MB，适合开发/局域网临时联调）
./scripts/deploy-relay.sh --mode binary --host <服务器IP或域名>
```

#### 3. 常用环境变量与验证

| 环境变量 / CLI 参数 | 默认值 | 说明 |
| :--- | :---: | :--- |
| `SR_ADVERTISE_RELAY` / `--advertise-relay` | *(空)* | 外部可达中继地址 `IP或域名:21117`（NAT/公网必填） |
| `ZR_RELAY_KEY` / `--key` | *(空)* | 共享访问密钥（公网强烈建议配置 256-bit Base64） |
| `ZR_RELAY_BIND` / `--bind` | `0.0.0.0` | 监听地址 |
| `SR_RENDEZVOUS_PORT` / `--rendezvous-port` | `21116` | 会合端口（TCP+UDP；在线探测自动绑定 `N - 1`） |
| `ZR_RELAY_PORT` / `--relay-port` | `21117` | 加密中继 TCP 端口 |
| `ZR_RELAY_BUF_KIB` / `--relay-buf-kib` | `256` | 每方向双向转发缓冲大小（KiB，`16..=4096`） |

部署完成后用客户端 CLI 一键验证连通性与延迟：
```bash
zireael-cli relay-check --server <服务器IP或域名>:21116 --relay <服务器IP或域名>:21117 --key "<共享密钥>"
zireael-cli relay-bench --server <服务器IP或域名>:21116 --relay <服务器IP或域名>:21117 --key "<共享密钥>"
```

完整运维手册（防火墙、云服务器安全组、手动模板、升级与卸载）见 📖 [中继服务端完整部署与配置指南](docs/zireael/RELAY-DEPLOYMENT.zh-CN.md)。

### 📂 配置与数据目录划分（与安装目录隔离）

所有配置、密钥、设备列表与日志均按操作系统标准保存在用户数据目录（`0600` 原子写入），**不保存在程序安装目录**：
- **Linux**：`~/.local/state/zireael/`（遵循 `$XDG_STATE_HOME`）
- **Windows**：`%LOCALAPPDATA%\zireael\`
- **macOS**：`~/Library/Application Support/Zireael/`

---

## 📦 工作区架构

8-crate 纯 Rust 工作区（统一以 `ciri-*` 为包前缀，呼应 Zireael / Ciri 命名初衷；全局 `warnings = "deny"`，除极简 FFI 桥接 `ciri-wayland-grab` 外全仓 `unsafe_code = "forbid"`）：

| Crate | 分层 | 职责说明 |
| :--- | :---: | :--- |
| `crates/ciri-desktop` | 应用 (`zireael`) | 原生桌面客户端（GPUI 工作台、局域网直连/发现与中继连接、设备管理、文件传输、多屏隐私幕布、托盘常驻与浮动控制中心） |
| `crates/ciri-cli` | 应用 (`zireael-cli`) | 跨平台命令行工具（无头宿主服务、连接测试、配置导入、策略控制与端到端基准测试） |
| `crates/ciri-relay` | 服务端 (`zireael-relay`) | 纯 Rust 单文件零限速会合+中继服务端（约 2.2 MB，无需数据库） |
| `crates/ciri-access` | 核心库 | `UA-01`/`UA-02` 能力交集评估、`0600` 原子策略持久化、认证锁定与文件白名单防逃逸守卫 |
| `crates/ciri-media` | 核心库 | OpenH264 实时 P 帧 + `exact_tiles_v1` 4K 无损双模编解码与二进制线协议 |
| `crates/ciri-transport` | 核心库 | 会合客户端与 `X25519` / `HKDF-SHA256` / `ChaCha20-Poly1305` / `Ed25519` 双向钉扎加密通道 |
| `crates/ciri-platform` | 平台库 | 跨平台多屏采集（Linux `libpipewire-0.3`、Windows/macOS `xcap`）+ Linux Wayland Portal v2 会话/持久令牌/输入注入 |
| `crates/ciri-wayland-grab` | 平台 FFI | 隔离的 Wayland 快捷键独占、指针约束与右 Ctrl 即时释放桥接 |

---

## 📚 相关文档

- 📖 [产品与技术设计](docs/zireael/README.md)
- 📡 [中继服务端完整部署与配置指南](docs/zireael/RELAY-DEPLOYMENT.zh-CN.md)
- 📈 [工程进展表](docs/zireael/PROGRESS.md)
- ✅ [验收清单](docs/zireael/ACCEPTANCE-2026-12-29.zh-CN.csv)
- 🧪 [Liora UI 性能与上游 Issue 跟踪](docs/zireael/LIORA-PERF-NOTES.md)

## ⚖️ 开源许可证

本项目基于 [AGPL-3.0-only](LICENCE) 开源，由本项目独立开发与维护。
