# Clearway

面向 Windows 11 的原生 Fluent 2 桌面代理客户端。

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Platform: Windows 11 x64](https://img.shields.io/badge/Platform-Windows%2011%20x64-0078D4.svg)](https://github.com/zennnnnnn11/clearway/releases)
[![Core: mihomo v1.19.36](https://img.shields.io/badge/mihomo-v1.19.36-5B5FC7.svg)](installer/artifacts.lock.json)

## 界面预览

| 概览（浅色） | 概览（深色） |
| --- | --- |
| ![Overview Light](docs/images/overview-light.png) | ![Overview Dark](docs/images/overview-dark.png) |

| 线路节点 | 连接日志 |
| --- | --- |
| ![Proxies](docs/images/proxies.png) | ![Activity](docs/images/activity.png) |

## 技术栈

| 层级 | 选型 |
| --- | --- |
| **语言** | Rust (Edition 2024)，11/12 crate 禁用 `unsafe`，Win32 FFI 隔离在 `crates/platform` |
| **桌面 UI** | [GPUI](https://www.gpui.rs/) 0.3.0 (D3D11 原生渲染)，Windows 11 Fluent 2 / Mica，关窗进托盘释放窗口与渲染资源 |
| **代理内核** | [mihomo](https://github.com/MetaCubeX/mihomo) v1.19.36 + [Wintun](https://www.wintun.net/) + 离线 `Country.mmdb` 与 `.mrs` 规则集（SHA-256 锁定） |
| **权限与通信** | `LocalSystem` 独立系统服务（SCM）+ 双向鉴权命名管道（IPC v2）+ WinINet 系统代理账本自动恢复 |
| **可靠性验证** | 8 套直接驱动生产代码的状态机与 UI 组合穷举验证（BFS / 逆向可达性证明） |
| **安装与分发** | WiX Toolset v7 (Burn + MSI) + 纯 Rust 安装事务助手，离线一键安装/升级/安全卸载 |

## 快速开始

- **下载安装包**：前往 [Releases](https://github.com/zennnnnnn11/clearway/releases) 获取 `Clearway-<version>-win-x64-Setup.exe` 与 `SHA256SUMS`。
- **本地免服务预览**：`cargo run -p mihomo-app -- --preview`
- **运行检查 / 构建安装包**：`scripts\Check-All.ps1` · `scripts\Build-Installer.ps1`
- **技术文档**：[架构与安全边界](docs/ARCHITECTURE.md) · [契约](docs/REQUIREMENTS.md) · [踩坑记录](docs/PITFALLS.md) · [安全政策](SECURITY.md)

## 开源协议

基于 [GNU GPL v3.0](LICENSE) 开源；第三方组件许可见 [THIRD-PARTY-NOTICES.txt](installer/licenses/THIRD-PARTY-NOTICES.txt)。
