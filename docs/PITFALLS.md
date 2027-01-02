# Engineering Pitfalls & Lessons Learned

Every confirmed pitfall (mihomo kernel, Windows OS, Rust ecosystem, or test harness) is recorded here immediately with its root cause and enforced defense.

---

## 1. Mihomo Kernel (v1.19.36) Confirmed Pitfalls

### P-001: Windows Named Pipe Controller Disables Auth + Exposes Local Privilege Escalation
- **Root Cause**: In `mihomo/hub/route/server.go`, `startPipe` forces `secret = ""` (no Bearer auth). Meanwhile `adapter/inbound/listen_windows.go` defaults SDDL to `D:PAI(A;OICI;GWGR;;;BU)(A;OICI;GWGR;;;SY)` — granting read/write to **all Builtin Users (`BU`)**. When mihomo runs elevated (Administrator/SYSTEM) for TUN, any low-privilege process can reconfigure or hijack the kernel.
- **Defense**: Inject `LISTEN_NAMEDPIPE_SDDL=D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)` into the child environment and use an unpredictable per-launch name. Only the service pipe grants access to the enrolled user SID. Verify the controller PID against the held child before dispatch.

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
- Both [groups](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/adapter/outboundgroup/groupbase.go) and [providers](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/adapter/provider/provider.go) split both filter fields at backticks. A whole string can compile even when its individual parts fail. Validate each part separately. [Regex rules](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/rules/common/base.go) can contain commas, including in counted repetitions. Only the last field names the target.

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
  3. The [log handler](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/hub/route/server.go#L482-L570) waits for matching events and has no WebSocket read loop. Reconnecting every 10 s during normal silence can leave a handler and subscription behind for each abandoned connection until a write fails.
- Drop the first zero `/memory` sample and enforce `interval >= 100` ms on `/connections`. Apply `Timeouts.idle` only to periodic streams. Default `Timeouts.log_idle` to `None` so a quiet `/logs` socket stays connected. EOF and transport failures still trigger bounded backoff. Dropping the final receiver cancels pending reads, including indefinite log reads.

### P-008: Windows Power/Sleep & System DNS Blind Spots
- **Root Cause**:
  1. `component/power/event_windows.go` is dead code (never imported) and mischecks `LazyProc.Call` error return. Mihomo does nothing on Windows sleep/resume.
  2. `dns/system_common.go` has an empty `ResetConnection()`, leaving system DNS stale for 5 minutes after Wi-Fi switches; `dns/system.go` falls back silently to `114.114.114.114` and `8.8.8.8`.
- Monitor Windows power (`PowerRegisterSuspendResumeNotification` / SCM `SERVICE_CONTROL_POWEREVENT`) and network changes (`NotifyIpInterfaceChange` / `NotifyRouteChange2`). Debounce notifications before DNS flush, health verification and controlled recovery.
- An IP-only check excludes valid [encrypted and port-qualified upstreams](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/config/config.go#L1205-L1311). Preserve explicit upstreams and their routing fragments. Reject empty lists, whitespace, control characters and any `system` or `system://` entries, including in mixed lists. The core exempts system resolvers from its [bootstrap IP-host check](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/config/config.go#L1469-L1489).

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

### P-012 — Delay timeouts have different integer widths
- The [single-proxy handler](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/hub/route/proxies.go) parses milliseconds as signed 16-bit integers. The [group handler](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/hub/route/groups.go) accepts signed 32-bit values. Both use `expected` for the status range.
- Reject zero and out-of-range durations before connecting. Treat a missing or zero proxy delay as unavailable. A probe can also return HTTP 503 with different error bodies or 504 on timeout. Preserve the HTTP status without decoding an error body as a measurement.

### P-013 — Case folding in option decoding
- Mihomo's [structure decoder](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/common/structure/structure.go) falls back to case-insensitive matching and can replace underscores with hyphens. A policy that checks only literal lowercase spelling can miss a provider path, private key or filter.
- Resolve YAML merges before checking option names. Reject ambiguous provider field spellings and check normalized names for nested file options and regexes. Restrict filesystem access separately through protected directories and service policy.

### P-014 — Rule patch success does not prove every index was applied
- The [rules handler](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/hub/route/rules.go) reports disabled state under `extra.disabled` and accepts a JSON object mapping index strings to booleans. It silently skips out-of-range indexes and still returns 204.
- Reject duplicate changes before serialization. The service must bind indexes to the current rules snapshot and serialize mutations against reload.

### P-015 — Small YAML templates can expand beyond the input limit
- An alias can duplicate a tree or a large scalar many times. Checking input bytes or counting alias tokens alone does not bound allocations. Even a merge that contributes no new fields can consume resources.
- Register only completed anchors and charge each subtree before copying it. Limit expansion to 200,000 nodes, 8 MiB of scalar and key data, and 32 levels at the destination. Charge discarded entries too. Reject explicit duplicates and unresolved or recursive references. Resolve [merge precedence](https://yaml.org/type/merge.html) once in Rust, strip top-level template helpers, then validate the materialized fields and emit at most 8 MiB of plain YAML.

### P-016 — YAML tags and Mihomo option maps resolve keys differently
- The pinned [v1.19.36 YAML wrapper](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/common/yaml/yaml.go) uses [go.yaml.in/yaml/v3 v3.0.5](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/go.mod). The [decoder](https://raw.githubusercontent.com/yaml/go-yaml/v3.0.5/decode.go) rejects duplicate keys and looks up struct tags literally. Unknown fields normally pass unnoticed. For example, `Enable` can coexist with `enable` in the YAML without overriding the [RawTun](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/config/config.go) field.
- [structure.Decode](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/common/structure/structure.go) tries exact keys first, then searches the map with [strings.EqualFold](https://pkg.go.dev/strings#EqualFold). Multiple fallback matches are ambiguous. The [proxy parser](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/adapter/parser.go) also enables underscore replacement after selecting the exact `type`. The [group](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/adapter/outboundgroup/parser.go), [proxy-provider](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/adapter/provider/parser.go) and [rule-provider](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/rules/provider/parse.go) decoders omit that replacer.
- Check option names after expansion and merging. Reject shadow spellings of policy fields even where today's core would ignore them. In particular, a shadow of `behavior` or `payload` can hide classical rule regexes from exact lookup. Keep map identifiers, domain keys and protocol-specific spelling intact. Only actual WireGuard nodes, including inline provider payload nodes, qualify for the inline private-key exception.

### P-017 — Provider catalogs include generated groups
- Mihomo [wraps group members](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/adapter/outboundgroup/parser.go) in a `Compatible` provider. Its [update method](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/adapter/provider/provider.go) returns success without fetching anything. [Zashboard](https://github.com/Zephyruso/zashboard/blob/main/src/assembly/driver/clash.ts) excludes compatible providers and the name `default`. Clearway filters by vehicle type alone, retaining declared providers and their source types.
- The [provider handlers](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/hub/route/provider.go) look up the map key. Use that key for the sorted catalog and for authorization immediately before each action. A whole-provider health check uses provider settings and returns HTTP 204. Never expect a latency map or forward proxy delay overrides on this route.
- [Subscription counters](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/adapter/provider/subscription_info.go) are signed Go fields with capitalized names. Drop negative usage hints without losing the provider. These counters are independent of the profile download's subscription headers.
- Real Mihomo v1.19.36 `/providers/rules` serializes `format` as Go enum strings (`YamlRule`, `TextRule`, `MrsRule`) rather than lowercase extensions, and may report `ruleCount: 0` / empty `updatedAt` right after startup until the initial async HTTP fetch finishes or an explicit `PUT /providers/rules/{name}` runs. Normalize `YamlRule`/`TextRule`/`MrsRule` to concise display labels (`YAML`/`TEXT`/`MRS`) in the UI.

### P-018 — Core GC is conditional on the debug router
- The [hub](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/hub/hub.go) selects debug routing from the configured log level at startup. Live Win11 VM testing against `mihomo.exe v1.19.36` confirmed that hot-reloading (`PUT /configs?force=true`) to `log-level: debug` does not remount `/debug/gc`; a core restart under debug logging is required. The [router](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/hub/route/server.go) mounts `PUT /debug/gc` alongside profiling handlers only in that mode. A successful call to `debug.FreeOSMemory()` has an empty body. Map a missing GC route to `core_gc_unavailable`. Never enable logging, expose a profiler or restart the child to satisfy a GC request.

### P-019 — Probe duration and transport deadlines are different budgets
- A 30,000 ms probe can exhaust a 30 s RPC before the core replies. Include catalog authorization and controller overhead in the actor budget, then allow time for dispatch and the response frame. Keep the ordinary frame limits and rate limit probes even when the REST verb is GET.
- Check URL length, control characters and the raw authority before parsing. A parser can silently remove whitespace or empty user information. The authenticated caller can supply only URL and duration. The expected status remains service-owned.

### P-020 — TUN DNS interception has two separate controls

The [TUN parser](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/listener/sing_tun/server.go#L277-L308) strips the scheme and expands `any`. The [TCP and UDP handlers](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/listener/sing_tun/dns.go) consult one address list. A wildcard covers both protocols. Preserve custom targets and add `any:53` only when needed. On Windows, the pinned [sing-tun default](https://github.com/MetaCubeX/sing-tun/blob/v0.4.30/tun.go#L141-L149) selects DNS hijacking only with `auto-route`. The [Windows filtering rules](https://github.com/MetaCubeX/sing-tun/blob/v0.4.30/tun_windows.go#L184-L376) also require `strict-route` to restrict DNS across other interfaces.

### P-021 — A global setting can still lose to a nested default

[parseSniffer](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/config/config.go#L1777-L1838) prefers per-protocol `override-destination` and uppercases protocol names. When GUI sniffing is enabled, remove those nested flags and match existing protocol entries case-insensitively. Adding `TLS` next to `tls` creates two candidates for one Go map slot.

### P-022 — The implicit global selector and HTTP fallback

[parseProxies](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/config/config.go#L882-L1001) puts `DIRECT` first in the implicit `GLOBAL` group. Define `GLOBAL` explicitly with the primary selector (`节点选择`, starting on `自动测速`) first so Global mode does not default to `DIRECT`. The [HTTP vehicle](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/component/resource/vehicle.go#L138-L162) forwards the requested proxy, but the [HTTP transport](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/component/http/http.go#L77-L86) can fall back to the ordinary dialer if the internal tunnel handoff itself fails. Do not promise a network kill switch.

Omitting a provider proxy leaves [the internal connection](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/listener/inner/tcp.go#L30-L39) subject to [ordinary routing](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/tunnel/tunnel.go#L324-L418), including the global selector. Use `proxy: DIRECT` for desktop rule refreshes so they can run when all nodes are down.

### P-023 — Group order can change after a node selection

[`GET /group`](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/hub/route/groups.go#L31-L41) builds its array by iterating the [`tunnel.Proxies()` map](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/tunnel/tunnel.go#L219-L221). A refresh after a selection can move the same group to a different index, shuffling the cards and resetting an index-keyed node list.

Sort only the outer array in the controller. Put selectors first, other groups next and `GLOBAL` last, breaking ties by exact name. Preserve each group's `all` order. Key the node list by group name, sort and filter so inserting another group preserves the scroll position.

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
- Grant the enrolled user only `FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE` (`0x00100083`). On Windows 11 build 26300 a medium-integrity `CreateFileW` open requesting `0x00100003` fails with access denied unless the DACL also grants `FILE_READ_ATTRIBUTES`. Elevated tests mask this through the Administrators ACE. Request the same explicit rights when opening the client handle. Protect the first instance and verify the server against SCM before sending any requests.

### W-007 — Pipe client access and Tokio handle transfer
- Tokio's [client options](https://docs.rs/tokio/latest/tokio/net/windows/named_pipe/struct.ClientOptions.html) expose generic access switches. Use `CreateFileW` for the precise W-006 mask, identification SQOS and overlapped I/O. Transfer the fresh handle to `NamedPipeClient::from_raw_handle` once. Tokio owns it even if I/O registration fails.
- Keep the listener open while creating a replacement. The first-instance flag applies only to the initial bind.
- Compare the entire [HRESULT_FROM_WIN32](https://learn.microsoft.com/en-us/windows/win32/api/winerror/nf-winerror-hresult_from_win32) value. The low word alone can match an error from another facility. Retry service connection only for `ERROR_PIPE_BUSY`. A starting child controller may also return `ERROR_FILE_NOT_FOUND` before it creates the pipe.
- [GetTokenInformation](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-gettokeninformation) warns against accepting an identification-level token solely because `TokenIsAppContainer` is zero. Check the container SID too. After reverting, inspect the pipe client's primary token and require it to pass the same checks and match the request identity. The PID alone never authorizes a request.

### W-008 — Startup attributes borrow their values
- [UpdateProcThreadAttribute](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute) borrows its arrays through attribute-list deletion. Keep both arrays and handles alive, delete the list, then free its aligned backing buffer. The inheritance allowlist requires inheritable entries and `bInheritHandles=TRUE`. The job belongs exclusively in the job list.
- An ordinary exit code can equal `STILL_ACTIVE` (259). Wait for the process handle to signal before querying the code. Check the job's active-process count separately before reusing the cache.

### W-009 — WinINet query and set use different flags
- [Per-connection options](https://learn.microsoft.com/en-us/windows/win32/api/wininet/ns-wininet-internet_per_conn_optionw) use `FLAGS_UI` for queries with legacy `FLAGS` fallback. The bindings expose the former as a raw DWORD. Use `FLAGS` for writes. Free each returned string with `GlobalFree` and preserve null versus empty strings.
- A failed notification can follow a successful write. Compare all four fields before rollback. An outside change observed before the first write belongs to the other writer even when its value equals our intended settings.

### W-010 — Network isolation has two allocation contracts
- Release enumerated containers with `NetworkIsolationFreeAppContainers`. The [configuration array](https://learn.microsoft.com/en-us/windows/win32/api/networkisolation/nf-networkisolation-networkisolationgetappcontainerconfig) requires `HeapFree` on each SID followed by the array on the process heap. String SID conversion uses `LocalFree`. Keep original entries alive through the replacement call to preserve unrelated exemptions.

### W-011 — Callback cancellation and COM are API-specific
- In `windows` 0.62.2 the default `HPOWERNOTIFY` free operation calls `UnregisterPowerSettingNotification`. A suspend/resume registration needs `PowerUnregisterSuspendResumeNotification`. [CancelMibChangeNotify2](https://learn.microsoft.com/en-us/windows/win32/api/netioapi/nf-netioapi-cancelmibchangenotify2) can wait on callbacks. Cancel outside callbacks and without holding the callback-state lock.
- Balance both `S_OK` and `S_FALSE` from [CoInitializeEx](https://learn.microsoft.com/en-us/windows/win32/api/combaseapi/nf-combaseapi-coinitializeex) on the initializing thread. `RPC_E_CHANGED_MODE` leaves the existing apartment's lifetime with its original owner. Drop rule interfaces before uninitializing COM.

### W-012 — Missing MSVC runtime on a clean Windows 11 VM
- On `DESKTOP-1RDAL33` the dynamically linked test executable exited before the harness started. The loader returned `0xC0000135` (`STATUS_DLL_NOT_FOUND`, signed exit code `-1073741515`) because `vcruntime140.dll` was missing.
- [Workspace Cargo configuration](../.cargo/config.toml) enables [static CRT linkage](https://doc.rust-lang.org/reference/linkage.html#static-and-dynamic-c-runtimes) for x64 and ARM64 MSVC targets. Build from the workspace and check the executable with `dumpbin /dependents` before copying it to a clean VM. An import of `VCRUNTIME140*.dll` indicates that the runtime dependency remains.

### W-013 — ProgramData grants metadata writes on the ancestor
- The Windows 11 VM reported `BUILTIN\Users:(CI)(WD,AD,WEA,WA)` on `C:\ProgramData`. Rejecting every metadata write on the directory chain blocked access to an existing administrator-owned child. These [file access rights](https://learn.microsoft.com/en-us/windows/win32/fileio/file-access-rights-constants) allow sibling creation and writes to the ancestor's own attributes.
- For untrusted trustees on ancestors, reject `GENERIC_ALL`, `GENERIC_WRITE`, `DELETE`, `WRITE_DAC`, `WRITE_OWNER` and `FILE_DELETE_CHILD`. Keep `FILE_WRITE_ATTRIBUTES` and `FILE_WRITE_EA` forbidden on the pinned directory, binary and inbox candidate. Protect the child's DACL against inherited writes. Continue checking owners, reparse points, volume and final handle paths. The VM regression creates a protected child under `FOLDERID_ProgramData` and exercises both pinning and inbox opening.

### W-014 — Remote administration can run in Session 0
- PowerShell Direct ran the VM pipe test as the enrolled user in Session 0. WinRM and OpenSSH can do the same. The previous unconditional zero-session rejection denied the authenticated harness.
- [Physical console attachment](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-wtsgetactiveconsolesessionid) can identify an empty `WTSConnected` session while [Enhanced Session](https://learn.microsoft.com/en-us/windows-server/virtualization/hyper-v/enhanced-session-mode) uses RDP. Check the authenticated token session for `WTSActive` and the enrolled primary token owner. Disconnect must cause transport loss for an authenticated owner because an explicit AccessDenied permanently rejects the lifecycle subscription. Treat zero and `0xFFFF_FFFF` as unavailable and deny the request. Only an explicit headless policy or the isolated harness may select `SessionPolicy::Exact(0)`. Never derive service policy from client input or fall back to Session 0 on lookup failure.
- Both policies require the same impersonation and primary-token checks, enrolled SID and bound logon SID. An exact session ID grants no exemption from integrity, anonymous-token or AppContainer restrictions.

### W-015 — SCM stop controls and service arguments
- The pinned `windows-service` 0.8.1 bindings mark `SHUTDOWN` and `PRESHUTDOWN` acceptance as mutually exclusive. The handler also releases its callback context after Stop, Shutdown or Preshutdown. Advertise preshutdown for early notice, map all three to the same terminal path and send Stop only once when uninstalling. Report `StopPending` checkpoints while the supervisor drains.
- `define_windows_service!` receives the SCM start arguments. The installed `--policy` argument belongs to the executable command line. Capture that path before entering the dispatcher. A caller starting the service cannot substitute an alternate policy via start parameters.

### W-016 — A listening pipe consumes an instance
- The listener normally creates the replacement before returning the accepted server. With seven clients and one pending pipe, the eighth accept cannot allocate a ninth instance. Hand out the last server without allocating another. Keep handles in the task set until joined and replenish the listener as soon as one slot is released. This preserves ownership of the name through saturation.

### W-017 — Rollback needs a second job drain
- A failed version probe can leave a replacement process running with the executable and MMDB files mapped. Terminate and wait for the child and empty job again before restoring the backup. Keep the recovery copy if that wait fails. A failed pin write also triggers rollback. Do not cancel an in-flight swap when its RPC connection closes.
- An archive digest cannot be used as the executable pin. Verify the complete compressed stream, check the local and central member names and cap actual expanded bytes. Hash the extracted file separately. The ZIP reader indexes by name, so checking the final index length alone can miss duplicate names. Check the one-entry archive footer before building the index.

### W-018 — A CLI invocation cannot retain a pipe capability
- The service reads each control frame with a five-second deadline. A GUI can outlive many control pipes, and two CLI commands never share a pipe. The numeric UWP ID is valid only for one connection's most recent enumeration. The backend checks the enumeration epoch under the single-flight lock. The CLI accepts the exact package SID and enumerates again before setting the exemption.
- Discard an interrupted exchange. The service may have already committed a request whose reply was lost. Surface the uncertain outcome to the caller and reconcile status before another mutation.

### W-019 — The lifetime of a command differs from proxy ownership
- Dropping a manager after a successful CLI enable would immediately undo the change. Hand the verified transaction to the next journal reader. Serialize journal readers and writers across processes. A running monitor or explicit shutdown still restores the saved snapshot. A one-shot CLI cannot observe a later crash after it exits.
- A settings edit can precede a reload by hours. Point the proxy only at the confirmed effective port, even when a new runtime port is already saved. During replacement, journal both possible owned endpoints until read-back succeeds. Restore the original snapshot if the operation fails. Stop managing the connection if another writer changes it.

### W-020 — Same-directory replacement and inbox ownership
- Windows may choose Administrators as the owner of a newly created file under an elevated token. A service candidate must belong to the enrolled user. Also, directory create-file access alone cannot replace a previous candidate. Supply the owner and protected DACL at creation, then sync and rename the exclusive handle. Grant read and delete on the user's leaf. Keep delete-child forbidden on the directory. The service still opens the single-link candidate without write or delete sharing.
- Windows tempfile persistence clears the temporary file attribute by path, which needs attribute-write access. On Windows 11 build 26300, even a full-path rename reopens the target directory with `SYNCHRONIZE` and fails with error 5 on the create-only inbox. Use [FileRenameInformation](https://learn.microsoft.com/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information) with a null root and just the validated leaf. This preserves atomic replacement and the exact directory grant. The profile store and backend preferences continue to use ordinary atomic writes inside the user directory.

### W-021 — Stream connection notices can evict a sample
- The duplex reconnect test exposed a race when a server sent one sample and closed immediately. A disconnect notification in the same one-slot channel replaced the unread sample. Reserve snapshot channels for measurements. Send connection notices on the ordered lifecycle feed and cancel the whole stream task, including connect and backoff, when the receiver closes.

### W-022 — Session 0 desktop access, batch logon and remote cleanup
- In the Windows 11 guest, PowerShell Direct started `probe.exe` through `Process.Start` with alternate credentials. The process exited before `main` with `0xC0000142` (`STATUS_DLL_INIT_FAILED`). [CreateProcessWithLogonW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-createprocesswithlogonw) can inherit the caller's noninteractive window station and desktop. Their DACLs can exclude the new logon SID, preventing USER32 initialization. This failure provides no evidence about pipe or file ACLs.
- The [guest launcher](../crates/backend/tests/m5_e2e_vm/probe.ps1) requests a limited Task Scheduler password logon. Windows can provide a [separate noninteractive window station and desktop](https://learn.microsoft.com/en-us/windows/win32/winstation/window-station-and-desktop-creation) for that batch logon. Leave the caller's desktop ACLs intact. Pass the password directly to the registration API and delete the on-demand task in `finally`.
- On the Windows 11 Pro guest, `ITaskFolder::RegisterTaskDefinition` with `TASK_LOGON_PASSWORD` did **not** grant `SeBatchLogonRight`. The guest's `secedit /export` showed no assignment to Users or the new SID. The asynchronous batch logon failed with [Security Event 4625](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/event-4625), logon type 4, status `0xC000015B` (`STATUS_LOGON_TYPE_NOT_GRANTED`). The task stayed Ready with `LastTaskResult = 0x41303` ([`SCHED_S_TASK_HAS_NOT_RUN`](https://learn.microsoft.com/en-us/windows/win32/taskschd/task-scheduler-error-and-success-constants)). If this persists, check the event for that account and any explicit batch-logon deny.
- The [guest-only LSA helper](../crates/backend/tests/m5_e2e_vm/BatchLogon.cs) calls [`LsaAddAccountRights`](https://learn.microsoft.com/en-us/windows/win32/api/ntsecapi/nf-ntsecapi-lsaaddaccountrights) with just `SeBatchLogonRight` and the temporary user's binary SID. Check the child token for Users and the [batch SID](https://learn.microsoft.com/en-us/windows/win32/secauthz/well-known-sids) `S-1-5-3`, excluding Administrators. Require a zero exit code and `M6_PROBE_PASSED`.
- Deleting a local account can leave its SID in LSA policy. Both `finally` and the Rust cleanup guard use [`LsaRemoveAccountRights`](https://learn.microsoft.com/en-us/windows/win32/api/ntsecapi/nf-ntsecapi-lsaremoveaccountrights) with `AllRights = false` and verify that the right is gone **before** `Remove-LocalUser`. A failed revoke leaves the account available for cleanup retry.
- Windows PowerShell 5.1 remoting with `$ErrorActionPreference = 'Stop'` turned inherited stderr into a terminating `NativeCommandError` before Rust could run `Drop`. The harness captures both child streams separately. The [runner](../scripts/Invoke-M5Vm.ps1) uses `Continue` only for the native harness, forwards diagnostics as text and checks `$LASTEXITCODE` after the process exits.

### W-023 — Windows 11 AppContainer enumeration retains private memory
- On the Windows 11 Pro guest, 100 `uwp list` requests grew the service's private memory by 13.89 MB. A standalone C# control enumerated 95 containers 100 times through `FirewallAPI.dll`. Both [NetworkIsolationEnumAppContainers](https://learn.microsoft.com/en-us/windows/win32/api/netfw/nf-netfw-networkisolationenumappcontainers) and [NetworkIsolationFreeAppContainers](https://learn.microsoft.com/en-us/windows/win32/api/netfw/nf-netfw-networkisolationfreeappcontainers) returned success each time, yet the process retained 13.39 MB (about 134 KB per call). The configuration-only control grew by 0.19 MB.
- Clearway requests the list when the loopback drawer opens. Entering Preferences and filtering the cached rows require no enumeration. Keep the documented free call. Run both enumeration and the entire exemption change in a [one-shot worker](../crates/service/src/ipc_server/uwp.rs). A set re-enumerates to reject stale SIDs. Process exit reclaims the worker's private allocations. Never fall back to enumeration in the daemon.
- The service locks its protected executable and launches it in a private [kill-on-close Job Object](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects). Require one valid JSON reply on stdout, at most 4 MiB, and exit code zero within 10 seconds. All connections share one worker slot. Space admissions by at least 250 ms and return `Busy` on overlap.
- For a repeat measurement, track the SCM service PID through warm-up and 100 successful sequential calls. The worker has the same executable name. Compare private bytes after each batch for a persistent slope and check for leftover workers.

### W-024 — One invalid WinINet bypass entry can fail the whole write
- On Windows 11 build 26300 in `DESKTOP-1RDAL33`, a bare IPv6 literal (including a scoped link-local address) or a trailing `/` in a bypass entry made [InternetSetOptionW](https://learn.microsoft.com/en-us/windows/win32/api/wininet/nf-wininet-internetsetoptionw) fail the entire `INTERNET_OPTION_PER_CONNECTION_OPTION` update, including flags and server. The call returned `FALSE` with `ERROR_INVALID_PARAMETER` (87) even though [dwOptionError](https://learn.microsoft.com/en-us/windows/win32/api/wininet/ns-wininet-internet_per_conn_option_listw) was zero. This is a guest observation. Microsoft's [IPv6 guidance](https://learn.microsoft.com/en-us/windows/win32/wininet/ip-version-6-support) permits both forms for host literals in general.
- Prepare [semicolon-separated entries](https://learn.microsoft.com/en-us/windows/win32/wininet/enabling-internet-functionality#listing-the-proxy-bypass) before storing preferences or journaling intent. For example, `localhost;::1;fe80::1%3;example.test/;/;<local>` becomes `localhost;[::1];[fe80::1%3];example.test;<local>`. Drop slash-only entries. Preserve zone IDs, address spelling, order, duplicates, wildcards and ports. Only the scheme separator may contain internal slashes (W-030). Reject NUL and enforce the application's 32,767-byte limit before and after expansion.
- Compare all four queried fields verbatim, including null versus empty. Keep the original snapshot and old journal endpoints literal. Restore only while we still own the live settings. A previous list with the problematic syntax replays in its writable form. A retry recognizes that exact result. A bypass-only edit by another writer still ends ownership, even if it would normalize to the same text. The guest-only `wininet_ipv6_and_trailing_slash_bypass_round_trip` checks both writes and restoration.

### W-025 — Win32 app isolation can add a full-access ACE at the drive root
- Windows 11 build 26300 exposed an explicit `FILE_ALL_ACCESS` grant to [isolatedWin32-volumeRootMinimal](https://learn.microsoft.com/en-us/windows/win32/secauthz/app-isolation-supported-capabilities) on the system drive root. The [capability SID prefix](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/understand-security-identifiers) identifies a whole class of principals. Pin the complete application capability SID returned by [DeriveCapabilitySidsFromName](https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-derivecapabilitysidsfromname) for that name. The NT authority group SID is a separate output.
- The [ACL check](../crates/platform/src/paths/acl.rs) accepts only the observed 56-byte ordinary allow ACE with mask `0x001F01FF` and flags exactly `OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE` (`0x03`). Only the first handle on a fixed local drive qualifies, and its [resolved DOS path](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getfinalpathnamebyhandlew) must be the same drive root. The SID confers no owner trust. Check every other ACE and every descendant independently. [Inheritance](https://learn.microsoft.com/en-us/windows/win32/secauthz/ace-inheritance-rules) can make this grant effective on children, where full access remains disallowed.

### W-026 — Full output pipes can stall a healthy child
- A synchronous [anonymous pipe write](https://learn.microsoft.com/en-us/windows/win32/ipc/anonymous-pipe-operations) can wait for a reader indefinitely. Limiting the total bytes read, waiting for exit before reading or draining one stream to EOF first can all strand a writer. [Redirect the standard handles](https://learn.microsoft.com/en-us/windows/win32/procthread/creating-a-child-process-with-redirected-input-and-output) through the explicit [inheritance list](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute). Close the parent's writer copies after launch.
- Drain both streams independently through EOF. Bound the inspected prefix and history, keep tracing off the reader threads and emit only counters and fixed categories. Even a short line can contain a credential. Descendants can hold writers open after the core exits. Drain the job before joining readers within the stop deadline.

### W-027 — File metadata cannot establish that a staged asset is unchanged
- Windows can [reuse file IDs](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/ns-fileapi-by_handle_file_information), and [last-write times](https://learn.microsoft.com/en-us/windows/win32/sysinfo/file-times) can be preserved across edits. Read both sides through checked handles denying writes and deletion. Matching sizes only qualify files for a digest comparison.
- A missing, oversized or malformed manifest forces a rebuild. A valid manifest is only a comparison hint. Never turn its keys into filesystem operations. Enumerate the protected sources and the provider mirror independently. A failed ACL, reparse, link or handle check stops staging. [Sync](https://doc.rust-lang.org/std/fs/struct.File.html#method.sync_all) each replacement before publication. Individual renames do not make a multi-file update atomic, so revalidate on every start.

### W-028 — A shutdown query can be canceled
- Answer [`WM_QUERYENDSESSION`](https://learn.microsoft.com/en-us/windows/win32/shutdown/wm-queryendsession) immediately with `TRUE`. Another application can still cancel shutdown. Ignore [`WM_ENDSESSION`](https://learn.microsoft.com/en-us/windows/win32/shutdown/wm-endsession) with zero `wParam`. A nonzero value confirms termination even when the reason flags in `lParam` are zero or combined. Restore synchronously and return zero. Windows may end the session as soon as all handlers return. An asynchronous task or Rust destructor might never run.
- [Hidden and console applications](https://learn.microsoft.com/en-us/windows/win32/shutdown/shutdown-changes-for-windows-vista) cannot count on vetoing shutdown and risk termination after five seconds. Avoid prompts, shutdown blockers and waits on other services. Forced termination and stalled OS I/O still require a durable recovery journal.
- Loading User32 or GDI32 can prevent a [console control handler](https://learn.microsoft.com/en-us/windows/console/setconsolectrlhandler) from receiving logoff and shutdown. [Message-only windows](https://learn.microsoft.com/en-us/windows/win32/winmsg/window-features#message-only-windows) miss broadcasts. A hidden, unowned [top-level window](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendmessagew) can receive them. Omit `WS_VISIBLE` and use [`WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`](https://learn.microsoft.com/en-us/windows/win32/winmsg/extended-window-styles) to stay out of the taskbar, Alt-Tab and foreground.
- [`PeekMessageW`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-peekmessagew) can run the window procedure even when it returns no queued message. Keep the one-shot callback in thread-local storage keyed to the window. Take it before calling WinINet to tolerate reentrancy. Keep [Rust unwinding](https://doc.rust-lang.org/nomicon/ffi.html#ffi-and-unwinding) inside the callback boundary. On normal teardown, wake the pump without a synchronous send, [destroy the window on its creator thread](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-destroywindow), then [unregister the class](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-unregisterclassw).

### W-029 — A successful WinINet write can change the bypass spelling
- [`INTERNET_PER_CONN_PROXY_BYPASS`](https://learn.microsoft.com/en-us/windows/win32/api/wininet/ns-wininet-internet_per_conn_optionw) is a string option. [InternetOpenW](https://learn.microsoft.com/en-us/windows/win32/api/wininet/nf-wininet-internetopenw) warns about empty strings. [WINHTTP_PROXY_INFO](https://learn.microsoft.com/en-us/windows/win32/api/winhttp/ns-winhttp-winhttp_proxy_info) describes semicolons and whitespace. Neither API specifies the full per-connection WinINet round trip.
- On Windows 11 build 26300 in `DESKTOP-1RDAL33`, [InternetSetOptionW](https://learn.microsoft.com/en-us/windows/win32/api/wininet/nf-wininet-internetsetoptionw) activated the proxy while [InternetQueryOptionW](https://learn.microsoft.com/en-us/windows/win32/api/wininet/nf-wininet-internetqueryoptionw) returned a rewritten bypass. Commas, semicolons, spaces, tabs, CR/LF, vertical tab, form feed, NBSP and ideographic space separate entries. Empty entries disappear. An empty or separator-only value reads back as NULL. Case, duplicates and macros survive.
- Reject C0 and C1 controls except U+0009 through U+000D, and reject DEL. The guest returned [ERROR_INVALID_NAME](https://learn.microsoft.com/en-us/windows/win32/debug/system-error-codes--0-499-) for U+0001, U+001F, U+007F and U+0085. Check controls before splitting because Rust [counts U+0085 as whitespace](https://doc.rust-lang.org/std/primitive.char.html#method.is_whitespace). Apply W-024 to each surviving token and enforce the input and output byte limits.
- An immediate verification failure used to discard the journal as an outside edit while our listener was still active. New unverified writes retain the exact observed mismatch for recovery. When the intended server is still present, recheck the observation and undo only matching fields through a [subset of the per-connection options](https://learn.microsoft.com/en-us/windows/win32/api/wininet/ns-wininet-internet_per_conn_option_listw). Preserve all differing fields. A later edit, a verified transaction or a legacy journal never grants that selective rollback authority. The guest-only `wininet_bypass_separators_and_null_round_trip` covers the native write forms and selective restoration.

### W-030 — WinINet can change the host or scope of a bypass rule
- On Windows 11 build 26300 in `DESKTOP-1RDAL33`, WinINet silently removed U+FEFF, U+00AD, U+200B through U+200D and U+2060 inside host names. U+FEFF alone, U+200E and U+202E caused `ERROR_INVALID_NAME` (123). Removing an invisible character can make the bypass apply to a different host. Reject the whole preference instead.
- [IdnToAscii](https://learn.microsoft.com/en-us/windows/win32/api/winnls/nf-winnls-idntoascii) warns about filtering illegal characters. [Nameprep](https://www.rfc-editor.org/rfc/rfc3491.html#section-3) references [RFC 3454 table B.1](https://www.rfc-editor.org/rfc/rfc3454.html#appendix-B.1) for characters mapped to nothing. These are useful validation references. WinINet does not document which mapping it uses for this option.
- The [write filter](../crates/platform/src/proxy/bypass.rs) conservatively rejects the union of Unicode 17.0 [format characters (Cf)](https://www.unicode.org/Public/17.0.0/ucd/extracted/DerivedGeneralCategory.txt), [Default_Ignorable_Code_Point](https://www.unicode.org/Public/17.0.0/ucd/DerivedCoreProperties.txt) and table B.1. U+1806 is the only additional B.1 character. Preserve ordinary internationalized patterns such as `*.例子.test` verbatim.
- The guest rejected IPv4 and IPv6 CIDRs, paths and `http:///example.test` with `ERROR_INVALID_PARAMETER` (87). It changed `http://` to `http://*` and `//example.test` to `example.test`. Reject these inputs before writing. Never expand CIDR into wildcard rules.
- Apply W-024 only to trailing slashes. A bare `2001:db8::/` becomes `[2001:db8::]` and `http://example.test/` becomes `http://example.test`. Keep a single `://` between an [RFC 3986 scheme](https://www.rfc-editor.org/rfc/rfc3986.html#section-3.1) or `*` and a nonempty host pattern with an optional decimal port. [IPv6 in a URI](https://learn.microsoft.com/en-us/windows/win32/wininet/ip-version-6-support) requires brackets. The guest round-tripped `http://[::1]:80`, `ftp://example.test` and `*://example.test` exactly.

### W-031 — Inbox create rights differ between icacls and SDDL

- [`icacls`](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/icacls) displays add-file as `WD`. In an [SDDL ACE](https://learn.microsoft.com/en-us/windows/win32/secauthz/ace-strings) the same letters grant `WRITE_DAC`, allowing the recipient to change the ACL.
- Use the non-inheriting [`FILE_ADD_FILE`](https://learn.microsoft.com/en-us/windows/win32/fileio/file-access-rights-constants) mask `0x00000002`. Verify the owner, protected DACL and actual ACE masks after creation and before maintenance.

### W-032 — Burn launch eligibility depends on variable existence

- WiX 7.0.1 [WixStdBA](https://github.com/wixtoolset/wix/blob/v7.0.1/src/ext/Bal/stdbas/WixStandardBootstrapperApplication.cpp) checks `BalVariableExists` before enabling Launch. [Burn string transport](https://github.com/wixtoolset/wix/blob/v7.0.1/src/libs/dutil/WixToolset.DUtil/buffutil.cpp) serializes both null and empty strings with length zero. Create `LaunchTarget` only in the original interactive, unelevated BA. Check `WixBundleElevated` before Apply starts the elevated engine.
- The [plan callback](https://github.com/wixtoolset/wix/blob/v7.0.1/src/api/burn/balutil/msg.cpp) serializes `fCancel` after the fallback hook. WixStdBA ignores the hook's return value on this path. Set `fCancel` if maintenance fails, including on a caught panic.

- [WiX 7.0.1 planning](https://github.com/wixtoolset/wix/blob/v7.0.1/src/burn/engine/core.cpp#L444-L460) sets action variables after plan begin. Read them in execute-side `OnPlanMsiPackage`. Rollback can arrive first. Check package ID and `fExecute` before any maintenance. Repair and Uninstall share the retention checkbox.

### W-033 — MSI rollback recreates the service without recovery actions
- On Windows 11 build 26300, a failed major upgrade after `StartServices` restored the original binaries and a running service, but `sc.exe qfailure` returned a zero reset period and no actions. The service registration and its recovery policy have separate lifetimes.
- Reapply and read back the packaged recovery policy on the verified service handle during rollback, before restarting a previously running service. During an upgrade, the incoming rollback can see no service until the outgoing handoff restores it.

### W-034 — Advertised shortcuts self-heal against SYSTEM-only component key paths
- Clicking an advertised MSI shortcut (`Advertise="yes"`) runs Windows Installer feature verification under the launching user's unelevated token. Because `C:\ProgramData\Mihomo\assets\Country.mmdb` and `C:\Program Files\Mihomo\core\mihomo.exe` live in SYSTEM/Administrators-only protected directories, detection fails with `MsiInstaller` Event 1004 ("does not exist") and triggers an unwanted reconfiguration on every click.
- Author both Start Menu and optional Public Desktop shortcuts as non-advertised shortcuts (`Target="[AppDir]mihomo-app.exe"`) with separate HKCU key paths so ICE43/57/69 pass cleanly and launching the `.lnk` never invokes MSI self-healing.

### W-035 — Cleanup can outlive the MSI transaction
- An Explorer or scanner handle can briefly block directory removal after `RemoveFiles`. Retry access, sharing and nonempty-directory failures with bounded backoff. Keep the protected journal recoverable if the last removal remains blocked. Check the Application log for `Clearway Provisioning` event 1, including its insertion string.
- Only `Cleaning` has already completed the user and firewall work. With no registered service, validate the SYSTEM-owned root, exact ACL, transaction ID format, product record and owner before finishing that stage. Never replay purge or infer ownership from an empty ProgramData directory.
- A retained `fonts` directory belongs to the user. Validate the app and font directory handles before reusing them. The same empty-or-fonts-only rule applies when resuming `Cleaning`. An edited or missing policy is rollback data. Only the protected `private\installation.json` identifies the enrollment.

- Unknown LocalAppData files are user property. Skip them and tolerate `ERROR_DIR_NOT_EMPTY` only on optional user directory deletion. Reopening a checked pathname for deletion allows replacement. Use no-follow handle-relative opens and delete through those handles. Even a dangling proxy journal blocks purge. The checked purge action verifies readiness, but actual cleanup runs in a commit action with ignored exit status. Inspect event 1 and the journal stage even after MSI reports success.

### W-036 — Default WinINet bypass list must exclude `*.local`
- Omitting `*.local` from the default Windows system proxy bypass list routes mDNS LAN hostnames (such as printers, NAS devices and local `.local` services) through the loopback proxy. Keep `*.local` in the default bypass template in [`crates/backend/src/config.rs`](../crates/backend/src/config.rs) alongside `<local>`, loopback addresses and RFC 1918 ranges.

### W-037 — Windows sleep/resume can break TUN while the controller still answers HTTP 200
- After Modern Standby, sleep/resume, or interface churn, `mihomo.exe` can stay alive and serve `GET /configs` while its Wintun adapter, IPv4/IPv6 routes, or local DNS hijacking silently stop forwarding traffic. Never treat controller HTTP 200 as proof of TUN data-plane health.
- On power resume or network change, inspect the real OS state in [`crates/platform/src/network.rs`](../crates/platform/src/network.rs) and classify it in the pure [`tun.rs`](../crates/service/src/supervisor/tun.rs) evaluator (adapter oper/admin status, LUID, `auto-route` coverage, underlying connectivity, and local TUN DNS probe). Suppress restarts when a competing VPN owns conflicting routes (`CompetingRoutes`) or when an administrator explicitly disabled the adapter (`AdminStatus::Down`). Enforce a 120 s recovery cooldown and bounded retry budget inside the 4,514-state BFS-verified supervisor FSM ([`supervisor/model.rs`](../crates/service/src/supervisor/model.rs)).

## 3. Clearway and GPUI 0.3.0

The source references below refer to the installed crates.io 0.3.0 packages unless a different version is named. Recheck these paths on upgrades.

### G-001 — Disabling defaults does not isolate Cargo features

Both direct GPUI dependencies disable defaults. `gpui_platform/Cargo.toml` selects the Windows manifest and depends on `gpui_platform_windows` with its defaults, including D3D11 and `gpui/default`. Feature unification can therefore show `font-kit`, `x11` and `wayland` on `gpui`. The Linux implementation is target-gated. Check `cargo tree -p mihomo-app --target x86_64-pc-windows-msvc`, where no Linux platform, Wayland or X11 package is built. Cargo.lock includes packages for other targets.

### G-002 — The platform and the styled kit have different responsibilities

`gpui_platform/src/gpui_platform.rs` constructs the Windows platform and supplies it to `Application::with_platform`. Use `gpui_platform::application()` for a desktop window. Await or detach the task returned by `App::open_window`. Dropping it early cancels creation. Handle failure and quit the loop so session cleanup runs.

In gpui-kit 1.2.0, `gpui-base/src/input/base/state.rs` implements GPUI's UTF-16 and marked-text input contract for IME composition. `virtual_list.rs` handles variable extents, `scrollbar.rs` owns scrolling presentation, `motion.rs` and `reduce_motion.rs` manage transitions and platform preferences, and the focus modules cover group arrow keys and modal focus traps. Some helpers such as roving steps are crate-private. Its manifest also brings Ropey, LSP types, HTML parsing and Markdown into ordinary builds. `gpui-component` adds styled widgets, charts, themes and assets, with optional syntax integrations including tree-sitter. Clearway uses the native handler and `unicode-segmentation` for single-line fields and the multiline YAML editor. Neither kit is linked. See G-012. No kit code was copied.

### G-003 — Client decorations alone leave the Windows title bar intact

`WindowDecorations::Client` primarily selects a Linux decoration policy. In `gpui_platform_windows/src/window.rs`, `TitlebarOptions::appears_transparent` hides the native caption while resizable and minimizable styles remain available. Keep the endpoint hitbox outside the drag region. GPUI checks the registered areas in order. `events.rs` maps Drag, Min, Max and Close to native non-client hit tests and dispatches the corresponding button actions. A second click handler can double-toggle maximize. The native Max hit test enables the [Windows Snap Layouts](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/ui/apply-snap-layout-menu) hover flyout. Clearway uses only Drag and handles the three caption buttons in the client area (G-028).

### G-004 — Mica needs both a backdrop and an alpha path

`gpui_platform_windows/src/window.rs` maps Mica and Mica Alt to [DWM main and tabbed backdrops](https://learn.microsoft.com/en-us/windows/win32/api/dwmapi/ne-dwmapi-dwm_systembackdrop_type). The helper returns early below Windows 11 build 22621. It exposes no success result. The opaque setter takes a different composition path. Paint a fully opaque theme base when Mica is off.

`gpui_renderer_d3d11/src/directx_renderer.rs` clears opaque windows to white and other modes to transparent black. The standard DirectComposition swap chain uses premultiplied alpha and the HWND has `WS_EX_NOREDIRECTIONBITMAP`. A solid root hides the backdrop. `GPUI_DISABLE_DIRECT_COMPOSITION=1` or `true` selects an HWND swap chain with ignored alpha at startup. A translucent scene may look dark on that path. Use opaque mode there. D3D readback precedes DWM composition, so a frame image cannot demonstrate wallpaper tint or prove a particular backdrop was accepted.

On Windows 11 build 26300, the hidden-window test sampled a blank patch of the D3D target after each render. Alpha was below 255 for Mica and 255 for opaque, including in a separate process with `GPUI_DISABLE_DIRECT_COMPOSITION=1`. The swap chain's alpha mode controls what reaches the desktop after that test point.

### G-005 — Rounded quads cannot draw continuous corners

`gpui_renderer_d3d11/src/shaders.hlsl` uses a circular signed-distance function for quad corners. Its path tile shader accumulates curve winding and coverage. `gpui/src/path_builder.rs` takes **endpoint first** in `cubic_bezier_to(to, control_a, control_b)` and converts cubics to quadratic pieces. Match curvature to the actual central cubic. Clamp the reach before laying out adjacent corners. One physical pixel is `1 / window.scale_factor()` logical pixels. Inset a centered border by half that width.

`paint_path` paints geometry without establishing a child clip. Use padded transparent content, inset dividers, rectangular viewport masks and a stable rectangular hit target. The native blurred shadow uses an approximate radius under the path. Clearway uses opaque white cards over the window backdrop. Skip transparent fills and strokes before building paths. There is no independent live blur of content behind a card.

### G-006 — Grain tiles are atlas sprites

`gpui/src/assets.rs` expects BGRA frames in `RenderImage`. Neutral RGB channels avoid a swizzle. Rebuilding the image allocates a new image ID and defeats atlas reuse. Pass visible bounds and the full tile destination separately to `Window::paint_image` to crop the last row and column without stretching them. GPUI exposes sprite placement here, with no repeat sampler. The former grain layer cached its entity and reused its scene. Initial placement, resize and cache invalidation still have CPU cost.

### G-007 — DirectWrite can substitute both face and weight

On Windows 11 build 26300, [Microsoft YaHei UI](https://learn.microsoft.com/en-us/typography/fonts/windows_11_font_list) ships Light (`msyhl.ttc`), Regular 400 (`msyh.ttc`) and Bold 700 (`msyhbd.ttc`). There is no Medium 500 or Semibold 600 face. In the original preferences frame, the 500 request kept “Mica” at Medium in Segoe UI Variable but “半透明窗口” fell back to YaHei UI Bold. The 600 active navigation label also appeared heavy.

`gpui_platform_windows/src/direct_write.rs` builds fallback mappings from installed fonts and appends system fallback. When MiSans is absent, shared row and navigation labels request Regular 400 for both scripts. See G-037 for private fonts and tabular advances. `gpui/src/window.rs` disables subpixel rendering on non-opaque backdrops, so compare both modes at the same DPI before changing sizes.

### G-008 — Idle animation and process CPU have different boundaries

GPUI's reduce-motion flag needs initialization. [SPI_GETCLIENTAREAANIMATION](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-systemparametersinfow) writes a BOOL whose **true** value permits animation. Combine the safe platform query with the local switch and settle all tracks, including an interrupted transition. Manual `request_animation_frame` calls require an explicit stop condition.

The animation clock has no repeating task. The visual test sees one next-frame callback for a visible pulse and zero when hidden or under reduced motion. In `gpui_platform_windows/src/platform.rs`, `begin_vsync_thread` still waits for vsync, checks presentability and invalidates HWNDs. GPUI decides whether to draw. The existing backend watchdog and subscription scheduler also wake independently in live mode. Zero Clearway animation requests at rest cannot guarantee literally zero process CPU.

### G-009 — Headless Windows has no D3D scene renderer

`gpui_platform::headless()` creates a platform without real Windows text or window creation. `current_headless_renderer()` returns `None` on Windows. Enable the optional `visual-tests` feature for `Window::render_to_image` on a hidden desktop window. With `show = false`, Windows stores the requested placement for later. Both initial test sizes produced the same default frame until the test explicitly resized the window and checked its viewport. The test reuses one window for both sizes and separately exercises closing and reopening the last window under explicit quit control (G-022). Dispatch test events through GPUI and release the arena token after a manual draw.

### G-010 — Preview must branch before discovery

`Backend::open` can reconcile a journal even before the first status update, and `start_monitor` starts scheduled work. Never construct a live backend as a fallback for preview. Follow W-005 and inject the in-memory service for host tests. Publish an empty endpoint after a disconnect. Do not show a pending runtime edit or the preview port as a live listener.

### G-011 — Test helpers and workspace lints

The workspace permits unwraps in tests, but Clippy still checks ordinary helper functions in a separately feature-gated module. Propagate errors from the visual review helper. Use fixed array chunks for path segments and pixel checks. Exercise the optional feature separately with `cargo clippy -p mihomo-app --features visual-tests --all-targets -- -D warnings` because the standard workspace gate leaves it disabled.

### G-012 — Windows composition ranges use two coordinate systems

In `gpui/src/input.rs` the platform-facing `EntityInputHandler` uses UTF-16 units. Shaping, Rust strings and selection offsets inside Clearway use UTF-8 bytes. In `gpui_platform_windows/src/events.rs` the composition result uses `replace_text_in_range(None, ...)`. Preedit uses `replace_and_mark_text_in_range` with a caret relative to the replacement. Convert that caret inside the new text and then add the insertion offset. An omitted replacement range targets the previous mark before the selection. GPUI also reports cancellation as an empty unscoped replacement. Restore the original text and selection without committing an undo record or clearing redo. If a click already committed the mark, ignore a late empty replacement so it cannot delete the new selection. Return the actual adjusted UTF-16 range when a requested offset lands within a surrogate pair.

The single-line editor keeps explicit anchor and head positions and uses graphemes for movement and deletion. Its shaped line and scrolled origin drive selection, caret, hit tests and IME bounds. Keep `handle_input` in paint and avoid notifying from the paint-time geometry update. The clipping mask must intersect the existing page mask. Ignore placeholder width when computing horizontal scroll limits. See G-018 for multiline layout and G-041 for drag selection.

### G-013 — Focus and input belong to one rendered editor

Give each field a persistent entity and focus handle. Only the active surface mounts the input. Outgoing pages and the page behind the drawer paint inert text. Register printable text through the platform handler. A second insertion in a key-down listener would duplicate input. Keep editing shortcuts local, leave composition keys to the IME and preserve the shell's Tab traversal. The hidden Windows test uses GPUI simulated keystrokes for typing, selection and deletion. Native IME candidate placement and physical clipboard integration still need desktop checks.

### G-014 — Scroll ownership and sheet contrast

A shrinking flex child needs `min_h_0` for independent scrolling. Track Preferences with a persistent `ScrollHandle` and keep the sheet outside the page's scroll mask. Apply occlusion and remove underlying tab targets. In an earlier compact D3D frame, translucent cards allowed background text through the application list. The sheet now uses an opaque white fill above a dimmed page.

### G-015 — Commands and samples have different delivery requirements

A watch sender overwrites intermediate commands. Use a FIFO for edits and completions, and watch channels for the latest scope and readings. The telemetry future owns the active receivers, either traffic and memory together or one Activity stream. Dropping it cancels even a pending pipe read or reconnect delay in `backend/src/streams.rs`. Observe window visibility and the watchdog independently of command completion. Releasing subscriptions does not stop the backend's own lifecycle monitor. A hidden render target uses a seeded history because a real hidden window must have no telemetry timer.

### G-016 — Persisted settings, ownership and live state can diverge

`update_settings` persists preferences. It does not switch the live controller or reload the running profile. Keep the copyable endpoint tied to the confirmed active listener. Report reload failures after successful persistence separately. Use the platform's HM-5 bypass normalizer for inline validation and retain backend validation at commit. Preserve a changed external proxy until explicit takeover. Pending restores use the recovery action. A disabled Startup Approval entry can coexist with a matching Run entry. Only the latest UWP enumeration on its issuing pipe authorizes an edit. Keep IDs out of saved preferences, refresh expired lists and never replay a mutation automatically.

### G-017 — Virtualized grids and scoped interactive IDs

`gpui::uniform_list` requires a fixed-height container (`flex_1().min_h_0().overflow_hidden()` inside a non-scrolling page shell) and a list ID that changes when the filtered/sorted projection changes so stale scroll positions do not outlive a filter reset. Grouping cards into fixed-height rows (`h(px(96.))`) lets `uniform_list` virtualize 2- or 3-column responsive proxy grids in O(viewport) elements. When repeated cards share button titles (such as `预检`, `编辑`, `删除` across profile cards), both GPUI element IDs and motion feedback keys (`Key::Hover` / `Key::Press`) must include the card scope index so hovering one card never highlights matching buttons on sibling cards.

### G-018 — Multiline GPUI editors and Windows file pickers

The YAML editor indexes line starts for byte lookups and calculates the visible range from fixed row height. Cache shaped rows and gutter numbers across repaints. Keep overlapping rows during scrolling and invalidate the cache on edits, resets and scale changes. Keep undo history within 256 entries and `MAX_CONFIG_BYTES` of changed text, retaining the most recent edit even if it alone exceeds the byte budget.

Subscription URLs use `Visibility::Secret` to mask display and block copy and cut. In `gpui_platform_windows`, `App::prompt_for_paths` returns a one-shot receiver. A command can become pending before the dialog returns. Keep the selected path until the worker acknowledges that command. Validate the extension and cap reads at `MAX_CONFIG_BYTES + 1` before import. Never open the picker in preview or host tests (W-005).

Two different subscription tokens can have the same masked URL. Never prefill a replacement field with the mask or compare masks for equality. Preview compares digests of parsed URLs. Reset both secret editors when the drawer closes or changes targets.

### G-019 — Give virtual rows the full viewport width

In the first D3D11 readback the totals and close buttons moved horizontally with the length of the connection hostname. A fixed row height alone leaves the measured content width free to vary. Set `w_full()` on the root returned to `uniform_list`, keep the action and number columns at their intrinsic widths, and give the payload `flex_1().min_w_0().truncate()`. Use the same column widths for the rule header and rows. A filtered row number is only a position in the projection. Resolve it to the original controller rule index or connection UUID before binding an action.

### G-020 — Cancel even a silent activity subscription

Switching to a browser can leave Clearway visible beside it. Canceling on focus loss misses traffic and permanently loses log entries because `/logs` has no replay. Initialize scope from `window.is_visible()`, follow GPUI visibility changes (G-032) and suspend on last close. A shown, non-minimized window keeps its subscriptions even without keyboard focus.

Checking visibility inside a receive loop leaves a quiet pipe open until the next message. Keep the receivers inside a future raced against scope, confirmed core state and the backend watchdog. Prioritize those changes in `tokio::select!` and drop the losing future before subscribing again. The backend observes `tx.closed()` and cancels the transport. Include the log level in scope identity and keep the pause flags separate for each tab. A failed read waits for a scope change such as pause and resume. Avoid a retry loop on a rejected subscription.

### G-021 — Bound the history before notifying GPUI

A latest-value watch channel can coalesce many log updates into one notification. Append each received entry to a 500-entry deque on the worker, evicting the oldest first, and publish shared snapshots. Apply the selected severity threshold to retained history as well as to new subscriptions. Clearing logs and removing confirmed closed connections update that same snapshot even while paused. Hidden visual-test windows have no active subscriptions, so seed the readback directly from the deterministic preview fixtures.

The receipt time is stored as Unix milliseconds and displayed in local time. A fixed UTC label misidentifies those rows. Resolve the summary offset through the same conversion as the newest matching row, including the UTC fallback. Paused history can predate a daylight saving change.

### G-022 — Closing the last Windows window leaves a choice of two lifetimes

In GPUI 0.3.0, `App::update_window_erased` removes the window, calls the close observers and then checks `QuitMode`. Windows defaults to quitting on last close. Choose `Explicit` before opening a window and let the desktop task decide whether the close means suspension or exit. In `gpui_platform_windows/src/events.rs`, `WM_CLOSE` runs GPUI's close path. `WindowsWindow::drop` destroys the HWND. Keep the bridge receiver outside the window or the first close disconnects the tray from live snapshots.

### G-023 — Empty window list still wakes on vsync

In `platform.rs`, `begin_vsync_thread` waits for the next refresh and checks the graphics device before iterating HWNDs. Closing the last window alone leaves that thread alive. With zero windows, request `WindowingRequest::Headless`. Windows detaches the graphics session and signals its vsync thread to stop at the next refresh. The thread is deliberately not joined because it can be sending a synchronous message to the UI thread.

Start silent mode with `application().with_windowing(WindowingRequest::Headless)`. The separate `gpui_platform::headless()` constructor installs a no-op text system and refuses later windowing requests. The ordinary platform keeps its dispatcher and DirectWrite system alive. A channel receive in `App::spawn` can wake it without a timer. Await `Windowed(GraphicalEnvironment::detect())` before opening the next window. Hidden D3D11 tests check two zero-window transitions, invalidated old handles and byte-identical Rules images. Readback excludes DWM's wallpaper composition.

### G-024 — Explorer owns the tray registration

A hidden top-level window receives the [TaskbarCreated broadcast](https://learn.microsoft.com/en-us/windows/win32/shell/taskbar) after Explorer rebuilds the taskbar. A message-only window misses it. Repeat both [NIM_ADD and NIM_SETVERSION](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shell_notifyiconw) on recovery. [Version 4](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/ns-shellapi-notifyicondataw) needs `NIF_SHOWTIP` for the standard tooltip. Reserve the final UTF-16 unit for NUL, including at a surrogate boundary. Decode the event from the low word of lParam. Handle keyboard activation and signed screen coordinates, with legacy right-button release handled separately from the version 4 context menu.

Treat version 4 selection and raw button messages as overlapping signals. Use NIN_SELECT and NIN_KEYSELECT for activation as in the [Microsoft notification icon sample](https://github.com/microsoft/Windows-classic-samples/blob/main/Samples/Win7Samples/winui/shell/appshellintegration/NotificationIcon/NotificationIcon.cpp). Reserve button-up handling for the legacy callback layout. The tray thread creates its own per-monitor-aware owner because [GetDpiForWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getdpiforwindow) depends on that window's awareness. Recheck the small-icon metrics on DPI changes without polling or changing the GPUI thread's context. The tray falls back to 96 DPI if `GetDpiForWindow` returns zero.

The tray uses a top-down [32-bit DIB](https://learn.microsoft.com/en-us/windows/win32/api/wingdi/nf-wingdi-createdibsection) with premultiplied color and a WORD-aligned monochrome mask. [CreateIconIndirect](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-createiconindirect) copies the bitmaps. Release both, delete the Shell registration before destroying the window and [destroy the private icon](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-destroyicon).

### G-025 — Popup menus run a nested message loop

Set the notification owner foreground before [TrackPopupMenuEx](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-trackpopupmenuex), then post [WM_NULL](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-trackpopupmenu) even on dismissal. This lets outside clicks dismiss the menu and avoids immediate dismissal on the next invocation. With `TPM_RETURNCMD`, preserve the integer inside the windows 0.62.2 BOOL return value. Converting to bool loses every item ID. Clone menu state before entering User32, never hold the summary lock across the menu, and post cancellation before joining a worker that may still be inside it.

### G-026 — Wake and foreground permission are independent

A [session-local](https://learn.microsoft.com/en-us/windows/win32/termserv/kernel-object-namespaces) named [auto-reset event](https://learn.microsoft.com/en-us/windows/win32/api/synchapi/nf-synchapi-createeventw) retains a wake request even before the owner starts its wait. Multiple launches can coalesce. The secondary attempts [AllowSetForegroundWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-allowsetforegroundwindow) only for the tray window's PID. The grant can expire on user input and Windows can [deny foreground activation](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow). Still send the event. GPUI's Windows application-level activate method is empty. Window activation in `window.rs` restores an iconic HWND, sets focus and currently simulates Alt before requesting foreground. Hidden tests skip activation.

### G-027 — Session end can bypass Rust drops

On confirmed `WM_ENDSESSION`, Windows GPUI's `handle_end_session` can call `process::exit(0)` immediately after synchronous app shutdown. The backend's session window may receive its broadcast later. Install a synchronous `on_app_quit` fallback before yielding to GPUI. Both paths share a backend completion barrier and the existing bounded proxy recovery logic. Detach this fallback before ordinary quit so accepted commands drain and the monitor can shut down normally. No service-managed core stop is requested.

### G-028 — Caption controls, stateless `.hover()`, and Windows restore

In GPUI 0.3.0, `.hover(...)` only allocates `InteractiveElementState::hover_state` and calls `cx.notify()` on `MouseMoveEvent` when the element has an `.id(...)`; a stateless `div().hover(...)` never schedules a repaint on pointer transitions, leaving stale hover backgrounds frozen until an unrelated frame draws. On Windows, marking custom titlebar buttons with `WindowControlArea::{Min, Max, Close}` returns `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE` from `WM_NCHITTEST` and lets unhandled `WM_NCMOUSEMOVE` messages fall through to `DefWindowProcW`, which pops up legacy Win32 yellow non-client tooltips (`最小化` / `关闭`). Keeping only drag regions non-client and rendering caption buttons as stateful client controls gated by `window.is_window_hovered()` avoids both defects. Because `gpui_platform_windows::WindowsWindow::zoom()` only calls `ShowWindowAsync(hwnd, SW_MAXIMIZE)` without toggling restore, restoring a maximized window requires a small `ShowWindowAsync(hwnd, SW_RESTORE)` helper in `mihomo-platform` (keeping `crates/app` `#![forbid(unsafe_code)]`).

### G-029 — Continuous modal scrims with live titlebar chrome

Patching a separate scrim rectangle over only the top-left sidebar leaves the top-right 48 px titlebar bright white, creating an L-shaped highlight seam when drawers open. Render one full-window scrim (`inset_0()`) without `.occlude()` on the outer container, place an `.occlude()` click-to-dismiss sibling starting at `top(px(48.))` beneath the sheet card, and place `.occlude()` on the sheet card itself so clicks inside the card never dismiss it while the entire window dims uniformly and native dragging and client-side caption buttons remain usable.

### G-030 — Replacing GPUI's discrete scroll listener for smooth gliding

In GPUI 0.3.0 `Div::paint`, `paint_mouse_listeners` (which registers user `.on_scroll(...)`) runs before `paint_scroll_listener`, and bubble-phase listeners execute in reverse order. When `Overflow::Scroll` is set on a tracked container or `uniform_list`, GPUI's built-in scroll handler mutates `scroll_offset` discretely before custom `on_scroll` listeners run. Combining `.track_scroll(...)` with `.overflow_hidden()` still binds `scroll_offset`, computes `max_offset`, clips via `overflow_mask`, and translates children, while turning GPUI's built-in wheel mutator into a no-op so one unified easing controller can smoothly glide discrete `ScrollDelta::Lines` notches, pass precise `ScrollDelta::Pixels` and reduced-motion input through immediately, and stop scheduling frames at zero idle CPU once settled.

### G-031 — A single owner for automatic subscription refresh

`Backend::start_monitor()` already checks subscriptions on startup and after each 60-second sleep. Adding a second timer races the GUI queue and leaves an idle wake even with no subscriptions. Clearway uses `start_monitor_with_external_schedule()` to keep the native watchdog and session recovery while owning the subscription clock. The watchdog retains its independent service health checks. Trust `next_update_unix_ms` for provider intervals and the backend floor. Failed downloads keep their previous success time, so an overdue timestamp can otherwise cause an immediate retry loop. Back off the attempted deadlines and honor earlier wakes for newly due sources. A partial failure can coincide with a successful active reload. Check each outcome's `reloaded` flag and retain failure markers for unrelated subscriptions.

A scheduled download can finish after a URL edit. The store rejects an obsolete success with `StaleSubscription` and skips persisting an obsolete failure. Neither result should change the new link’s card. Read download issues from the current summary. Only session issues such as a busy writer or an unconfirmed reload need transient card markers.

### G-032 — Asset progress has its own visibility and completion rules

GPUI Windows reports minimization and restoration through a deferred visibility callback on `WM_SIZE`. A window can also remain visible without keyboard focus. Gate asset reads on the visible Preferences page and explicitly clear the gate when the last window closes. Updates may restart the core, so the telemetry requirement for a running core would lose progress. Only arm the next read for a nonterminal job. Suppress unchanged progress events and keep automatic replies separate from `Done`, which releases the pending UI command. The MRS key identifies an authorized catalog entry. A valid local key can still be absent from service policy.

### G-033 — Filtered row positions expire on catalog replacement

A virtualized Rules row uses a position in a cached filter. Its controller index comes from the source rule. Build a single patch from the full filtered set at click time and keep the source `Arc` with the request. If a scheduled subscription reload replaces the catalog before the write runs, reject the stale request even when every numeric index still exists. Publish a changed table only after backend success so the filtered rows, counts and switches advance together.

### G-034 — Profile previews can fail independently of raw reads

`Backend::compile_preview` uses saved settings and overrides before the service injects its private controller configuration. An invalid override or policy violation can block compilation even when the original file is readable. Issue independent reads for the two tabs. Both calls are synchronous, so compile and index the text on the bridge worker. A drawer-owned one-shot keeps credentials and large documents out of desktop snapshots, completion messages and tray state. Closing the drawer drops the receiver. A synchronous compile already in progress may finish, but its result is discarded.

### G-035 — Horizontal scrolling in a virtualized YAML document

GPUI 0.3.0 measures a sample item in `uniform_list`. A short first line can hide the horizontal range needed by later lines. Give each row the indexed document width, enable `ListHorizontalSizingBehavior::Unconstrained` before binding the hidden overflow region (G-030), and offset the line numbers against horizontal movement. Virtualizing rows alone still shapes an entire single-line blob. Sparse UTF-8 checkpoints bound the fragment shaped per visible row while preserving the original text and line endings for explicit copy.

### G-036 — DNS validation and reply lifetime

The controller accepts underscores and a single trailing root dot. The shared `controller::valid_dns` checks ASCII labels and byte lengths so the UI and service agree even for SRV names. Only submit Enter from a focused field outside IME composition. Changing the input, record type or core state invalidates the previous result. A completed lookup can carry a nonzero RCODE or return zero answers with NOERROR. Preserve both distinctions and the numeric type of each answer, which may differ from the requested type.

### G-037 — MiSans file names and DirectWrite matching

The four static TTFs used here expose one DirectWrite family, `MiSans`. Their OS/2 weight classes are 330, 380, 520 and 630. Requests for the legacy family strings `MiSans Medium` and `MiSans Semibold` resolved to Segoe UI in the hidden Windows test. Register all faces together before the first lookup. GPUI caches resolutions, including fallback. Different GPUI font IDs alone cannot prove distinct faces. Check the resolved family, advances of the same Latin glyph at each weight, equal widths of tabular digits and the actual mixed-script shaped runs.

GPUI 0.3.0 selects primary faces from the custom collection first, but builds DirectWrite fallback mappings from the system collection. A private MiSans name in a monospace fallback list can therefore miss. Give Chinese spans in the YAML viewer and editor explicit MiSans runs with UTF-8 byte lengths. Keep ordinary code in Cascadia Mono or Consolas. Defer `fonts::register` until `Desktop::show` opens the first window so `--silent` tray residency does not hold ~32 MiB of private font bytes before any surface is rendered.

### G-038 — A loop needs a completion signal and a visible surface

A stored download snapshot can remain nonterminal after leaving Preferences because its progress observer stops. Loop only while that observer is in scope. The due-subscription worker reports its own start and finish independently of manual actions. Closing or hiding the surface must never leave a frame producer running.

The [corner-dots](https://github.com/sentacraft/corner-dots) seam and hub model inspired Clearway's analytic trajectories. Sample the outgoing trajectory until its next low-speed seam, collapse to one hub, then expand toward the latest request. Preserve dot identities during interpolation and sort a copy by projected radius only at paint time. Carry surplus frame time across boundaries. The hidden D3D11 fixture explicitly models presentation when testing active frame requests and checks suppression while hidden and under reduced motion.

### G-039 — Catalogue invalidation and action identity

An empty provider list, an unsuccessful read and an invalidated catalogue need distinct states. Requesting another read on every empty snapshot creates an event loop even without a periodic timer. Load on entry or on an invalidation edge while the corresponding view is active. Compare the originating list identity before resolving row positions. A reload can reuse an index for another name. A background read must never clear an unrelated pending command.

### G-040 — Dismissing a drawer changes the next hit test

In the hidden D3D11 test, the model had already dismissed the probe sheet, but a second simulated click aimed at Profiles still hit the previous frame's scrim. Draw the updated scene after the dismissal before sending the next synthetic click. The same production scrim still consumes the original outside click.

### G-041 — A GPUI drag can leave its original hitbox

In GPUI 0.3.0, `Div::on_mouse_move` in `elements/div.rs` runs only during bubbling while the hitbox is hovered. A field can receive the eventual outside mouse-up without any intervening moves. During selection, register a capture listener with `Window::on_mouse_event` at paint time. Follow the caret on pointer movement and call `notify_text_selection_changed` for application-driven changes. Redrawing alone does not notify native text services.

### G-042 — Escape needs a focused drawer descendant

GPUI 0.3.0 dispatches key events along the focus path. Blurring the window after a segmented selection bypasses the drawer's ancestor key listener. Keep focus when changing a drawer segment. The hidden D3D11 test switches compilation mode and then presses Escape before opening the next profile.

### G-043 — Nested YAML scrolling and target changes

In [配置组装](../crates/app/src/pages/pipeline.rs), keep the header, dirty-switch decision and nested clear confirmation above the document viewport. The document tracks a handle with hidden overflow and a single bubbling wheel listener. An editor that can move consumes the event and cancels the parent glide. At its boundary the event bubbles. Tab indents YAML. Ctrl+Tab and Ctrl+Shift+Tab move focus outside composition.

Disclosure toggles and picker selections cancel the glide and leave the current offset intact. Reserve the expanded editor height during a target read. A one-line loading placeholder would temporarily shorten the document and lose the offset. GPUI clamps the offset to the new range in Div prepaint when content shrinks. A scroll anchor would align the card to the viewport top on a later frame. Only the Profiles deep-link resets the document to the top and expands the independent layer.

The [picker](../crates/app/src/pages/pipeline/picker.rs) measures its trigger during prepaint and defers an absolute anchored list with its own scroll handle. Occlude just the flyout. Exclude the trigger from outside mouse-down dismissal so its click cannot reopen the list. Dismiss on an outside wheel before the document or YAML field consumes it. Give the popup its own focus context and keep Tab and arrow navigation inside the virtual list. Deferred prepaint follows the shell's feedback sweep, so rows use stateful GPUI hover styles. Remove the popup before drawing a drawer or an outgoing page.

Observe confirmed active names on every page before the save and mode-flight guards. A snapshot can precede Done. Consume a blocked activation once and preserve the independent draft, including IME preedit. Repeated snapshots must preserve explicit inactive targets.

Display names may repeat and rows can move. Keep a configuration name, expected revision and request generation with each independent draft. A late A response after A → B → A still has the wrong generation. A save may commit before a reload fails. Preserve post-submit edits and use the committed revision or re-read before the next write. A viewer request must never cancel the editor read. The [GPUI regression tests](../crates/app/src/visual_tests/pipeline.rs) delay delivery of the save result to exercise this race.

### G-044 — GPUI D3D11 `paint_path` gradients and `EvenOdd` corner subtraction

In `gpui_renderer_d3d11`, `path_tile_fragment` evaluates `linear_gradient` over `paint.bounds` — the unclipped bounding box of the path itself, not the clipped card. For edge-anchored watermarks partially outside the card, fading a linear gradient to `alpha = 0` inside the path erases the visible inner petals and leaves only a featureless corner smudge. Keep a positive minimum opacity across the contour (e.g. `0.62` of the wash alpha) and use solid fills for small accents like sparkles ([`pages/overview/shapes.rs`](../crates/app/src/pages/overview/shapes.rs)).

Because `PathBuilder::fill()` uses `FillRule::EvenOdd`, subtracting a rounded-corner wedge only clips cleanly when the contour strictly covers the entire corner square at every animated scale and rotation. Guard subtraction with an inscribed-disk check (`covers_corner`) and lock every production stamp configuration with a convex-hull unit test so shrinking crossfades can never invert empty corner space into a colored triangle.

### G-045 — Immediate progress toasts and overlapping page crossfades

Writing a transient progress string (`正在应用更改…`) immediately on command dispatch and emitting `请稍候，上一项操作仍在进行` on duplicate rapid clicks of the same action causes right-anchored auto-width toasts to stretch wide for a single frame before snapping back on fast rejections (such as `请先启动内核`). Delay generic progress notices behind a cancellable 150 ms timer unified into `Notices`, and silently ignore duplicate clicks matching `model.pending` while preserving busy feedback for distinct actions ([`shell.rs`](../crates/app/src/shell.rs), [`visual_tests/drawers.rs`](../crates/app/src/visual_tests/drawers.rs)).

GPUI `.opacity()` multiplies each child individually rather than compositing an offscreen layer. Rendering both an outgoing and an entering dense table page simultaneously produces muddy crossfade ghosting and a 1-frame opacity flash when alternating rapidly. Mount only the destination page and animate a single-sheet 167 ms WinUI entrance (`Key::Page` via `Pace::Control`), snapping immediately under reduced motion with zero idle frames.

---

## 4. Configuration and session consistency

### C-001 — A lost reply can hide a successful activation

The service can accept a start or reload before the client loses its pipe. The local active name can still be empty and the cached proxy port can point to the previous listener. Replaying a write risks a second activation. The backend reports an ambiguous result, checks service state before deletion and reconciles the confirmed endpoint on reconnect. A restart must keep the profile reserved even while the old child exits. Acquire the lifecycle lease before the watchdog reads status and hold it through reconciliation. Taking it only after the reply lets a delayed observation undo a newer port change.

Regression coverage in [remote.rs](../crates/backend/src/tests/remote.rs) drops the reply after the mock service changes state. It checks that deletion is refused, WinINet moves to the new port and only one mutation reached the service.

### C-002 — A saved setting can still need a reload

A rejected preflight leaves the new profile mode on disk. Comparing the next edit with that metadata used to suppress the retry. Compare the compiled candidate with the accepted digest. Compare the port, mode and TUN flag with the child controller before announcing success. Private injection changes the emitted YAML, so hashing that output would incorrectly mark every restart as pending. A cache entry must use the exact settings and profile revision shown in the view.

Inverting the controller's TUN flag after a rejected reload sends the same edit again. Invert the saved setting in both the [window](../crates/app/src/model.rs) and [tray](../crates/app/src/desktop.rs). Use the controller value for status. The digest covers the whole candidate, so a mismatch cannot identify which layer changed. A cleared override can still be pending.

See [mode retry and lost replies](../crates/backend/src/tests/remote.rs), [preview races](../crates/backend/src/tests.rs) and [controller readback](../crates/controller/src/tests.rs).

### C-003 — A live routing PATCH does not update restart input

Mihomo changes the current mode in memory. A later supervised restart recompiles the service's last accepted bytes. Patch the mode in that snapshot, keep private YAML consistent and publish the replacement only after controller readback. Reopening the inbox could pick up an unrelated pending edit. A full reload can reset catalogues even when the file is unchanged, so track its generation separately from the digest.

The [compiler test](../crates/config/src/tests.rs) compares a mode patch with a fresh compilation. The isolated [M4 guest test](../crates/service/tests/m4_vm.rs) checks the mode again after a real restart.

### C-004 — A local replacement can inherit a remote schedule

Overwriting a profile without removing its subscription lets the next refresh undo the user's import. Use the existing pending transaction to detach the old source, advance the deletion watermark and publish the local bytes. Failed validation must leave the original subscription intact. A download started before replacement must fail the revision check even if a later import reuses the name.

### C-005 — Keep network waits out of the command handler

A slow automatic fetch can delay every foreground command. Keep the bounded download stream in the session and poll it alongside incoming commands. Cancelling a wait must retain its request. Execute only the ordered commit and optional reload in the writer queue. Recheck eligibility before contacting a queued source. A cancelled batch owns no detached tasks.

The [batch tests](../crates/backend/src/tests/remote.rs) hold the first response, verify the concurrency bound, interrupt a wait and replace a profile before commit. The [desktop worker tests](../crates/app/src/bridge/tests/automation.rs) exercise a foreground action and shutdown while a download is stalled.

### C-006 — An async helper can accidentally borrow the whole worker

After the worker acquired a single-owner download stream, taking `&Live` across an await required the entire worker to implement `Sync`. The spawned future only needs to be `Send`. Give read-only helpers the `&Backend` they actually use. Keep exclusive polling in the worker. This preserves the ownership boundary without wrapping the stream in another lock.

### C-007 — A single Save can span several files

The profile editor can change the title, compilation mode and subscription options at once. Saving fields one by one allowed a late error to leave a partial edit. Validate the complete change before committing metadata. Reuse the [subscription recovery record](../crates/backend/src/subscriptions/store.rs) to publish the exact next revision. A retry must never increment that revision twice. A deletion also has to clear the old selection and port, but only while the selection still names the deleted profile.

The [Windows file sharing tests](../crates/backend/src/tests/remote.rs) allow reading a destination and deny replacement. Leave the recovery record in place if publication fails. Retry on the next library or settings access. Keeping recovery out of backend construction lets another client stop the core even while the file remains locked.

### C-008 — A missing start reply can leave the saved selection empty

The supervisor can accept a start before the client receives its reply. A local selection check can then skip a needed reload or permit deletion of an active profile. Hold the lifecycle lease while asking the supervisor which profile it owns and while acting on that answer. A different live selection takes precedence over the name on disk. The [lost-reply tests](../crates/backend/src/tests/remote.rs) cover deletion, mode changes and subscription updates.

Only a confirmed stop allows the desktop to promise that a saved change will apply on the next start. A transition, a failed core and an unreachable service need distinct outcomes. During backoff the supervisor still owns the profile. A new start must discard the old candidate and cancel its timer before validation. Otherwise a rejected replacement can leave the old profile eligible for restart. Keep cancellation available during backoff. Preserve `StopTimeout` across update rollback so the desktop can offer a stop retry.

### C-009 — The controller can respond before TUN is ready

In the Windows 11 [full-stack test](../crates/backend/tests/m5_e2e_vm.rs), starting without TUN succeeded and enabling TUN on the next start produced `CoreFailure`. Mihomo v1.19.36 [starts the controller](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/hub/hub.go#L54-L58) before [creating listeners and TUN](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/hub/executor/executor.go#L107-L108). A successful version request alone cannot establish readiness.

During startup, poll only `GET /configs` under the existing readiness deadline. Wait for the expected nonzero mixed port, mode and TUN flag. Fail on malformed data or transport errors. Keep immediate verification and rollback for PUT and PATCH. The [controller tests](../crates/controller/src/tests.rs) cover a zero port, a bound listener with pending TUN, a complete response and a deadline that never resets.

### C-010 — Session 0 has no notification area

PowerShell Direct runs the guest verification harness in Session 0. The native tray test there reported `Registered(false)`. An elevated token does not supply an Explorer taskbar. Run the [native tray test](../crates/platform/src/tray.rs) separately on the signed-in guest desktop. Keep the registration, taskbar recreation, activation and cleanup assertions intact. See [VM verification](ARCHITECTURE.md#vm-verification).

### C-011 — Unquoted YAML scalars need destination-aware preservation after alias expansion

Unquoted textual YAML values such as REALITY `short-id: 48e5` or numeric proxy names can be typed as floats or integers during YAML parsing, corrupting compiled configs and breaking handshakes. Preserve scalar text based on the resolved destination path **after** anchor/alias and `<<` merge-key expansion across raw profiles, golden configs, overrides and service recompilation ([`crates/config/src/yaml.rs`](../crates/config/src/yaml.rs)).
