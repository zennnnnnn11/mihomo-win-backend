# Mihomo Windows Client Backend — Architectural Contract

## 1. Mission & Scope
Build a **production-grade, pure-Rust Windows client backend** for the `mihomo` (v1.19.36+) kernel.

### Strictly OUT of Scope
- Frontend / GUI (Tauri/WinUI/etc. will consume our Rust backend crate later).
- Subscription URL fetching / share-link parsing / format conversion (profiles are provided as raw YAML documents for now).

### Strictly IN Scope (Production Quality)
1. **Privilege-Separated Windows Architecture**:
   - **Elevated Windows SCM Service** (`mihomo-service.exe`, runs as `LocalSystem` via `windows-service`):
     - Manages `mihomo.exe` lifecycle cleanly (start, stop, controlled restart, `mihomo -t` pre-flight check, crash watchdog with exponential backoff, never calls `POST /restart`).
     - Assigns `mihomo.exe` to a **Win32 Job Object** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so zero zombie cores can ever survive.
     - Exposes a **strictly secured Named Pipe RPC server** (custom SDDL ACL + caller-token/SID verification; binary allowlist / SHA256 pinning; path containment; zero LPE vectors).
     - Handles SCM `Stop`, `Shutdown`, `Preshutdown`, and `PowerEvent` (`PBT_APMSUSPEND` / `PBT_APMRESUMEAUTOMATIC`) cleanly.
     - Injects locked-down `LISTEN_NAMEDPIPE_SDDL` (or ephemeral `127.0.0.1` + strong random secret) when spawning `mihomo.exe`.
   - **Unprivileged Client Backend Library** (consumable directly by a future GUI or CLI):
     - Communicates with the elevated service over the secured Named Pipe (plus optional direct-mode supervisor for non-TUN development/testing if appropriate, keeping clean trait abstraction).
2. **Configuration & Profile Engine**:
   - Known Folders API (`SHGetKnownFolderPath` -> `FOLDERID_LocalAppData`) + Portable Mode detection (`<exe_dir>/data`).
   - Raw YAML profile storage + layered runtime config compiler (merges base profile + backend settings + optional YAML overrides).
   - Hardcoded safety guardrails against all documented mihomo pitfalls in `docs/PITFALLS.md` (regex pre-validation for `filter`/`exclude-filter` before hitting mihomo, forcing `geo-auto-update: false`, `ntp.write-to-system: false`, stripping `external-ui-url` auto-download, defaulting `find-process-mode: strict`, explicit DNS hygiene, atomic temp-file-and-replace writes, `mihomo -t` verification).
3. **Mihomo Controller Client (REST + WebSocket)**:
   - Supports both **Windows Named Pipe** and **HTTP + Bearer Secret** transports cleanly.
   - Serialized `PUT /configs?force=true` hot-reload (single-flight lock preventing mihomo's global-state race).
   - Safe `PATCH /configs` (type-safe API making partial `tun` disable footgun impossible).
   - Full core control: version, configs, proxies, groups, select/unfix, delay tests, mode switching, rules/disable, connections list/close, DNS query, cache flush (with safety guards).
   - Resilient WebSocket streams: `/traffic`, `/memory` (dropping tick #0 `inuse == 0`), `/connections` (enforcing `interval >= 100`), `/logs` — with read timeout, reconnect backoff, and clean cancellation.
4. **Windows OS Integration Layer (Official Windows Standards Only)**:
   - **WinINet System Proxy** (`InternetSetOptionW` + `INTERNET_PER_CONN_OPTION_LIST` + `SETTINGS_CHANGED` + `REFRESH`) with ownership state persistence, clean restore on shutdown/exit, and crash recovery.
   - **Power & Network Change Monitor** (`PowerRegisterSuspendResumeNotification` + `NotifyIpInterfaceChange` / `NotifyRouteChange2` with debounce) driving automated post-sleep / Wi-Fi-switch recovery (DNS flush + core health check / controlled reload).
   - **Autostart**: `HKCU\...\Run` + `StartupApproved` awareness (clean enable/disable/query).
   - **UWP / AppContainer Loopback Exemption**: `FirewallAPI.dll` (`NetworkIsolationEnumAppContainers`, `NetworkIsolationGetAppContainerConfig`, `NetworkIsolationSetAppContainerConfig`).
   - **Windows Defender Firewall**: COM `INetFwPolicy2` (idempotent add/remove/query rules for `mihomo.exe` / `allow-lan`; never brittle `netsh` CLI parsing).
   - **Single-Instance Guard**: Win32 Named Mutex (`Local\...`) with clean RAII release.
   - **Known Folders**: `SHGetKnownFolderPath` (never hardcoded `C:\Users\...`).
5. **Secure Updater (Core & Geo/MRS Assets)**:
   - Streaming HTTP download with size limits, **mandatory SHA256 digest verification**, atomic staging, backup & rollback on failure, and coordinated clean core restart.
6. **Headless CLI & Full Integration Test Harness**:
   - A CLI tool (`mihomo-ctl.exe`) exposing the backend's capabilities and an automated E2E test suite runnable inside our Hyper-V Windows 11 VM (`DESKTOP-1RDAL33`) against a real `mihomo.exe` v1.19.36 binary.

## 2. Non-Negotiable Quality Standards
- **Rust Standards**:
  - Workspace-wide strict lints: `#![deny(unsafe_op_in_unsafe_fn)]`, clippy clean with `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`.
  - **Zero `.unwrap()` / `.expect()` / `panic!()` in non-test production code**. Use explicit `thiserror` domain error enums and structured `tracing` logs.
  - Use mature, idiomatic ecosystem crates (`windows`, `windows-service`, `tokio`, `hyper` / `reqwest`, `tokio-tungstenite`, `serde`, `serde_json`, `serde_yaml_ng` or `serde_yml` / `serde-saphyr` — choose maintained crates, `sha2`, `thiserror`, `tracing`, `clap`, `fancy-regex` / `regex`, etc.) — do NOT hand-roll crypto, HTTP, WebSocket, or Windows bindings.
  - Every `unsafe` block must be minimal, encapsulated in a safe RAII wrapper (with `Drop` closing handles/COM properly), and include a `// SAFETY:` comment explaining every invariant.
- **Host Safety Rule**:
  - NEVER run OS-mutating tests or launch `mihomo.exe` on the host machine!
  - All unit tests running via plain `cargo test` must be 100% pure / isolated (tempdir, mock HTTP/pipe servers, no host registry/service/firewall/WinINet mutation).
  - All real Windows OS integration tests must be `#[ignore]` AND require `std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1")`, executed exclusively in the Hyper-V VM.
- **Zero Fluff**: Clean modular crates, crisp types, self-documenting code, concise docs. Update `docs/PITFALLS.md` and `docs/ARCHITECTURE.md` whenever real findings emerge.
