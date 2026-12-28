# Engineering Pitfalls & Lessons Learned

Every confirmed pitfall (mihomo kernel, Windows OS, Rust ecosystem, or test harness) is recorded here immediately with its root cause and enforced defense.

---

## 1. Mihomo Kernel (v1.19.36) Confirmed Pitfalls

### P-001: Windows Named Pipe Controller Disables Auth + Exposes Local Privilege Escalation
- **Root Cause**: In `mihomo/hub/route/server.go`, `startPipe` forces `secret = ""` (no Bearer auth). Meanwhile `adapter/inbound/listen_windows.go` defaults SDDL to `D:PAI(A;OICI;GWGR;;;BU)(A;OICI;GWGR;;;SY)` — granting read/write to **all Builtin Users (`BU`)**. When mihomo runs elevated (Administrator/SYSTEM) for TUN, any low-privilege process can reconfigure or hijack the kernel.
- **Defense**: Always inject `LISTEN_NAMEDPIPE_SDDL` into mihomo's child environment locking access strictly to the authorized user SID + `SY` + `BA` (Administrators), and use an unpredictable per-instance pipe name (or bind `127.0.0.1:<ephemeral>` with a cryptographically random `secret`).

### P-002: `PATCH /configs` Silently Disables TUN on Partial Updates
- **Root Cause**: In `mihomo/hub/route/configs.go`, `tunSchema.Enable` is a value `bool` (not `*bool`). Patching any TUN field without `"enable": true` deserializes `enable: false` and shuts down TUN.
- **Defense**: The Rust API client must either forbid partial `tun` patches or always transmit the full `TunPatch` struct with explicit `enable`, preferring serialized `PUT /configs?force=true` for topology changes.

### P-003: `PUT /configs` Global State Race, Missing `?force=true`, and 90s UI Stall
- **Root Cause**:
  1. `PUT /configs` parses outside `executor.mux` while `temporaryUpdateGeneral` mutates global tunnel/dialer/DNS state and rolls back via `defer`. Concurrent calls corrupt live state.
  2. Without `?force=true`, `updateListeners` skips `port`, `socks-port`, `mixed-port`, `allow-lan`, `bind-address`, and LAN IP filters.
  3. If `external-ui` points to an empty directory and `external-ui-url` is set, `AutoDownloadUI` blocks `ApplyConfig` synchronously for up to 90s.
- **Defense**: Serialize all `PUT /configs` calls behind an async `tokio::sync::Mutex`; always pass `?force=true`; strip/clear `external-ui-url` auto-download in generated runtime configs.

### P-004: Unvalidated Regex in `filter` / `exclude-filter` Panics Mihomo
- **Root Cause**: `adapter/outboundgroup/groupbase.go` and `parser.go` call `regexp2.MustCompile` on user/profile regex strings. One invalid regex crashes the entire kernel process.
- **Defense**: Pre-validate regex patterns in `config-engine` AND run `mihomo -t -d <dir> -f <staged_config>` pre-flight validation before activating or hot-reloading any config.

### P-005: `POST /restart` Is Unsafe on Windows
- **Root Cause**: `hub/route/restart.go` spawns a detached child before exiting without closing controller listeners or `cache.db` (bbolt exclusive lock on Windows). This races on locks/ports and breaks parent process/Job Object supervision.
- **Defense**: Never expose or call `POST /restart`. All lifecycle restarts are executed cleanly by the supervisor (stop child → wait exit → start child).

### P-006: `POST /upgrade` and `POST /upgrade/geo` Are Unsafe
- **Root Cause**:
  1. `component/updater/update_core.go` performs zero SHA256/signature verification and lacks rollback on Windows copy failure.
  2. `component/updater/update_geo.go` closes the active mmap'd MMDB/ASN reader without synchronization while live traffic calls `LookupCode` (crash risk), and `mmdb.IPInstance()` calls `log.Fatalln` on corrupt files.
- **Defense**: Force `geo-auto-update: false` in runtime config; never invoke `/upgrade` or `/upgrade/geo` live; implement SHA256-verified download + staged atomic swap + supervised restart in our own `updater` crate.

### P-007: WebSocket Controller Quirks
- **Root Cause**:
  1. `/memory` intentionally emits `inuse: 0` on tick #0 (`hub/route/server.go:445`).
  2. `/connections?interval=0` or negative panics `time.NewTicker` (`hub/route/connections.go`).
  3. Server never runs a WS read loop (no Pong/Close handling) and leaks sockets until write failure.
- **Defense**: Drop/ignore initial `inuse == 0` sample on `/memory`; enforce `interval >= 100`ms on `/connections`; implement client-side read timeout + reconnect backoff + explicit drop cleanup.

### P-008: Windows Power/Sleep & System DNS Blind Spots
- **Root Cause**:
  1. `component/power/event_windows.go` is dead code (never imported) and mischecks `LazyProc.Call` error return. Mihomo does nothing on Windows sleep/resume.
  2. `dns/system_common.go` has an empty `ResetConnection()`, leaving system DNS stale for 5 minutes after Wi-Fi switches; `dns/system.go` falls back silently to `114.114.114.114` and `8.8.8.8`.
- **Defense**: Implement native Windows power (`PowerRegisterSuspendResumeNotification` / SCM `SERVICE_CONTROL_POWEREVENT`) and network change (`NotifyIpInterfaceChange` / `NotifyRouteChange2`) monitoring with debounce, actively triggering DNS cache flush / health verification / controlled recovery. Always emit explicit DNS servers rather than relying solely on `system`.

### P-009: Windows NTP & Process Matching Quirks
- **Root Cause**:
  1. `ntp/ntp/time_windows.go` checks `err.Error() != "The operation completed successfully."` — breaks on non-English Windows.
  2. `component/process/process_windows.go` dumps the entire OS TCP/UDP table per lookup; `find-process-mode: always` burns CPU. Also uses `LoadLibrary("iphlpapi.dll")` (DLL search-order risk when elevated).
- **Defense**: Force `ntp.write-to-system: false`; default `find-process-mode: strict`; launch `mihomo.exe` with `current_dir` set to a protected/verified directory (never an untrusted user/Downloads directory) and safe DLL search behavior (`SetDefaultDllDirectories` / protected install dir).

### P-010: `bbolt` `cache.db` Lock & Nil Panic on Timeout
- **Root Cause**: `executor.Shutdown()` does not close `cache.db`; overlapping starts hit the 1s `bbolt.Open` timeout, leaving `defaultCache.DB == nil`, after which `POST /cache/fakeip/flush` panics.
- **Defense**: Supervisor guarantees previous `mihomo.exe` process has fully exited (via handle wait + Job Object) before spawning the next instance.

### P-011 — Group delay probes can clear a fixed selection
- The [v1.19.36 group handler](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/hub/route/groups.go) clears the current choice and cached selection for selectable non-selector groups unless the query contains `keep-fixed=true`. This occurs before the probe runs.
- Require `keep_fixed` in IPC. Forward it explicitly as `keep-fixed`. Use `true` for passive measurements. Serialize probes that clear a selection with other mutations.

---

## 2. Windows Platform & Environment Pitfalls

### W-001: Never Leave Zombie `mihomo.exe` Processes
- **Defense**: Always assign the spawned `mihomo.exe` to a Win32 Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Even if the supervisor crashes or is terminated via Task Manager, Windows terminates `mihomo.exe` automatically.

### W-002: Elevated Service Local Privilege Escalation (LPE) Vectors
- **Historical Context**: Multiple Windows proxy clients suffered CVEs because an elevated `LocalSystem` service accepted arbitrary binary paths, arbitrary config paths, or unauthenticated IPC commands.
- **Defense**:
  1. Service IPC Named Pipe uses strict SDDL restricting access to `SYSTEM`, `Administrators`, and (optionally) the verified interactive user SID — never `Everyone` or unrestricted `Users` without explicit policy.
  2. Service NEVER accepts arbitrary executable paths from IPC. It launches ONLY a pinned `mihomo.exe` inside a root/admin-owned immutable directory (and/or verifies its SHA256 against a service-controlled manifest).
  3. Service validates config path containment (rejecting path traversal / symlink escapes outside the authorized runtime directory) before invoking `mihomo -t` or launching.

### W-003: WinINet System Proxy Must Use Official API + Ownership Guard
- **Root Cause**: Writing raw registry values alone does not notify browsers/WinINet; blindly disabling proxy on exit can wipe out a corporate/user manual proxy; crashing while proxy is enabled leaves users offline.
- **Defense**: Use `InternetSetOptionW` with `INTERNET_PER_CONN_OPTION_LIST` (`INTERNET_OPTION_PER_CONNECTION_OPTION`), followed by `INTERNET_OPTION_SETTINGS_CHANGED` and `INTERNET_OPTION_REFRESH`. Persist a lightweight ownership snapshot (previous proxy state + our applied proxy endpoint) so clean exit restores prior state and crash recovery only clears proxy if it still matches ours.

### W-004: PowerShell 5.1 `Microsoft.PowerShell.Security` Autoload Issue in Non-Interactive Shells
- **Observed**: On this host environment, `ConvertTo-SecureString` failed with `CouldNotAutoloadMatchingModule` for `Microsoft.PowerShell.Security`.
- **Defense**: Construct `[System.Security.SecureString]` directly via .NET (`New-Object System.Security.SecureString` + `AppendChar`) when connecting to Hyper-V PowerShell Direct from automation scripts.

### W-005: Strict Host Isolation Rule During Development & Testing
- **Constraint**: Do NOT modify the developer's host Windows environment (no host registry edits, no host services, no host firewall rules, no host UWP loopback edits, no host TUN/mihomo launches).
- **Defense**: All OS-mutating integration tests are marked `#[ignore]` AND require `MIHOMO_VM_OS_TESTS=1` (executed exclusively inside the Hyper-V VM `mihomo` / `DESKTOP-1RDAL33`).

### W-006 — Generic write grants named pipe instance creation
- Windows maps `FILE_APPEND_DATA` and `FILE_CREATE_PIPE_INSTANCE` to the same bit. An owner SID granted generic write on the service pipe can create additional server instances. See [Microsoft's named pipe access rights](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights).
- Grant the enrolled user only `FILE_READ_DATA | FILE_WRITE_DATA | SYNCHRONIZE` (`0x00100003`). Request the same explicit rights when opening the client handle. Protect the first instance and verify the server against SCM before sending any requests.
