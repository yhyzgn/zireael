# 飞燕 · Zireael 中继服务端（`zireael-relay`）完整部署与配置指南

`zireael-relay` 是飞燕自研的纯 Rust 单文件会合 + 零限速中继服务端（约 **2.2 MB**，零外部依赖、无需数据库），单进程同时提供在线探测、设备会合与零限速密文中继服务。

---

## 1. 共享密钥（`ZR_RELAY_KEY`）原理与生成方式

### 1.1 共享密钥是什么？有什么用？
- **作用**：共享密钥是中继服务端的**准入凭据**（Pre-Shared Access Key）。主控端与被控端在向服务端发起中继配对时，服务端会以恒定时间比对（`verify_access_key_ct`）校验客户端携带的密钥，防止陌生人白嫖或滥用你的自建中继带宽。
- **与端到端加密的关系**：共享密钥**仅用于中继准入**，不参与端到端业务数据加密。实际桌面画面、键鼠与文件数据均由主控端与被控端通过 `X25519 + HKDF-SHA256 + ChaCha20-Poly1305 + Ed25519` 双向钉扎端到端加密，**即使拥有共享密钥，中继服务端全程也无法解密任何明文**。
- **格式说明**：本质上是任意高熵随机字符串，推荐使用 **32 字节（256-bit）随机数的标准 Base64 编码（44 个字符）**。
- **默认强制鉴权（Fail-Closed）**：`zireael-relay` 默认要求必须配置非空 `ZR_RELAY_KEY`（`--key`），未配置将直接拒绝启动；仅在受信任的隔离局域网测试时，才可显式附加 `--allow-no-key`（或 `ZR_RELAY_ALLOW_NO_KEY=true`）允许无密钥启动。

### 1.2 如何生成共享密钥

任选以下任意一种方式生成（结果类似 `RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=`）：

```bash
# 方式 1：使用仓库自带的一键脚本（推荐，自动回退 openssl / python3 / urandom）
./scripts/deploy-relay.sh --gen-key

# 方式 2：Linux / macOS 使用 OpenSSL
openssl rand -base64 32

# 方式 3：Linux / macOS 使用 /dev/urandom
head -c 32 /dev/urandom | base64

# 方式 4：跨平台 Python 3
python3 -c 'import os, base64; print(base64.b64encode(os.urandom(32)).decode())'
```

Windows PowerShell 生成方式：

```powershell
$bytes = New-Object byte[] 32
[System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
[Convert]::ToBase64String($bytes)
```

---

## 2. 端口与防火墙清单

| 端口 | 协议 | 用途 | 备注 |
| :--- | :---: | :--- | :--- |
| `21115` | TCP | 在线状态探测（`SR_RENDEZVOUS_PORT - 1`） | 自动跟随会合端口偏移 |
| `21116` | TCP + UDP | 设备注册与会合信令（Rendezvous） | **TCP 与 UDP 均需放行** |
| `21117` | TCP | 零限速加密数据中继（Relay） | 实际画面与文件密文通道 |

常见防火墙放行命令：

```bash
# Firewalld (Fedora / RHEL / CentOS / Rocky)
sudo firewall-cmd --permanent --add-port=21115/tcp --add-port=21116/tcp --add-port=21116/udp --add-port=21117/tcp
sudo firewall-cmd --reload

# UFW (Ubuntu / Debian)
sudo ufw allow 21115/tcp
sudo ufw allow 21116/tcp
sudo ufw allow 21116/udp
sudo ufw allow 21117/tcp
```

> 云服务器（阿里云 / 腾讯云 / AWS / GCP 等）还需在**安全组入站规则**中同步放行上述端口。

---

## 3. 四种部署方式（均支持一键脚本）

仓库已内置统一一键脚本 [`scripts/deploy-relay.sh`](../../scripts/deploy-relay.sh) 以及配置模板目录 [`deploy/relay/`](../../deploy/relay/)：
- [`deploy/relay/.env.example`](../../deploy/relay/.env.example)：完整环境变量模板
- [`deploy/relay/docker-compose.yml`](../../deploy/relay/docker-compose.yml)：生产级 Docker Compose 配置
- [`deploy/relay/zireael-relay.service`](../../deploy/relay/zireael-relay.service)：安全加固的 systemd 服务单元

### 方式 A：Docker Compose 一键部署（推荐）

自动生成 256-bit 随机密钥并写入 `deploy/relay/.env`（`0600` 权限），构建并后台启动：

```bash
# 自动探测本机局域网 IP + 自动生成强密钥
./scripts/deploy-relay.sh --mode docker-compose

# 指定公网域名或 IP（可省略 --key 自动生成，也可手动传入）
./scripts/deploy-relay.sh --mode docker-compose --host relay.example.com --key "<你的共享密钥>"
```

手动管理 Compose：

```bash
cp deploy/relay/.env.example deploy/relay/.env
chmod 600 deploy/relay/.env
# 编辑 deploy/relay/.env 填入 SR_ADVERTISE_RELAY 与 ZR_RELAY_KEY
docker compose -f deploy/relay/docker-compose.yml up -d --build

# 查看日志与健康状态
docker compose -f deploy/relay/docker-compose.yml ps
docker compose -f deploy/relay/docker-compose.yml logs -f

# 卸载/停止
./scripts/deploy-relay.sh --mode docker-compose --uninstall
```

### 方式 B：Docker 单容器（`docker run`）一键部署

```bash
./scripts/deploy-relay.sh --mode docker-run --host 203.0.113.10
```

或手动执行：

```bash
docker build -f deploy/relay/Dockerfile -t zireael-relay:local .
docker run -d \
  --name zireael-relay \
  --restart unless-stopped \
  -p 21115:21115/tcp \
  -p 21116:21116/tcp \
  -p 21116:21116/udp \
  -p 21117:21117/tcp \
  -e ZR_RELAY_BIND=0.0.0.0 \
  -e SR_ADVERTISE_RELAY=203.0.113.10:21117 \
  -e ZR_RELAY_KEY="<你的共享密钥>" \
  zireael-relay:local
```

### 方式 C：Linux 裸机 systemd 服务一键部署（最低资源占用 ~2.5 MB 内存）

自动编译 `zireael-relay`、创建无登录权限系统用户 `zireael`、写入 `/etc/zireael/relay.env`（`0600`）并注册开机自启 systemd 服务：

```bash
./scripts/deploy-relay.sh --mode systemd --host relay.example.com
```

日常运维命令：

```bash
sudo systemctl status zireael-relay
sudo journalctl -u zireael-relay -f
sudo systemctl restart zireael-relay

# 卸载 systemd 服务（保留 /etc/zireael/relay.env）
./scripts/deploy-relay.sh --mode systemd --uninstall
```

### 方式 D：单二进制直接运行（开发 / 临时局域网联调）

```bash
# 一键编译并在前台运行
./scripts/deploy-relay.sh --mode binary --host 10.10.0.89

# 或直接调用已安装的 zireael-relay
zireael-relay \
  --bind 0.0.0.0 \
  --rendezvous-port 21116 \
  --relay-port 21117 \
  --advertise-relay 10.10.0.89:21117 \
  --key "<你的共享密钥>"
```

---

## 4. 全部环境变量与 CLI 参数说明

所有参数均同时支持 CLI 标志与环境变量（CLI 优先级高于环境变量）：

| 环境变量 | CLI 参数 | 默认值 | 说明 |
| :--- | :--- | :---: | :--- |
| `ZR_RELAY_BIND` | `--bind` | `0.0.0.0` | 监听网卡地址 |
| `SR_RENDEZVOUS_PORT` | `--rendezvous-port` | `21116` | 会合端口（TCP+UDP）；在线探测自动使用 `N - 1`（`21115`） |
| `ZR_RELAY_PORT` | `--relay-port` | `21117` | 加密中继 TCP 端口 |
| `SR_ADVERTISE_RELAY` | `--advertise-relay` | *(空)* | 广播给客户端的外部可达 `IP/域名:端口`（**NAT/公网必填**） |
| `ZR_RELAY_KEY` | `--key` | *(必填)* | 共享访问密钥（默认强制必填，256-bit Base64） |
| `ZR_RELAY_ALLOW_NO_KEY` | `--allow-no-key` | `false` | 显式允许无密钥启动（**仅限隔离局域网测试**） |
| `SR_PEER_TTL_SECS` | `--peer-ttl-secs` | `90` | 设备注册租约有效期（秒，最小 10） |
| `SR_PENDING_RELAY_TTL_SECS` | `--pending-relay-ttl-secs` | `30` | 未配对中继会话等待超时（秒，最小 5） |
| `ZR_RELAY_BUF_KIB` | `--relay-buf-kib` | `256` | 每方向双向转发缓冲区大小（KiB，范围 `16..=4096`） |
| `SR_METRICS_INTERVAL_SECS` | `--metrics-interval-secs` | `60` | 周期性 JSON 指标日志间隔（秒，`0` 关闭） |
| — | `--healthcheck` | `false` | 探测本机三端口连通性并退出（供容器 `HEALTHCHECK` 使用） |

---

## 5. 客户端配置与部署验证

### 5.1 桌面端（`zireael`）配置
打开 **飞燕客户端 → 设置 → 网络**：
1. **ID / 会合服务器**：`<服务器IP或域名>:21116`
2. **中继服务器**：`<服务器IP或域名>:21117`
3. **共享密钥**：填入服务端部署时生成的 `ZR_RELAY_KEY`
4. 点击保存并运行「服务器诊断」。

### 5.2 命令行连通性与吞吐压测（`zireael-cli`）

```bash
# 1. 验证注册、在线探测与密文中继往返
zireael-cli relay-check \
  --server <服务器IP或域名>:21116 \
  --relay <服务器IP或域名>:21117 \
  --key "<你的共享密钥>"

# 2. 压测 4 KiB 小包延迟与 4K 1.78 MB 大帧吞吐
zireael-cli relay-bench \
  --server <服务器IP或域名>:21116 \
  --relay <服务器IP或域名>:21117 \
  --key "<你的共享密钥>" \
  --small-iters 20 --large-iters 10 --large-bytes 1780000
```

健康标准：`relay-check` 返回 `reported_online: true` 且 `register_pk_result: Some(Ok)`；局域网内 `relay-bench` 小包 `p50 < 1 ms`，4K 大帧吞吐应接近网卡线速（零人为限速）。
