# Clearway Agent & Maintainer Guide

Concise map and non-negotiable rules for working on `mihomo-win-backend` (Clearway for Windows 11, Rust Edition 2024, GPUI 0.3.0, mihomo v1.19.36).

Read `docs/REQUIREMENTS.md`, `docs/ARCHITECTURE.md`, and `docs/PITFALLS.md` before changing trust boundaries, IPC, WinINet, or GPUI internals.

## Non-Negotiable Rules

1. **Host Safety (`W-005`)**: On the development host, **NEVER** launch `mihomo.exe`, **NEVER** run `#[ignore]` OS/VM tests, and **NEVER** mutate host Windows settings (WinINet, SCM, firewall, startup, AppContainer). Use `--preview` and isolated fixtures on the host; run OS/installer checks only in the isolated Hyper-V guest.
2. **Zero `unsafe` Outside `mihomo-platform`**: 11 of 12 workspace crates enforce `#![forbid(unsafe_code)]`. All Win32 FFI and `unsafe` blocks live exclusively in `crates/platform` behind safe, RAII, `!Send`-where-required wrappers with one `unsafe` op per block and a `// SAFETY:` comment.
3. **Zero Lint Shortcuts**: Respect `[workspace.lints]` in `Cargo.toml` (`clippy::all = deny`, `pedantic = warn`, `unwrap_used / expect_used / panic / await_holding_lock / large_futures / unreachable_pub = deny`). Do not add `#[allow(...)]` or swallow errors with `unwrap_or_default()` / `let _ = ...` to bypass checks.
4. **Functional Core, Imperative Shell**: Keep core decision logic pure, synchronous, and exhaustively verifiable; keep async/Win32/GPUI shells thin. Avoid wildcard `_ =>` arms when matching core state enums (`CoreState`, `CoreFailure`, `State`, `ConfigSync`, `CommandError`, `ProxyOwnership`) so the compiler flags every affected projection.
5. **No Over-Defensive Bloat**: Model real user journeys and real OS failure modes cleanly. Do not invent unreachable states, speculative protocols, or shadow models detached from production code.
6. **Preserve Wire & Disk Formats**: Keep IPC v2 (`crates/contract/src/ipc/mod.rs`) and on-disk profile/subscription/preference/proxy-journal JSON schemas backwards-compatible unless an explicit version bump is approved.

## Exhaustively Verified Cores

Every core brain directly drives production code and is backed by an exhaustive verifier (runs on host in < 2 s):

| Core | Pure FSM / Projection | Exhaustive Verifier |
| --- | --- | --- |
| Service supervision, TUN recovery & update install | `crates/service/src/supervisor/machine.rs`, `watchdog.rs`, `tun.rs` | `crates/service/src/supervisor/model.rs` (BFS: 4,514 states, 604,752 transitions; reverse-BFS zero-wedge & bounded-intervention proof) |
| WinINet proxy ownership & rollback | `crates/platform/src/proxy/machine.rs` | `crates/platform/src/proxy/model.rs` (BFS: 124,410 states, 742,199 transitions; explicitly tracks 2,029 WinINet TOCTOU races) |
| MSI provisioning & rollback | `crates/provision/src/machine.rs` | `crates/provision/src/model.rs` (BFS: 306 states, 792 transitions; reverse-BFS zero-wedge proof) |
| Subscription 3-file persistence & recovery | `crates/backend/src/subscriptions/machine.rs` | `crates/backend/src/subscriptions/model.rs` (BFS: 69,947 states, 265,431 transitions; reverse-BFS crash & concurrency proof) |
| Session watchdog coordination | `crates/backend/src/monitor/machine.rs` | `crates/backend/src/monitor/model.rs` (BFS: 276 states, 2,297 transitions; reverse-BFS liveness proof) |
| Desktop UI & tray projection | `crates/app/src/bridge.rs`, `model.rs`, `desktop.rs`, `pages.rs`, `pages/profiles.rs` | `crates/app/src/pages/projection_tests.rs` (2,612,736 Cartesian combinations) |
| Pipeline editor, status & mode gate | `crates/app/src/pipeline.rs`, `pages/pipeline.rs` | `crates/app/src/pipeline/model.rs` (BFS and reverse recovery, 29 states, 725 transitions), `pages/projection_tests.rs` (2,016 Pipeline + 16,128 mode-admission combinations) |
| Desktop exit & command admission | `crates/app/src/bridge/exit.rs` | `crates/app/src/bridge/exit/model.rs` (BFS: 14 states, 74 transitions, reverse-BFS recovery) |

## Change Navigation Map

| If you are changing... | Start with these files |
| --- | --- |
| Core lifecycle, retries, update rollback | `crates/service/src/supervisor/machine.rs`, `watchdog.rs`, `update.rs`, `supervisor.rs`, `model.rs` |
| IPC v2 requests, responses, streams | `crates/contract/src/ipc/mod.rs`, `frame.rs`, `session.rs`, `crates/service/src/ipc_server.rs`, `crates/backend/src/rpc.rs` |
| Profile compilation, desktop base, policy | `crates/config/src/compiler.rs`, `yaml.rs`, `policy.rs`, `desktop.yaml`, `store.rs` |
| Outbound node models & share links | `crates/outbound/tools/generate.py` (`--check` required!), `crates/outbound/src/share/` |
| Subscriptions, scheduling, recovery | `crates/subscription/src/`, `crates/backend/src/subscriptions.rs`, `subscriptions/machine.rs`, `subscriptions/store.rs`, `subscriptions/model.rs` |
| Session watchdog & power recovery | `crates/backend/src/monitor.rs`, `monitor/machine.rs`, `monitor/model.rs` |
| WinINet proxy takeover & recovery | `crates/platform/src/proxy/machine.rs`, `proxy.rs`, `proxy/bypass.rs`, `proxy/wininet.rs`, `proxy/model.rs` |
| Desktop state, tray, commands | `crates/app/src/bridge.rs`, `bridge/live.rs`, `bridge/library.rs`, `bridge/worker.rs`, `desktop.rs`, `model.rs`, `shell.rs` |
| Desktop pages & GPUI widgets | `crates/app/src/pages.rs`, `pages/*.rs`, `components.rs`, `fields.rs`, `text_field.rs`, `visual_tests.rs` |
| Tray Win32 icon & popup menu | `crates/platform/src/tray.rs`, `tray/menu.rs` (keep business comparisons in `crates/app/src/desktop.rs`) |
| Offline MSI / Burn installer | `installer/artifacts.lock.json`, `installer/package/*.wxs`, `installer/bundle/*.wxs`, `crates/provision/src/machine.rs`, `crates/provision/src/transaction.rs`, `crates/provision/src/model.rs`, `scripts/Build-Installer.ps1` |

## Verification

Run the complete host-safe gate suite with one command (works in Windows PowerShell 5.1 and PowerShell 7+):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\Check-All.ps1
```

Skip the D3D11 visual suite only in headless/non-interactive environments (`-SkipVisual`).

Build the offline installer (requires PowerShell 7.4+, .NET SDK, MSVC Build Tools):

```powershell
pwsh -NoProfile -ExecutionPolicy Bypass -File scripts\Build-Installer.ps1
```
