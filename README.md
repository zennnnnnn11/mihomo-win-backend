# Clearway

**专为 Windows 11 打造的原生 Fluent 2 桌面代理客户端（Rust + GPUI + mihomo）**

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Platform: Windows 11 x64](https://img.shields.io/badge/Platform-Windows%2011%20x64-0078D4.svg)](#下载与安装)
[![Core: mihomo v1.19.36](https://img.shields.io/badge/mihomo-v1.19.36-5B5FC7.svg)](installer/artifacts.lock.json)

Clearway 使用 **Rust (Edition 2024)** 与 **GPUI 0.3.0** 原生渲染，结合权限隔离的 Windows 系统服务与内置 **mihomo v1.19.36** 内核，兼顾原生 Fluent 2 / Mica 质感、极低后台资源占用与高可靠性。

---

## 核心特性

- **原生 Windows 11 Fluent 2 体验**：支持 Mica 云母材质与浅/深色跟随，采用 Windows 原生字体栈（`Segoe UI Variable Text` + `Microsoft YaHei UI`），关闭窗口进托盘后彻底释放窗口与 D3D11 渲染资源（`Headless` 驻留），无 Electron / WebView2 运行时包袱。
- **权限隔离与强安全边界**：
  - 桌面端与 `mihomo-ctl` 仅运行在当前用户会话，持有配置、订阅凭证与 WinINet 代理恢复账本；
  - 仅后台服务 `MihomoWinService`（`Clearway Service`）以 `LocalSystem` 运行，通过双向鉴权本地命名管道（IPC v2）通信，支持物理桌面与远程桌面 / Hyper-V 增强会话；
  - 内置内核、离线 `Country.mmdb` 与 11 套 `.mrs` 规则种子均在 [artifacts.lock.json](installer/artifacts.lock.json) 中锁定 SHA-256 哈希；内核子进程受 Kill-on-Close Job Object 托管，不留僵尸进程；
  - 12 个工作区 crate 中有 11 个强制 `#![forbid(unsafe_code)]`，全部 Win32 FFI 隔离在 `crates/platform`。
- **WinINet 系统代理账本（不炸网）**：接管系统代理前自动落盘原始配置；内核停止、服务异常、客户端退出或系统注销时自动精准恢复，不覆盖用户手动修改。
- **核心逻辑穷举验证**：服务监督与回滚、WinINet 代理接管、MSI 安装事务、订阅三文件原子落盘、会话看门狗、桌面 UI/托盘投影、配置组装与退出准入等 **8 个核心模块**均由纯状态机直接驱动生产代码，并配备主机可秒级运行的穷举模型验证（见 [AGENTS.md](AGENTS.md)）。
- **开箱即用的离线安装包**：WiX v7 Burn + MSI 一键安装系统服务、内核、离线国家 IP 库与基础分流规则，支持无缝覆盖升级、修复安装，以及默认保留用户数据的安全卸载（彻底清除时保留用户自行存放的非托管文件）。

---

## 主要功能

- **概览**：内核状态控制、实时上下行速率曲线、内存监控与一键 GC 释放、路由模式切换（规则 / 全局 / 直连）、系统代理与 TUN 虚拟网卡开关、当前出口 IP 自动/手动检测（错峰并发多 HTTPS 源）。
- **节点与代理集合**：代理组与节点切换、单节点与分组延迟测速、自定义测速 URL/超时/状态码、外部代理集合（Proxy Providers）更新与健康检查。
- **配置订阅**：支持本地 YAML 导入、远程订阅 URL（定时自动刷新、失败保留上次可用配置、链接脱敏显示与替换）以及明文/Base64 节点分享链接一键导入；默认使用「提取节点」模式套用现代 `.mrs` 桌面分流底座，也可切换「保留原配置」模式。
- **配置组装（Pipeline）**：可视化查看「源配置 → 全局覆写 → 独立覆写 → 界面运行时设置 → 安全策略校验」完整链路，支持 `prepend-rules` / `append-rules` 与实时只读预览。
- **分流规则 / 连接日志 / DNS 诊断**：规则检索、实时连接与匹配规则载荷查看（含批量关闭）、内核日志过滤、内置 DNS 诊断抽屉。
- **系统集成与托盘**：开机静默自启、防火墙与 UWP 环回豁免管理、托盘快捷切换系统代理/TUN/路由模式，以及「仅退出应用」与「停止内核并退出」双退出选项。

---

## 下载与安装

- **系统要求**：64 位 Windows 11（支持 Windows 10 x64，需开启 Windows Installer 回滚功能）。
- **下载地址**：前往 [GitHub Releases](https://github.com/zennnnnnn11/clearway/releases) 下载 `Clearway-<version>-win-x64-Setup.exe` 与 `SHA256SUMS`。

### 首次运行提示与哈希校验

早期版本安装包尚未购买商业代码签名证书，首次双击时 Windows Defender SmartScreen 可能会弹出蓝色提示。请在运行前先核对文件哈希：

```powershell
Get-FileHash .\Clearway-0.1.0-win-x64-Setup.exe -Algorithm SHA256
```

确认输出与 Release 附带的 `SHA256SUMS` 完全一致后，在 SmartScreen 弹窗中点击 **「更多信息」→「仍要运行」** 即可安装。

### 卸载说明

- 在 Windows「设置 → 应用 → 已安装的应用」中选择 **Clearway** 卸载；
- 默认勾选**「保留我的配置与偏好设置」**，仅移除程序与系统服务；
- 取消勾选时，仅永久删除 Clearway 托管的配置、订阅与偏好文件，目录中用户自行存放的其他文件与子目录会原样保留。

---

## 开发与从源码构建

需要 **Rust 1.101+**（MSVC 工具链）、Visual Studio C++ Build Tools、Windows SDK，以及 Python 3.10+（仅用于 outbound 生成器一致性检查）。

### 1. 在开发机免服务预览界面

```powershell
cargo run -p mihomo-app -- --preview
```

`--preview` 使用内存隔离数据，**不会**启动 `mihomo.exe`、发现系统服务、读写真实配置或修改系统代理。

> **开发机安全原则（W-005）**：请勿在日常开发宿主机直接启动 `mihomo.exe`、运行 `#[ignore]` OS 集成测试或修改宿主机 WinINet/SCM/防火墙设置；所有实机与安装器测试请在隔离 Hyper-V 虚拟机中执行。

### 2. 运行主机安全检查门禁

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\Check-All.ps1
```

无头环境可加 `-SkipVisual` 跳过 D3D11 视觉测试。如需保存视觉测试帧 PNG，先设置 `$env:CLEARWAY_FRAME_DIR = Join-Path $PWD 'target\frames'`。

单独验证安装器特性代码：

```powershell
cargo test --locked -p mihomo-platform --features burn,msi
cargo clippy --locked -p mihomo-platform --all-targets --features burn,msi -- -D warnings
```

### 3. 构建离线安装包

需要 PowerShell 7.4+、.NET SDK 与 MSVC Build Tools：

```powershell
pwsh -NoProfile -ExecutionPolicy Bypass -File scripts\Build-Installer.ps1
```

脚本会校验 [artifacts.lock.json](installer/artifacts.lock.json) 中锁定的上游文件哈希，自动拉取 WiX 7.0.1 并在 `target\installer\release\` 生成 `.msi`、`-Setup.exe` 与 `SHA256SUMS`。可通过 `-CertThumbprint` 传入代码签名证书指纹。

---

## CLI（`mihomo-ctl`）

在已授权交互会话下运行 `mihomo-ctl.exe` 可直接以命令行或 `--json` 驱动同一套后端：

```powershell
.\mihomo-ctl.exe profile import work.yaml Work .\profile.yaml
.\mihomo-ctl.exe settings set --mixed-port 7890 --tun-mtu 1400
.\mihomo-ctl.exe core validate work.yaml
.\mihomo-ctl.exe core start work.yaml
.\mihomo-ctl.exe --json stream traffic --count 3
.\mihomo-ctl.exe core reload
.\mihomo-ctl.exe core stop
```

远程订阅与独立覆写示例：

```powershell
.\mihomo-ctl.exe profile import-url remote.yaml "$env:MIHOMO_SUBSCRIPTION_URL" --display-name Work --interval-minutes 60
.\mihomo-ctl.exe --json profile subscriptions
.\mihomo-ctl.exe profile update --due
.\mihomo-ctl.exe profile set-override work.yaml .\override.yaml
```

> 命令行参数、`profile show`、`profile compile` 与 `profile show-override` 的输出均可能包含敏感节点或订阅凭证，请妥善保管。

---

## 工作区结构与文档

| Crate | 职责 |
| --- | --- |
| [mihomo-app](crates/app) | Clearway GPUI 桌面界面、托盘生命周期、预览模式与按需遥测 |
| [mihomo-backend](crates/backend) | 桌面端与 CLI 共享后端、配置激活、监控看门狗、出口检测与代理恢复 |
| [mihomo-ctl](crates/ctl) | 命令行客户端与 JSON 输出 |
| [mihomo-service](crates/service) | SCM 系统服务、会话鉴权、内核监督与看门狗 |
| [mihomo-provision](crates/provision) | MSI 安装/升级/回滚/卸载事务助手与穷举验证模型 |
| [mihomo-contract](crates/contract) | 强类型领域模型、IPC v2 帧协议与会话状态 |
| [mihomo-platform](crates/platform) | Win32 安全封装（ACL、命名管道、WTS、Job Object、WinINet、托盘、Burn/MSI 钩子） |
| [mihomo-config](crates/config) | 配置存储、分层 YAML 编译器、桌面默认底座与安全策略 |
| [mihomo-outbound](crates/outbound) | 出站节点强类型模型、分享链接解析与 JSON/YAML 转换 |
| [mihomo-subscription](crates/subscription) | 用户态订阅拉取、元数据持久化、配置合成与定时调度 |
| [mihomo-controller](crates/controller) | mihomo 命名管道 REST / WebSocket 强类型客户端 |
| [mihomo-updater](crates/updater) | SHA-256 校验下载、原子替换与失败回滚 |

更多技术文档：

- [架构与安全边界](docs/ARCHITECTURE.md)
- [功能与工程契约](docs/REQUIREMENTS.md)
- [Windows / GPUI / 并发踩坑记录](docs/PITFALLS.md)
- [维护者与验证指南](AGENTS.md)
- [安全漏洞上报政策](SECURITY.md)

---

## 开源协议与致谢

Clearway 源码以 **[GNU General Public License v3.0](LICENSE)** 开源发布。

感谢以下优秀开源项目（完整许可声明见 [installer/licenses/THIRD-PARTY-NOTICES.txt](installer/licenses/THIRD-PARTY-NOTICES.txt)）：

- [mihomo (MetaCubeX)](https://github.com/MetaCubeX/mihomo) — 代理内核（GPL-3.0）
- [meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) — 离线 `Country.mmdb` 与 `.mrs` 分流规则集
- [Wintun](https://www.wintun.net/) — Windows TUN 虚拟网卡驱动
- [GPUI](https://www.gpui.rs/) — Rust GPU 加速桌面 UI 框架
- [Microsoft Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons) — Fluent 图标资源（MIT）
