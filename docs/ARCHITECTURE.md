# Windows backend and Meridian architecture

The [workspace](../README.md#workspace) targets Windows 11 and mihomo v1.19.36 with Rust 1.101, edition 2024. Meridian and the CLI share the user-session backend. Only the service launches the core in a live installation.

## Dependency graph

Rows list direct runtime dependencies within the workspace without the `mihomo-` prefix. Meridian uses `backend` for all network and service operations. The app also calls `platform` for desktop integration and bypass validation, `config` for atomic preferences and preview compilation, and `subscription` for URL validation and fixtures. IPC separates the user session from the `LocalSystem` service.

| Crate | Depends on | Owns |
| --- | --- | --- |
| `contract` | — | Domain DTOs, validated names, wire codec and session checks |
| `outbound` | — | Typed models for 29 outbound protocols, 14 share-link parsers across 27 URI schemes, local subscription parsing and JSON/YAML emission |
| `platform` | contract | Safe Win32 adapters, handles, callbacks, tokens, COM, Job Objects |
| `config` | contract | Raw profiles, deterministic layering, policy checks, atomic writes |
| `subscription` | config, outbound | Bounded HTTP fetching, provider metadata, profile synthesis, compile checks and scheduling calculations |
| `controller` | contract | Typed REST and WebSocket client over injected pipe or authenticated HTTP transport |
| `updater` | contract | Bounded downloads, verification, staging, swap and rollback |
| `service` | contract, platform, config, controller, updater | SCM executable, authorization, serialized supervision, privileged operations |
| `provision` | contract, platform, config | MSI provisioning, recovery and cleanup |
| `backend` | contract, platform, config, subscription | User-session façade, RPC client, profiles, durable subscriptions, scheduled refresh and reload, proxy ownership, autostart |
| `ctl` | backend | Headless CLI using the public façade, including subscription management and batch reports |
| `app` | backend, config, platform, subscription | Meridian, the unprivileged GPUI desktop client and isolated preview |

Entry points inject opened transports and verified directories. Confine unsafe Rust to `platform`, with documented invariants, RAII owners and thread-affine COM and impersonation guards.

The [workspace Cargo configuration](../.cargo/config.toml) sets `-C target-feature=+crt-static` for `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`. This links the C runtime into the binaries and test harnesses so deployment does not require a separately installed VC++ Redistributable (W-012).

The [release profile](../Cargo.toml) uses optimization level 3, thin LTO, one codegen unit and symbol stripping. It retains Rust's default panic unwinding so cleanup guards can run during unwinding.

## Meridian desktop client

Use `cargo run -p mihomo-app -- --preview` or `target\release\mihomo-app.exe --preview` on the development host. The release executable uses the Windows GUI subsystem. Unrecognized arguments fail before backend initialization. Reserve **live mode** (without `--preview`) for a configured installation or the Windows VM under W-005. Opening a live backend can recover a proxy journal. Its monitor can apply existing preferences and refresh due subscriptions.

### Ownership and data flow

1. [main.rs](../crates/app/src/main.rs) parses `--preview`, `--silent`, `--service-name`, `--pipe-name`, `--data-dir` and `--inbox-dir` before starting GPUI. As in `mihomo-ctl`, live overrides apply after discovery and relative directories become absolute. The backend's Run entry passes only `--silent`, which starts without a GPUI window or graphics session. Preview and silent startup are mutually exclusive. CLI overrides belong to the current process.
2. [BackendBridge](../crates/app/src/bridge.rs) owns a two-worker Tokio runtime. A FIFO carries typed commands and ordered exit markers. The return queue carries appearance, confirmed snapshots, errors, completion feedback and the dedicated stop reply. [Desktop](../crates/app/src/desktop.rs) consumes events on the GPUI foreground executor even with zero windows. Each [Meridian view](../crates/app/src/shell.rs) subscribes to metrics for its own lifetime. Separate appearance acknowledgements let local switches respond during network operations. Both exit paths await `shutdown(false)` for final cleanup. Only an explicit stop request also shuts down the core.
3. The [live service](../crates/app/src/bridge/live.rs) opens the shared `MihomoBackend` instance, starts the existing watchdog and listens for state changes. Service status distinguishes a stopped core from an unreachable supervisor. Observation, lifecycle operations, settings changes and explicit refresh request full snapshots. Opening errors leave a retry path. Only a confirmed running listener is copyable. Typed edits change the requested settings only. Live routing uses the controller before persistence. A changed runtime triggers a reload when running. A bypass-only change updates an owned proxy. If a reload fails after a save, the window accepts the committed edit and shows a warning. A failed save keeps the draft open. With no window, the desktop retains either warning until the next open. The [serial worker](../crates/app/src/bridge/worker.rs) reads active asset progress once per second only while Preferences is visible. Progress events update the window and desktop cache without reloading settings or clearing a pending command. Manual refresh uses the same status query. MRS input accepts a contract `CatalogKey` and the service authorizes that key against its catalog.
4. [Telemetry](../crates/app/src/bridge/telemetry.rs) combines watch channels for UI scope, running state and backend readiness. Subscriptions require a visible window (shown and not minimized), a ready service and a running core. Keyboard focus changes leave subscriptions intact. Changing scope, stopping the core or losing the service drops the previous read future. The backend watchdog has its own lifetime. The [preview service](../crates/app/src/bridge/preview.rs) stays in memory even with live paths and advances [fixtures](../crates/app/src/bridge/samples.rs) once per second only for a visible, unpaused stream with motion enabled.
5. [AppModel](../crates/app/src/model.rs) owns navigation, selection, notifications and motion tracks. [Overview](../crates/app/src/pages/overview.rs) and [Preferences](../crates/app/src/pages/preferences.rs) share saved runtime controls and show confirmed values alongside any differences. The [workspace](../crates/app/src/workspace.rs) owns proxy group selection, subscription drafts, segmented controls and confirmations. Profile imports, mode changes, activation, refresh and both kinds of YAML change use the same command queue as core operations. Mica and motion are serialized separately to `data_dir/ui-prefs.json` with `mihomo_config::write_atomic` in live mode. An unreadable file leaves defaults and a warning.
6. [Fields](../crates/app/src/fields.rs) owns persistent GPUI entities, separate from snapshots. [TextField](../crates/app/src/text_field.rs) implements `EntityInputHandler` with a UTF-8 buffer, grapheme navigation, UTF-16 IME ranges, caret, selection, clipboard and horizontal clipping. Drafts stay local until explicit apply. The [editor buffer](../crates/app/src/text_field/buffer.rs) treats IME preedit as a tentative change. The [layout](../crates/app/src/text_field/layout.rs) retains shaped rows and gutter numbers across repaints, shapes newly exposed rows on scroll and invalidates on edits or a scale change. Tab and Shift+Tab move focus, Escape closes the sheet. See G-012 through G-021 for input, scrolling and service details.
7. [Profile and DNS drawers](../crates/app/src/pages/inspect.rs) share the modal shell, focus handling and scroll controller. [Read requests](../crates/app/src/bridge/inspect.rs) use the serial bridge queue and return directly to the requesting drawer through a typed one-shot. Closing or replacing the sheet drops its task and transient data. The [document index](../crates/app/src/diagnostics.rs) supports virtualized rows and bounded horizontal slices. Preview mode runs the real YAML compiler on a fixture and answers DNS queries offline. See G-034 through G-036.

### Incremental updates

After a successful live node operation, rule read or edit, or provider read or maintenance job, the worker sends `Event::Catalogues`. The desktop cache and open view share the node, rule and provider lists. The model rebuilds affected projections when list identity changes. A confirmed connection close updates the metrics channel directly. These paths preserve the asset progress deadline and skip the full settings, WinINet, startup, firewall and service snapshot. A failed controller operation requests a full snapshot to reconcile possible disconnection.

Opening Preferences leaves AppContainers untouched. Opening the [loopback drawer](../crates/app/src/pages/uwp.rs) requests a fresh list. A successful toggle updates the matching entry. A failed write requests a new enumeration without replaying an expired ID. The service isolates enumeration in a short-lived process (W-023).

### Startup, suspension and shutdown

- A live launch claims the [session-local activation event](../crates/platform/src/single_instance.rs) before opening any backend. The default GUI identity `Meridian.MihomoBackend` matches the backend's single mutex scope across all service, pipe and directory overrides. A secondary grants foreground rights to the primary where possible, signals the event and exits successfully. A silent secondary exits without signaling. Preview bypasses election and tray setup entirely.
- The [tray worker](../crates/platform/src/tray.rs) owns a hidden top-level HWND, the icon and native menus. An infinite Windows wait handles activation, changes and messages. The [owner window](../crates/platform/src/tray/window.rs) uses a per-monitor-aware thread. Version 4 callbacks use shell selection and context-menu notifications. Raw button releases are reserved for legacy callbacks. The worker checks DPI after display or settings changes, rebuilds the [icon](../crates/platform/src/tray/icon.rs) at the new DPI and re-registers on Explorer restart. Only failed registration uses timed retries. After five failed attempts the desktop shows its window and switches to exit-on-close while the worker still accepts activation and the next taskbar broadcast.
- The tray tooltip reports the confirmed endpoint, mode and TUN state. The proxy check follows actual ownership. The TUN check and routing radio selection follow saved preferences. Only a difference from confirmed TUN state marks the TUN item “已保存”. Any known configuration mismatch adds “应用更改”. The tray sends explicit selections over a Tokio channel. The foreground task serializes these commands with window edits. If the view has already closed, it sends the unconsumed command directly to the same bridge. A menu action never opens a backend or edits WinINet directly.
- Closing the last window immediately publishes idle, invisible telemetry scope. With a working tray, the foreground task detaches graphics. It keeps the live event receiver, latest snapshot, pending command state, last page and appearance. Window-local editor drafts, drawers, focus and scroll positions are discarded. Show restores graphics, opens a fresh view and requests an updated snapshot. An existing window gets an activation request instead.
- The [exit state machine](../crates/app/src/bridge/exit.rs) seals the request queue behind accepted writes. **仅退出应用** and installer maintenance transition from `Open` to `Closed` and leave the supervised core running. **停止内核并退出** enters `WaitingForStop` and queues one `stop_core()` operation, which restores the owned proxy before requesting a stop.
- The foreground loop continues reading tray actions and backend events while waiting. It ignores duplicate exits and rejects new commands, including from retained windows. A dedicated `StopReply` follows all earlier replies in the event FIFO. Confirmed `Stopped` closes the app. Failure reopens admission and shows the error, even from silent tray mode. If the foreground loop itself ends, a final drain marker lets the worker finish without waiting for another user action.
- On exit the desktop closes the window and quits GPUI. Main then drops and joins the tray guard, drains the bridge via `shutdown(false)` and releases the activation event. The native session monitor remains registered during suspension. A synchronous GPUI quit hook and the monitor share one [session-end recovery](../crates/backend/src/monitor.rs) for confirmed OS shutdown, since Windows GPUI can exit from its own message handler. Ordinary exit detaches this emergency hook first. See G-022 through G-027.

### Core maintenance and diagnostics

The Overview hero and sidebar share one [kinetic pose](../crates/app/src/kinetic.rs). The hero requests a status refresh on click. The title bar shows a text-only endpoint button that copies the address when available and refreshes the connection status otherwise. Overview and Preferences share one memory collection command. Only a successful preview collection lowers the simulated memory baseline. Live memory always comes from the existing controller stream.

[Provider catalogues](../crates/app/src/bridge/providers.rs) are separate from subscription profiles. The controller filters out static Compatible wrappers. Entering Proxies loads the external proxy catalogue for the count and drawer. Selecting the provider segment in Rules loads the rule catalogue. [The shell](../crates/app/src/shell/providers.rs) requests fresh data when a visible catalogue becomes invalid after a reload. No timer observes either list. The serial worker publishes catalogue reads without acknowledging a pending edit. Row actions carry a reference to the exact list the user saw. A batch updates one provider at a time, reports the active row and refreshes the catalogue and its dependent nodes or rules once, including after partial failure.

Both probe settings buttons open the same [drawer](../crates/app/src/pages/providers.rs). Empty fields inherit their respective service defaults. The backend reads the saved overrides at the next single or group delay test. Provider health checks use the provider's own configuration. Sniffer options follow the runtime settings save and active reload path. Turning off the GUI switch retains the subordinate options and leaves the source and both override layers intact.

### Rules and activity

| Visible page or tab | Live receivers | Retained state |
| --- | --- | --- |
| Overview | Traffic and memory | Last 60 seconds of rate pairs (at most 61 samples) and the latest memory reading |
| Activity, connections | Connections at 1,000 ms | Latest snapshot with totals and connection UUIDs |
| Activity, logs | Logs at the selected threshold | Latest 500 entries, newest first in local desktop time |
| Other pages, hidden or minimized window, paused tab | None | Activity data remains available until stop or disconnect |

The [Overview sparklines](../crates/app/src/pages/overview/spark.rs) share a monotonic time axis ending at the latest traffic sample. Each direction has its own zero baseline and peak. Gaps longer than three seconds break the line. The existing telemetry feed drives repaints without an animation timer.

[Rules](../crates/app/src/pages/rules.rs) reads the ordered controller table on entry, explicit refresh and core or profile reload. Navigation reads publish catalogue changes without completing a pending user command. A switch sends the original rule index and desired disabled state. Bulk actions project only changed positions from the complete filtered view into one request. Both paths carry the originating shared table so a queued write cannot reuse indexes after a catalog replacement. The worker patches its shared table only after backend success. Ordinary status snapshots reuse the table.

[Activity](../crates/app/src/pages/activity.rs) keeps separate queries and pause state for each tab. A level change replaces the log receiver and filters retained history immediately. A confirmed close updates shared metrics even when paused. Clear discards the local log history. Interrupted streams wait for a scope change to retry.

The connection subtitle displays `rule(rulePayload)` followed by the reversed chain. Either field can stand alone. Empty chain entries are skipped and line breaks become spaces. The 62 px row truncates the subtitle while search uses the original fields.

[Monitor](../crates/app/src/monitor.rs) caches filtered positions when queries, selections or shared data change. [Table rendering](../crates/app/src/pages.rs) builds GPUI elements only for the requested range of 48, 62 or 36 pixel rows. A filter change resets scroll position. Incoming samples preserve list identity.

[Search](../crates/app/src/search.rs) normalizes each query once per filter pass. ASCII comparisons avoid temporary strings. Unicode mappings and formatted rule indexes and addresses share scratch space. The loopback drawer uses the same [virtual table](../crates/app/src/pages.rs) with 52-pixel rows and recomputes its projection only on a query or list change.

[Desktop formatting](../crates/app/src/format.rs) uses decimal byte units through EB and promotes rounded values at unit boundaries. Profile dates, provider updates and log timestamps use the local offset for the recorded instant, with UTC fallback if the offset is unavailable. The Kernel Logs summary shows the offset of the newest matching entry (for example, `UTC+5:30`) and shows just the counts when there is no timestamp to display. Stored timestamps and scheduling deadlines remain unchanged.

### Rendering

- [Theme](../crates/app/src/theme.rs), [typography](../crates/app/src/typography.rs), [icons](../crates/app/src/icons.rs) and [components](../crates/app/src/components.rs) define shared colors, Windows font stacks, vector marks and interaction styles. The sidebar narrows below 920 logical pixels. Pages use compact spacing below 640 logical pixels in height, retain a scroll fallback and cap their reading width on larger displays.
- The window follows GPUI's light or dark appearance. The [palette](../crates/app/src/theme.rs) maps [WinUI brushes](https://github.com/microsoft/microsoft-ui-xaml/blob/main/controls/dev/CommonStyles/Common_themeresources_any.xaml) to GPUI colors with fixed Windows blue accents. A theme change repaints the shell and invalidates shaped editor rows on their next render. The title bar and navigation share the Mica or opaque base. The content layer starts at the inside corner of the navigation pane.
- [Surfaces](../crates/app/src/surface.rs) use native rounded quads with 4 px control and 8 px container radii. A clipped edge adds directional contrast to the control border and draws the focused input underline. Cards use translucent fills and a 1 px contour. Drawers and floating notices use opaque fills and shadows to separate them from content below.
- On the first window request, `Desktop::show` calls [fonts::register](../crates/app/src/fonts.rs) to register private MiSans Regular, Medium, Semibold and Bold files from the executable's `fonts/` directory before the first family lookup. Silent startup defers this work until a window is requested. Debug builds and tests also search the repository's ignored `fonts/` directory. The app embeds no font data and can use installed MiSans or Segoe UI Variable Text with Microsoft YaHei UI. See G-037 for DirectWrite matching.
- The [Little Blue Flower mark](../crates/app/src/kinetic.rs) shares the controls’ monotonic frame clock. The Overview hero and sidebar have independent hover tracks. The node and provider indicators share the same pose with hover disabled. The [48-unit paths](../crates/app/src/kinetic/geometry.rs) use six resting poses (Rule, Global, Direct, Stopped, Offline, Error) and four loops (Working, Probing, Syncing, Retrying). Loading DNS and effective configuration drawers take priority over foreground commands, then due refreshes and asset progress visible on Preferences, then confirmed lifecycle and routing state.
- Loops hold the next beat while closing. The mark closes for 165 ms, rests at a shared closed-eye pose for 35 ms and opens for 215 ms. Idle marks release their timestamp. Hidden windows and reduced motion settle on the target’s first pose and request no animation frames.
- The [tray icon](../crates/platform/src/tray/icon.rs) uses the static blue Rule flower, white eyes and blue star. It samples an 8 × 8 grid per pixel at the current DPI and writes premultiplied BGRA directly to the bitmap. The installer renders the matching [four-path SVG](../installer/branding/Meridian.svg) into the multi-size ICO and 128 px PNG.
- [Motion](../crates/app/src/motion.rs) samples one monotonic timestamp per render. [WinUI timing and easing](https://learn.microsoft.com/en-us/windows/apps/design/motion/timing-and-easing) drive pointer feedback (83 ms), controls and scrolling (167 ms), and page and quota transitions (250 ms). Retargeting samples the in-flight value. The outgoing page has no action listeners. The clock requests one frame only while any track is active. A cancellable one-shot clears copy and refresh confirmations. The Windows animation setting is sampled at startup and activation. Either system or local disablement settles every track immediately.

### Verification

Run `cargo test --locked -p mihomo-app exhaustive_exit_safety_and_recovery -- --nocapture` for the [exit verifier](../crates/app/src/bridge/exit/model.rs). Breadth-first search covers 14 reachable states and 74 transitions. It distinguishes an empty queue from any nonempty prefix of accepted commands, then follows the stop marker, service call and reply. It checks the production client’s queued messages and command admission. Reverse search checks that every reachable state has a path to a drained exit without forcing foreground teardown. Progress assumes accepted work can finish and the service eventually replies or times out. The [worker tests](../crates/app/src/bridge/tests/automation.rs) cover ordering, retry and loss of the foreground receiver.

Run `cargo test -p mihomo-app --features visual-tests visible_unfocused_window_keeps_telemetry` to exercise focus loss, visibility changes, pause, navigation and close in GPUI's in-memory test window. This test uses the preview bridge and skips drawing, so it runs without D3D11.

Run `cargo test --locked -p mihomo-app --features visual-tests import_drawer_isolates_share_links` to exercise the import drawer with GPUI’s in-memory window and clipboard. It renders the focus and accessibility trees without D3D11.

Run `cargo test --locked -p mihomo-app --features visual-tests -- --skip preview_frames` for all in-memory checks, including remote URL replacement, clipboard isolation and draft cleanup. The optional D3D11 captures include masked and invalid replacements, subscription failure and activation statuses, and a long matched rule.

`cargo test --workspace --locked` covers model, bridge, fonts, motion and geometry without opening a desktop window. On an interactive Windows desktop, run `cargo test -p mihomo-app --features visual-tests preview_frames` for the optional [D3D11 test](../crates/app/src/visual_tests.rs). It dispatches GPUI events in a hidden preview window at 1080 × 710 and 760 × 550 logical pixels and checks scene readback, expanded and scrolled settings, UWP keyboard input and frame scheduling. The suite checks the selection indicator on all six pages in both palettes. Every page, drawer and state is captured in light and dark mode regardless of Windows appearance. Dark frames carry the `Dark` suffix. The suite also captures proxy groups, profile cards, import, YAML editing, all and disabled rules, connections, paused close confirmation and debug-level logs. Set `MERIDIAN_FRAME_DIR` to an absolute output path to keep the PNGs. The test creates the directory if needed. `Kinetic.png` and `KineticDark.png` compare all six resting poses and eight phase samples per loop in both palettes. `OverviewMica` captures the translucent surface before DWM composition. Other frames use the opaque background. The opt-in feature keeps GPUI test support out of ordinary builds.

In the VM, use preview first. Check title dragging, resize borders, maximize hover, restore, minimize and close. Compare Mica with opaque on a colored desktop, toggle motion, and check keyboard navigation. Check Microsoft Pinyin composition, candidate position and commit in UWP search. Then check live startup with the service absent and present, recovery, confirmed listener display and shutdown. Reopen with the same data directory to verify saved appearance. D3D readback excludes desktop composition and native non-client behavior.

The visual suite also starts with graphics detached, opens the hidden Rules page three times, checks old window handles are invalid, exercises preview tray commands between windows and compares all three D3D11 readbacks byte for byte. Default tests use a disposable process-specific event name. The real tray smoke test requires a VM with `MIHOMO_VM_OS_TESTS=1` and `cargo test -p mihomo-platform native_tray_activation_and_cleanup -- --ignored`. It targets only its own test HWND when replaying the Explorer restart message.

In the interactive guest session, verify silent sign-in, second-launch focus from minimized and suspended states, quiet duplicate silent launch, both close gestures, keyboard and mouse tray access, outside-click dismissal, icon quality at each display scale and an actual Explorer restart. Check session-end proxy recovery. With system proxy and TUN enabled, verify both tray exits restore the proxy. Check that the first preserves the core PID and TUN, and that the second leaves the service running with the core stopped and TUN down. Verify a failed stop keeps the desktop available for retry. Measure idle CPU, graphics resources and handle counts across repeated reopen cycles in the live VM.

## Privilege boundary

Trust Windows, SCM, local administrators and the protected installation. Distrust clients, profiles, providers and downloads. Any process with the enrolled token can exercise the user's permitted commands. Constrain those commands even after authentication.

### Service pipe

- Provision one owner SID in admin-protected policy. Create `\\.\pipe\mihomo-win-control` in byte mode with [`FILE_FLAG_FIRST_PIPE_INSTANCE` and `PIPE_REJECT_REMOTE_CLIENTS`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-createnamedpipea). Fail closed on name collision. Cap concurrent connections at eight and rate-limit mutations per owner.
- Use protected SDDL `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100083;;;<owner-SID>)`. Use the same explicit data read/write, read attributes and synchronize mask on the client. [Generic write also grants instance creation](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights). Never grant it to ordinary clients.
- The backend opens with [`SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew). Before hello, compare the [pipe server PID](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getnamedpipeserverprocessid) with the [running own-process SCM service](https://learn.microsoft.com/en-us/windows/win32/api/winsvc/nf-winsvc-queryservicestatusex). Disconnect on mismatch or uncertainty.
- After each complete request, [impersonate the pipe client](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-impersonatenamedpipeclient) synchronously. Check the thread token against the enrolled user SID, active session and bound logon SID. Reject anonymous, low-integrity, AppContainer or changed identities. Revert before dispatch or any await. Fail closed on lookup failure and terminate the process on failed reversion. Ignore identity claims from clients.
- Restrict privileged firewall, UWP and update changes to admin-provisioned policy. Expose only typed operations. No generic HTTP forwarding, command lines, environment overrides, caller-provided executable paths, update sources or digests.

### Child and filesystem

1. Use only an absolute, pinned `mihomo.exe` in the protected install tree. Check ownership, ACLs and SHA-256 against the service-controlled manifest before **every** launch, including validation. Hold the verified file against writes/deletes through creation. Use an explicit application name, protected working directory, minimal environment, trusted DLL directories and no inherited job handle.
2. The backend publishes candidates to a fixed per-owner inbox. Grant file creation there and deny user writes to service runtime directories. `ConfigName` accepts `[a-z0-9][a-z0-9_-]{0,63}\.yaml` excluding DOS devices. This lexical check rejects traversal, drive and UNC prefixes, streams and short-name aliases.
3. Pin the admin-owned directory chain. Only a verified fixed drive root may carry the specific [Win32 app isolation grant](PITFALLS.md#w-025--win32-app-isolation-can-add-a-full-access-ace-at-the-drive-root). Open the input without following reparse points, verify a regular single-link file, owner/read authorization, volume and final handle location. Reject junctions, symlinks, hard links and user-replaceable ancestors. Copy bounded bytes from that handle to a new private staging directory. Never pass the inbox path to a privileged child.
4. Recompile from an allowlisted schema. Reject arbitrary file references, controller overrides and unapproved provider destinations. Run `mihomo -t -d <isolated-dir> -f <staged-config>` with a deadline and isolated cache. Launch or reload only the exact verified generation. A prior `validate` response confers no authority.
5. Create each child, including preflight, with [`PROC_THREAD_ATTRIBUTE_JOB_LIST`](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute), no breakaway, and a private [`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` job](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects). Fail creation if assignment fails. The service owns the last handle. Wait for process exit and an empty job before reusing live resources.
6. Mihomo disables pipe auth (P-001). Generate a fresh unpredictable name per launch and inject `LISTEN_NAMEDPIPE_SDDL=D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)` in the child environment only. Verify the pipe server against the held child process. The service brokers all user operations. Disable other controller listeners. An HTTP transport must use loopback, an ephemeral port and a fresh strong bearer secret.

## IPC v2

Deploy Meridian, `mihomo-ctl` and `mihomo-service` together. A v1 peer cannot decode the expanded `running` state. Reject the other version at hello, even if its request body happens to be compatible. Persistent profile, subscription and preference formats are independent of this protocol version.

The [wire contract](../crates/contract/src/ipc/mod.rs) covers control, administration and telemetry. The service brokers all controller access. Authenticate every connection independently. A big-endian `u32` counts the UTF-8 JSON bytes after the prefix.

| Direction | Local decoder | Payload |
| --- | --- | --- |
| Client → service | `read_frame::<Request>` | 1–65,536 bytes |
| Service → client, RPC | `read_frame::<Response>` | 1–4,194,304 bytes |
| Service → client, stream | `read_frame::<StreamEvent>` | 1–4,194,304 bytes |

The sealed body type sets the cap. Reject invalid lengths before allocating. Decode the envelope with a borrowed `RawValue`, verify version 2, then decode the body. The bounded writer starts at 256 bytes and includes the prefix in its buffer. Encoding failure emits zero bytes. Discard the connection on interrupted I/O.

### Control

The `running` variant carries `pid`, `config`, `generation` and `applied`. The SHA-256 in `applied.digest` covers the compiled user candidate, before private controller injection. The service checks `applied.runtime` (`mixed_port`, `mode`, `tun_enabled`) against `GET /configs`. This readback confirms those three fields only. The digest identifies the accepted input. Neither the raw source nor controller credentials travel in status or lifecycle frames.

The child starts at generation zero. Every confirmed full reload increments the generation even for byte-identical input. A mode-only PATCH keeps the generation. Meridian refreshes node and rule lists and invalidates provider lists on a new PID or generation. The watchdog signals changes to the running snapshot even if the backend stays `Ready`.

```jsonl
{"version":2,"id":1,"body":"hello"}
{"version":2,"id":1,"body":"hello"}
{"version":2,"id":2,"body":{"start":{"config":"work.yaml"}}}
{"version":2,"id":2,"body":{"error":"invalid_config"}}
```

Each line shows one payload, alternating request and reply. Both peers feed both directions to a [`Session`](../crates/contract/src/ipc/session.rs). Require hello first, one pending request and strictly increasing nonzero `u64` IDs. Replies echo the ID and must match the expected type. The first post-hello request permanently selects control or streaming.

| Request | Success |
| --- | --- |
| `hello`, `validate` | `hello`, `validated` respectively |
| `status`, `start`, `stop`, `restart`, `reload` | `status` |
| `get_core_version`, `get_proxies`, `get_groups`, `get_rules`, `get_connections` | `core_version`, `proxies`, `groups`, `rules`, `connections` respectively |
| `select_proxy`, `unfix_proxy`, `set_routing_mode`, `set_rules_disabled` | `applied` |
| `get_rule_providers`, `get_proxy_providers` | `rule_providers`, `proxy_providers` respectively |
| `update_rule_provider`, `update_proxy_provider`, `healthcheck_proxy_provider`, `run_core_gc` | `applied` |
| `test_proxy_delay`, `test_group_delay` | `proxy_delay`, `group_delay` respectively, in ms |
| `close_connection`, `close_all_connections`, `flush_dns_cache`, `flush_fake_ip_cache` | `applied` |
| `dns_query` | `dns_result` with response code and records |
| `get_firewall_status`, `apply_firewall`, `remove_firewall` | `firewall_status` |
| `list_uwp_loopback`, `set_uwp_loopback_exemption` | `uwp_loopback`, `applied` respectively |
| `get_update_status`, `trigger_update` | `update_status` (nullable progress), `update_accepted` (queued) |
| `subscribe` | `subscribed` followed exclusively by events |

**Dispatch policy**

- Resolve group and proxy names against current state, encode them as individual route segments and validate DNS names. Revalidate the optional `probe` object before any lookup. Missing fields inherit service policy independently. Omit empty overrides. Always forward the required `keep_fixed` flag as [`keep-fixed`](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/hub/route/groups.go). Reject duplicate or stale rule indexes and require healthy cache state for FakeIP flush. Closing one flow requires a [connection UUID](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/tunnel/statistic/tracker.go). Never broaden a failed lookup to close-all.
- Validate provider names against the current catalog on the lifecycle actor. Return map keys in stable order and keep the original member order. Exclude generated `Compatible` entries before validation. Only the two catalog queries among these operations are replayable after disconnect. A provider refresh uses the source in the running configuration. Whole-provider health checks use that provider's own probe. See P-017 through P-019 in [PITFALLS](PITFALLS.md).
- Only manage service-owned firewall rules for the pinned executable and approved LAN policy. Bind opaque `AppContainerId` values to the latest enumeration on that connection. Recheck package existence, SID and policy at mutation time. Invalidate IDs on refresh or disconnect.
- Resolve each `Asset` through the protected catalog. MRS keys are bounded identifiers. Reject unapproved keys before download. The service supplies URLs, paths, expected sizes and digests. Poll status for completion.

**Failure handling.** Close on `version_mismatch`, `access_denied`, `invalid_request`, rejected hello or rejected subscription. Malformed, truncated or oversized input ends the connection. Clean EOF is valid between frames. Report operation failures with [typed codes](../crates/contract/src/ipc/mod.rs), including `response_too_large` for an unsendable snapshot. Keep redacted diagnostics local. Allow 5 s for connect, hello, each client frame read by the service and each write. Ordinary RPCs allow 30 s. Controller budgets are 40 s for proxy and group probes, 45 s for provider health checks and 60 s for provider updates. For these extended operations, service IPC adds 5 s and the backend reader allows another 5 s for the response. On timeout or cancellation discard the transport and reconcile status before retrying a mutation.

### Dedicated telemetry

Open one fresh pipe per topic. After hello, send `subscribe` and wait for `subscribed`. Events reuse that subscription ID. The wire shape below distinguishes a server event from an RPC result.

```jsonl
{"version":2,"id":2,"body":{"subscribe":{"topic":"traffic"}}}
{"version":2,"id":2,"body":"subscribed"}
{"version":2,"id":2,"body":{"event":"traffic","data":{"upload_bytes_per_second":42,"download_bytes_per_second":10}}}
```

- Topics are `traffic`, `memory`, `connections` with `interval` ≥100 ms, `logs` with `level`, and `lifecycle_events` carrying core state. Reject events before acknowledgement, mismatched topics, versions or IDs, and all subsequent RPCs. Cancel by dropping the pipe. Reconnect with a new hello and subscription.
- Reserve control capacity within the eight-pipe limit. Each stream has an independent writer and bounded queue. Coalesce snapshots to the newest sample. Disconnect lagging log or lifecycle consumers on overflow. Close only the affected stream on write timeout or oversized event. Never await a subscriber while holding the supervisor or reload lock. Revoke subscriptions on session or authorization changes.

## State and recovery

The [supervisor](../crates/service/src/supervisor.rs) drives a synchronous [machine](../crates/service/src/supervisor/machine.rs). A running child owns its accepted snapshot and [watchdog](../crates/service/src/supervisor/watchdog.rs). Backoff owns a snapshot and retry deadline. A child retained after a stop timeout can only be drained. The actor supplies time, jitter and I/O results, publishes IPC status and gives the [update hooks](../crates/service/src/supervisor/update.rs) exclusive ownership during a swap. The [breadth-first check](../crates/service/src/supervisor/model.rs) drives the same transitions with symbolic snapshots and timer conditions. Each edge covers one serialized input through completion of its effects.

**Core.** The [supervisor](../crates/service/src/supervisor.rs) serializes lifecycle changes, controller operations, update commits and recovery. `Stopped → Validating → Starting → Running` requires isolated preflight, a version response and matching runtime readback on the child-bound pipe. The controller can answer before the mixed listener binds or TUN finishes initializing. During startup only, poll the readback every 100 ms within the same 10 s deadline as the version check. Reject malformed responses immediately. A zero port or a mismatched field cannot establish readiness. The supervisor keeps the last accepted candidate bytes. Restarts compile this snapshot with fresh controller credentials. Only an explicit stop publishes `Stopped` after quiescing a live child. Restarts and updates retain ownership of the profile between processes.

**Explicit activation.** The backend holds the lifecycle lease from status lookup through activation. It chooses `Reload` for a running child and `Start` for a stopped core, backoff or a recoverable failure. The supervisor rejects a start while it retains a child. Otherwise it clears the old candidate and resets the watchdog before preflight. A rejected replacement stays failed. Automatic recovery publishes backoff while attempts remain and keeps its accepted bytes. A failed stop preserves the child handle and `StopTimeout`, including during update rollback. Overview and pages that need the core use the same failure reason and recovery action.

**Reload and routing.** A full reload reuses the active injection across preflight, `PUT /configs?force=true` and readback. A preflight failure leaves the previous generation untouched. A mode change updates only the enum in the accepted snapshot, reapplies service policy and uses `PATCH /configs` without reopening the inbox or running a second preflight. Never send partial TUN patches. Both operations stage private YAML before the controller call and replace the saved candidate only after confirmation. On an uncertain controller result or a readback mismatch, restore the previous YAML and restart from the last accepted bytes. Both desktop and CLI save the routing preference after the service acknowledges the change. The desktop holds the lifecycle lease from status lookup through the preference write. It can defer a change to the next launch only after a confirmed stop. The CLI mode command requires a live core.

**Local diagnostics.** [Service errors](../crates/service/src/diagnostics.rs) record the operation, category and available numeric OS, HRESULT and HTTP codes. Keep error text, profile data, paths and credentials out of tracing and leave IPC responses unchanged. Only the live core uses the [two output readers](../crates/service/src/core/output.rs). They start before readiness polling, discard line suffixes beyond 1 KiB and retain up to eight recognized event categories per stream. Each stream produces one summary on shutdown, with counts for bytes, lines, truncated lines and invalid UTF-8 prefixes. No child text is logged.

**Stop and crash.** Stop has priority over retries and queued starts. Shutdown drains an in-flight commit, cancels outstanding downloads and retries, then terminates the job. `Stopping → Stopped` requires child exit, an empty job and completion of both live output readers. A timeout blocks replacement. A runtime file lock also prevents a console invocation and service from sharing `cache.db`. An unexpected exit while running triggers jittered 1, 2, 4, 8 and 16 s retries. The retry budget resets after 60 s of health, with version checks every 10 s during that period. Exhaustion enters `Failed` until explicit intervention. Never call `POST /restart` or flush fake IPs with uncertain cache health.

**User proxy.** Hold a `Local\MihomoBackend` mutex per session. After readiness, snapshot the default LAN connection's WinINet flags, server, bypass and PAC URL. Atomically persist previous and intended values before applying. `Unowned → Pending → Owned` requires `InternetSetOptionW` with `INTERNET_PER_CONN_OPTION_LIST`, `INTERNET_OPTION_SETTINGS_CHANGED` and `INTERNET_OPTION_REFRESH`, then read-back. On apply failure, exit, loss of core or startup recovery, compare all current fields. Restore the snapshot only if they still match ours. If already restored, clear the journal. Preserve outside changes and relinquish ownership. Keep `RestorePending` on I/O failure and retry.

Use the same [bypass normalization](../crates/platform/src/proxy/bypass.rs) for preferences, comparisons against the desired endpoint, new journal targets and native writes. Reject unsupported controls, Unicode format characters and ignorables before splitting on commas, semicolons and whitespace. Drop empty and slash-only tokens, trim trailing slashes and bracket bare IPv6 literals ([W-024](PITFALLS.md#w-024--one-invalid-wininet-bypass-entry-can-fail-the-whole-write)). Only a complete `scheme://host[:port]` pattern can retain slashes. Reject CIDRs, paths and missing schemes or hosts without guessing the intended scope ([W-030](PITFALLS.md#w-030--wininet-can-change-the-host-or-scope-of-a-bypass-rule)). Join entries with semicolons. An empty preference is stored as `""` and written as `None` (NULL).

Keep live reads, previous snapshots and legacy journal endpoints verbatim. Check that the previous bypass can be written before taking ownership. Compare a replay with the writable form of the saved snapshot. An unwritable legacy preference blocks new proxy writes. A locked preference edit validates the replacement after the edit, so the user can repair that list. Recovery and explicit disable can persist ownership flags independently while preserving the original preference for correction.

**Unverified proxy writes.** The [manager](../crates/platform/src/proxy.rs) executes the [ownership machine](../crates/platform/src/proxy/machine.rs) against WinINet and an atomic JSON journal. Verified and legacy transactions require an exact endpoint before starting restoration. A new pending write can also leave a mixture of the before and after values. If the intended server is present, selective rollback preserves ambiguous fields verbatim. The existing `unverified.Mismatch` payload pins the raw source before undo. Recheck it before writing. On retry, accept only fields still at their pinned value or already at the rollback target. Submit just the remaining changes.

WinINet provides neither atomic compare-and-set nor the identity of the last writer. The [crash model](../crates/platform/src/proxy/model.rs) checks observable edits, journal reload and convergence at each I/O boundary. It also counts races where a write after the last query can be lost. An edit identical to a transaction value is indistinguishable from that value. Preserving an ambiguous field suspends automatic takeover until explicit enable. See [W-029](PITFALLS.md#w-029--a-successful-wininet-write-can-change-the-bypass-spelling).

**Sleep and network.** `Offline → Connecting → Ready` requires authenticated hello and status. SCM power events and `PowerRegisterSuspendResumeNotification` feed the same recovery policy. `Suspended` pauses probes and retries. Coalesce automatic resume, `NotifyIpInterfaceChange` and `NotifyRouteChange2` for 2 s, capped at 10 s. In `Recovering`, recheck desired state and generation, probe health, flush controller DNS, reconnect streams and verify listeners before `Ready`. Escalate once to serialized reload, then supervised restart with backoff. Explicit stop always wins.

## User-session API and CLI

Open [`Backend`](../crates/backend/src/facade.rs) on a Tokio runtime. `BackendConfig::discover()` selects the default service and pipe, the current executable for autostart, and either portable `data` or Known Folder LocalAppData under `Mihomo`. The default inbox is the ProgramData Known Folder under `Mihomo\inbox`. Override it to match the protected policy. Provision it separately from the user data directory.

For a GUI, set `single_instance_name = Some("MihomoBackend".into())`, start one monitor (`start_monitor_with_external_schedule()` for Meridian, `start_monitor()` for the built-in schedule), and observe `backend_state()`. Native monitor registration and mutex ownership stay on their creating threads. The watchdog executes the pure [watchdog machine](../crates/backend/src/monitor/machine.rs) (verified by a [breadth-first liveness model](../crates/backend/src/monitor/model.rs)) and subscribes before querying status so an exit during startup cannot fall between a snapshot and subscription. It restores the default LAN proxy on lifecycle loss, control transport failure, stop, backoff or failure, and checks status again when the subscription returns. Resume and network recovery probe the controller and flush DNS after debounce. Telemetry reconnects independently. The service owns reload and restart escalation. Await `shutdown(stop_core)` to drain tasks, restore the proxy and optionally stop the supervised job.

The [state store](../crates/backend/src/state.rs) atomically replaces `backend-state.json`. It records runtime preferences, the active profile, its last confirmed effective mixed port, optional overrides, and the desired proxy state and bypass list. A short file lock protects preference edits and `proxy-journal.json` across processes. A separate lease covers staging through the service reply and the watchdog status read through reconciliation. Restoration never waits for the lifecycle lease. Compilation and preview do not mutate live state. Activation verifies the returned name and candidate digest before recording the service-reported port. On reconnect the watchdog reconciles the name and port even if proxy takeover is disabled. Profile deletion requires service confirmation of a stop, a terminal failure without a retained child, or a different running profile. Backoff and stop timeouts still block deletion. Local preferences can be stale after a lost reply. A live port switch journals both endpoints and retains the original WinINet snapshot across a single replacement write.

Meridian joins profile and subscription summaries with revision records by configuration name and exact metadata. It compares the compiled preview against the accepted digest and caches only the digest and its inputs (profile revision including the independent override hash, runtime settings and global override hash). A concurrent profile edit or unreadable inputs leave the comparison unknown. A mismatch offers “应用更改” on Overview, Preferences, the active profile and the tray. The saved override can also be reapplied from its editor. A pending or unknown comparison applies to the full configuration, including a cleared override. Only a matching running configuration can show “已生效”. The editor distinguishes an unsaved draft from the saved layer. Applying changes reloads the service's current profile. Repeating a saved profile mode via the backend retries a failed reload until the accepted digest matches.

The [control client](../crates/backend/src/rpc.rs) takes the connection out of its slot for each exchange. Only a verified complete reply returns it to the slot. The shared `Request::is_read_only` classification permits one reconnect after a lost read. The server uses the same classification to identify writes, excluding hello and subscription setup. An uncertain mutation returns `Error::Ambiguous`. Query state before any retry. UWP IDs carry an enumeration epoch and expire on refresh or reconnect. Across CLI processes, use the package SID displayed as `id` by `uwp list`. The set command resolves that SID on its own authenticated connection.

`mihomo-ctl --help` lists command groups. Use full canonical names such as `work.yaml`, explicit booleans for settings, and `--json` for compact output or newline-delimited stream samples. Failures return nonzero and diagnostics go to stderr. Short commands omit the instance mutex. A successful proxy enable hands off ownership through the durable journal. `core stop` restores it while retaining the preference, and `sysproxy disable` clears the preference. Continuous crash protection requires a live monitor. The CLI autostart entry runs `--silent` as a monitor with the default configuration. A normal one-shot invocation exits after its command.

### Provider maintenance and diagnostics

| Command after `mihomo-ctl` | Effect |
| --- | --- |
| `rules providers` or `proxy providers` | List the running core's rule or proxy providers. |
| `rules update-provider NAME` or `proxy update-provider NAME` | Refresh one current provider by its exact name. |
| `proxy healthcheck-provider NAME` | Run the provider's own health check. |
| `core gc` | Request memory reclamation. The debug route must already exist. |

Use `settings set --delay-url https://example.org/generate_204 --delay-timeout-ms 5000`. The next single or group test reads the saved overrides without reloading the core. Use `--clear-delay-url` and `--clear-delay-timeout` independently to restore policy defaults. The backend commits probe and runtime changes under one lock in `backend-state.json`. The probe stays out of compiled YAML. Existing files default to no overrides. Upgrade the service before using new IPC operations or nonempty overrides.

Use `settings set --sniffer-enable true --sniffer-override-destination false --sniffer-force-dns-mapping true --sniffer-parse-pure-ip true` and reload the profile. The runtime switch defaults to off, leaving the merged sniffer intact. When enabled, it supplies missing protocol entries for HTTP ports 80 and 8080–8880 and TLS and QUIC ports 443 and 8443. Custom ports, `skip-domain` and `force-domain` survive. The runtime destination switch takes precedence even over per-protocol flags.

### Logoff and shutdown

The interactive [session monitor](../crates/platform/src/monitor/session.rs) starts a dedicated thread for a hidden top-level window and the power and network registrations. Startup waits for all three to succeed. The service keeps its SCM controls and its separate power and network monitor. Short-lived CLI commands create no window.

The window thread immediately accepts [`WM_QUERYENDSESSION`](https://learn.microsoft.com/en-us/windows/win32/shutdown/wm-queryendsession). Cancellation leaves the watchdog, preferences, journal and recovery callback untouched. On [`WM_ENDSESSION`](https://learn.microsoft.com/en-us/windows/win32/shutdown/wm-endsession) with nonzero `wParam`, the thread takes the callback once, closes the backend's proxy apply gate, signals cancellation and calls `SystemProxyManager::recover` synchronously before returning zero. It never waits for the runtime, service RPC, core exit or lifecycle lease.

The [backend](../crates/backend/src/state.rs) checks the gate under `backend.lock` and again around a native commit. A writer overtaken by shutdown undoes its commit before handing off ownership. The callback budgets one second for [lock contention](https://doc.rust-lang.org/std/fs/struct.File.html#method.try_lock), leaving time for the journal and WinINet. This bounds only the lock retries. A timeout leaves the existing journal for startup recovery. A failed WinINet restore leaves `RestorePending`.

Shutdown preserves `system_proxy_enabled`. If recovery detects an outside edit during shutdown, it saves `system_proxy_overridden` before removing the journal so automatic reapplication cannot reclaim the connection on next launch. A failed save leaves the transaction pending. This field defaults to false for existing settings and is omitted when false. Explicit enable clears the override after a successful commit. Explicit disable clears both flags.

On normal shutdown or drop, the backend keeps the window available through proxy restoration. It signals a private event to wake [the message loop](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-msgwaitformultipleobjectsex) and joins the owner thread. The thread detaches the callback, destroys the window and unregisters its class. See [W-028](PITFALLS.md#w-028--a-shutdown-query-can-be-canceled).

### Subscription commands

Run these commands as the enrolled user. Use `--json` for compact output. A `SubscriptionSummary` masks the source URL in `masked_url`. Protect the process command line and treat provider-supplied metadata such as the filename and home page as sensitive.

| Command after `mihomo-ctl profile` | Result |
| --- | --- |
| `import <name> <display-name> <file>` | Save a local file. A same-name import detaches its old subscription. Both import commands accept `--mode extract-nodes` (default) or `--mode preserve`. |
| `set-mode <name> <mode>` | Validate and save a mode without downloading. Print the profile metadata. |
| `import-url <name> <url>` | Fetch, validate and save the profile. Print its summary. An optional `--display-name <TEXT>` takes precedence over the suggested filename and profile name. |
| `subscriptions` | List all remote profile summaries. |
| `subscription <name>` | Show one summary, including usage, schedule and last refresh. |
| `set-subscription <name>` | Change at least one option, including the source via `--url <URL>`. Print the updated summary without fetching. |
| `update <name>` | Refresh one profile and print its summary. |
| `update --all` | Refresh every subscription, including those with automatic updates disabled. |
| `update --due` | Refresh only enabled subscriptions that are due. |

Import and edit accept `--proxy` (`auto`, `direct`, `local` or `system`), `--user-agent <TEXT>`, `--timeout-secs` (1–300), `--auto-update <BOOL>` and `--interval-minutes <U64>`. Imports default to `auto`, a 20-second timeout, automatic updates, the provider interval and certificate verification. The import flag `--insecure` disables verification. When editing, use `--insecure true` or `--insecure false`. Use `--clear-user-agent` or `--clear-interval` to remove an override. Each conflicts with its corresponding setter.

Choose exactly one update target. Both batch modes write an array of `SubscriptionRefreshOutcome` values to stdout, then exit with code 1 if any item has an error. An empty batch prints `[]` and succeeds. A single failed update reports its error on stderr. See [remote subscriptions](#remote-subscriptions) for persistence, retry and reload behavior.

## Service provisioning and updates

The [service entry point](../crates/service/src/scm.rs) supports `install --name NAME --policy PATH [--auto-start]`, `run-service --policy PATH`, `uninstall --name NAME` and `run-console --policy PATH`. Installation requires the service executable and policy in administrator-protected directories. The name must match policy. SCM runs an own-process `LocalSystem` service with restart delays of 5, 15 and 60 seconds. The start type defaults to on-demand. Pass `--auto-start` for automatic SCM startup at boot. SCM supplies the service name. The image command line supplies the policy path. Console mode uses the same protection and authorization checks and handles Ctrl-C.

#### Packaged deployment boundary

The [offline Burn bundle](../installer/bundle/Bundle.wxs) chains one per-machine MSI. [BAFunctions](../crates/platform/src/burn.rs) captures the caller SID before elevation. This hint can veto enrollment. Windows supplies the actual interactive identity. The desktop shortcut defaults off. Both [shell links](../installer/package/Shortcuts.wxs) target the executable directly. Separate HKCU component markers satisfy MSI validation, while the machine-wide desktop preference survives major upgrades. Only an explicit opt-out on uninstall sets `MERIDIAN_PURGE=1`. The incoming MSI owns `RemoveExistingProducts` after `InstallInitialize`. Burn cleans up the related registration after planning the incoming package.

WiX 7.0.1 initializes `WixBundleAction` after `OnPlanBegin`. Reset per-plan state there. Run [preflight](../crates/platform/src/burn/preflight.rs) once in the execute-side `OnPlanMsiPackage` for Meridian, skipping rollback, no-op and outgoing unregister plans. Only explicit uninstall with `KeepData=0` requires successful recovery. Cancel via `fCancel`, log static diagnostics and restrict Chinese prompts to full UI on an active, visible input desktop. The original bootstrapper can inspect its own session and profile. The deferred helper independently verifies the protected enrollment and user token.

Before Apply, [maintenance](../crates/platform/src/burn/maintenance.rs) checks the session tray process against the installed image path and caller SID. The PID-specific exit event is separate from activation. The foreground loop seals the command queue and quits. The process removes the tray, drains accepted writes and calls `shutdown(false)` to restore its proxy before releasing instance handles. Setup waits for a successful process exit. On a desktop timeout, interactive mode offers another bounded wait or cancellation. A CLI-only session can also own the proxy. During maintenance, an unelevated bootstrapper with a remaining journal runs the installed `mihomo-ctl sysproxy recover` under the original token. If recovery is unavailable, retention keeps the journal with the user data. Purge requires recovery before removal.

[`mihomo-provision`](../crates/provision/src/main.rs) is a LocalSystem helper for non-impersonating MSI actions. Its pure [transaction machine](../crates/provision/src/machine.rs) directly drives [the shell](../crates/provision/src/transaction.rs) and is verified by a [breadth-first crash and rollback model](../crates/provision/src/model.rs) covering every journal boundary, directory-lock recovery and reverse-BFS convergence. It accepts a fresh 32-hex-digit transaction ID after each verb. All actions in the same transaction use the same ID. Resolve native Program Files and ProgramData through Known Folders. MSI owns standard files, shortcuts, service registration and their rollback. Keep the helper outside the installed payload and leave its directories in place for cleanup.

1. Schedule [rollback](https://learn.microsoft.com/en-us/windows/win32/msi/rollback-custom-actions) before preparation. Require rollback support. Run `prepare-stop ID install SID` before MSI creates files or directories. LocalSystem screens `WTSActive` primary tokens twice, including session and logon continuity. Prefer a matching physical console, otherwise require a unique matching active session, including RDP and Hyper-V Enhanced Session. Conflicting principals block SID-directed fresh enrollment. An empty direct-MSI SID still requires an active physical console. A trusted, empty application directory or one containing only a trusted `fonts` directory can be reused. Fonts stay outside MSI ownership during install, rollback and removal. `prepare-stop ID maintain` retains the protected enrollment during repair or major upgrade. Pair a major upgrade with a single maintenance transaction and suppress outgoing product cleanup.
2. Install the desktop, CLI and service under `Program Files\Mihomo`, the locked executable under `core` and `Country.mmdb` under `ProgramData\Mihomo\assets`. MSI installs eleven desktop MRS seeds in the protected `assets\rules` directory. The [artifact lock](../installer/artifacts.lock.json) maps each rule filename to a commit-specific URL and SHA-256. Use `Accept: application/octet-stream` for the GitHub release asset ID. Reject missing or changed assets. Verify the ZIP and member separately. The helper verifies the installed core, MMDB and every rule seed before `provision ID` publishes private state and retires the previous updater pin.
3. Register `MihomoWinService` as an own-process LocalSystem service with [the exact quoted command](../crates/provision/src/layout.rs). Start it, then run `verify-ready ID`. SCM reports running only after listener binding. On failure unwind MSI files and registration before `rollback ID` restores private state, reapplies the recovery actions to the restored service and resumes it if previously running. The protected `private\installation.json` proves ownership. Maintenance verifies existing directories before creating missing managed directories, preserves the previous policy bytes or absence for rollback and publishes canonical policy after verifying the payloads. A missing ownership record cannot be reconstructed from a policy or an account name. A fresh install can finish a validated `Cleaning` journal with no registered service. Other pending stages block enrollment.
4. For removal, `uninstall ID [--purge]` drains the service. Retention removes the matching Run entry only when the enrolled interactive token is available. Otherwise it skips HKCU. Purge requires the active enrolled user and an absent proxy journal. MSI stops and removes the service and payload. The helper removes the empty `assets\rules` directory before its parent and on rollback to a release without seeds. Run `commit ID` last on success. [Commit cleanup](https://learn.microsoft.com/en-us/windows/win32/msi/commit-custom-actions) is forward-only once user cleanup starts. Record failures for retry with the same ID. Keep user files by default. Explicit purge inspects the enrolled profile under impersonation before preparing removal and again at commit. Any proxy journal or unsafe managed entry blocks cleanup. Open one component at a time relative to pinned handles, exclude backend writers through `backend.lock`, and set deletion disposition on the same checked single-link handles. This includes `subscriptions.pending`. Preserve unknown names and subtrees. Remove `profiles` and `Mihomo` only if empty. Protected ProgramData cleanup remains strict.

`GetCapabilities` returns catalog asset IDs and firewall/UWP permissions over the authenticated session. Packaged policy enables the two scoped integrations with an empty catalog. Preferences display release-managed updates for a confirmed empty catalog and an unknown state on RPC failure. Neither arms a progress timer. A custom catalog limits both buttons and worker requests, including individual MRS keys. An optional `pinned_country_sha256` requires the protected MMDB on both staging paths and excludes a conflicting Country updater. Legacy policies can omit the pin.

#### Manual deployment

Use one private policy directory per installation. Provision the install, runtime, asset and inbox directories in advance. The service checks policy ownership, DACL, single-link status and final handle location. The [policy loader](../crates/service/src/policy.rs) supplies defaults for omitted optional fields.

Use an elevated administrator account inside the guest or on the deployment machine. Put the release service in `C:\Program Files\Mihomo`, the verified `mihomo.exe` in the `core` subdirectory and the following UTF-8 policy in `C:\ProgramData\Mihomo\private\policy.json`. Replace the SID with the intended interactive user's SID and verify the digest against your trusted core. The example pins the v1.19.36 test binary.

```json
{
  "owner_sid": "S-1-5-21-1-2-3-1001",
  "install_dir": "C:\\Program Files\\Mihomo\\core",
  "runtime_dir": "C:\\ProgramData\\Mihomo\\runtime",
  "assets_dir": "C:\\ProgramData\\Mihomo\\assets",
  "inbox_dir": "C:\\ProgramData\\Mihomo\\inbox",
  "pinned_core_sha256": "34b3b52480a079e496e44b0058ad0b29b6e5f3c873970b2764a429837494028a"
}
```

Create the directories on a fixed local drive before writing the policy. For the private policy directory and the four policy paths, use SYSTEM or Administrators ownership and protected ACLs granting only those principals inheritable full control. Block inherited user writes and keep the directory chain free of reparse points. Grant the enrolled SID **create files only** (`icacls` `WD`, SDDL `0x00000002`, this folder only) on the inbox. Keep the client in a user-readable location.

```powershell
$service = 'C:\Program Files\Mihomo\mihomo-service.exe'
& $service install --name MihomoWinService --policy 'C:\ProgramData\Mihomo\private\policy.json' --auto-start
Start-Service -Name MihomoWinService
```

- Defaults are `MihomoWinService`, `\\.\pipe\mihomo-win-control` and `"session_mode":"interactive_console"`. Check the authenticated client's session per request. Interactive authorization requires LocalSystem with SeTcbPrivilege, including for diagnostic `run-console`. The administrator can explicitly provision `"session_mode":{"exact_session":0}` for PowerShell Direct. Authentication still checks the token and binds the first logon SID. Recheck streams at least once per second while idle and before sending events.
- `allow_firewall`, `allow_uwp_loopback` and `allow_file_providers` default to false. Reads remain available. The first two enable scoped firewall and loopback mutations respectively. Each firewall operation opens, uses and drops COM objects inside one blocking task. The service shares a 30-operation budget per 10-second window across the owner's connections for mutations and probes.
- Both UWP operations use a [one-shot copy of the service process](../crates/service/src/ipc_server/uwp.rs) to contain the Windows enumeration leak (W-023). Loopback IDs expire at the next enumeration or disconnect. The parent checks write policy and resolves the ID. A fixed internal command receives a typed request through a private environment. The worker rechecks the SID before changing exemptions. Only stdout is piped. One shared slot paces admissions 250 ms apart and rejects overlap with `Busy`. Listings leave the mutation budget available for other controls. Writes also count against that budget.
- `delay_probe` defaults to `{"url":"https://www.gstatic.com/generate_204","timeout_ms":5000,"expected_status":204}`. The administrator timeout retains its 1–32,767 ms range. User overrides accept 500–30,000 ms. Both layers require HTTP(S) URLs of at most 2,048 bytes with a host and no credentials, whitespace or control characters. Both probe routes receive the expected status and group probes always forward `keep_fixed`.
- The service copies protected assets into private preflight and live homes. Geo and MMDB files use `geoip.dat`, `geosite.dat`, `Country.mmdb` and `ASN.mmdb`. Catalog MRS files use `mrs-KEY.mrs` in the assets directory and `providers/mrs-KEY.mrs` in the runtime. The prefix avoids DOS device names. When file providers are enabled, provision additional sources under `assets_dir\providers`. Keep that protected subtree separate from runtime and limit individual files to 32 MiB.
- [Live staging](../crates/service/src/core/assets.rs) runs under the runtime lease with the old job stopped. Skipping a mirrored file requires SHA-256 agreement between both checked file handles and the previous manifest. Each replacement uses a synced temporary file in the destination directory. Publish the bounded `.live-assets-v1.json` last. A failed pass blocks launch. The next pass checks the actual files again, including after interrupted replacement. Preflight always materializes its own fresh copy without sharing live files or metadata.
- The four geo leaves and `live/providers/` mirror the protected sources and selected MRS catalog. Remove obsolete files and directories bottom-up, even after manifest loss. This makes HTTP caches placed in `providers/` disposable on restart. Use `rules/` or `proxies/` for persistent HTTP caches. Staging never prunes these caches or touches `cache.db`.
- An optional, flat `assets/rules/` supplies the initial HTTP caches for both homes. Open each seed through its pinned directory and enforce an 8 MiB limit. Publish only missing `rules/<provider>.mrs` leaves via synced, no-clobber copies. A fresh preflight gets independent seeds. Existing live files belong to Mihomo, stay outside the manifest and survive restarts, repairs and upgrades.

### Catalog and transaction

`update_policy.catalog` defaults to an empty array. Each entry is an inline `UpdateManifest` with `asset`, `version`, `url`, `size_bytes` and `sha256`, or an object with `asset` and a remote `manifest` containing its own `url`, `size_bytes` and `sha256`. A remote manifest must fit 64 KiB and match the requested asset. Reject duplicate destinations, including MRS keys differing only by case. The client supplies only the asset. The optional `update_policy.allowed_origins` replaces the default HTTPS origins on `github.com`, `release-assets.githubusercontent.com` and `objects.githubusercontent.com`. Check the effective port and every redirect before connecting. Limit redirects to five.

Updates require a running generation so the service can check the replacement and restart the old version on failure. A single background task downloads beside the destination. The actor handles the commit independently of the requesting pipe. Poll `GetUpdateStatus` even after a client timeout. The [updater](../crates/updater/src/lib.rs) limits core, Geo/MMDB and MRS bodies to 128, 64 and 32 MiB respectively. Size and SHA-256 always cover the downloaded body. Core URLs ending in `.zip` select a single-entry classic ZIP without an archive comment. The local and central names must agree on `mihomo.exe` or a flat `mihomo-windows-*.exe` release name. Extraction has a separate 128 MiB limit. The installed digest always covers the executable bytes.

Stop and drain the job before backing up an existing destination. Sync the backup, atomically replace the file and atomically write the executable digest as a JSON string to `core-pin.json` next to the policy. This pin takes precedence over the bootstrap value. A malformed or untrusted pin fails closed. A failed launch or health check requires another job drain before restoring the file and pin, then another preflight and readiness check. A failed rollback is reported separately. The two file replacements are individually atomic. Unexpected machine loss between them can require administrator recovery.

## Adapter invariants and dependencies

### Outbound models and share links

[`mihomo-outbound`](../crates/outbound) generates its models from the [pinned specification](../crates/outbound/spec/outbound.json). It works entirely on supplied text. `parse_link` returns the first endpoint. `parse_subscription` reads plain or Base64 text, skips unreadable lines and expands all Mieru endpoints in source order.

`to_json` emits one node. `to_proxies_json` and `to_proxies_yaml` emit deterministic proxy lists. They omit `None`, preserve explicit zeroes, false and empty values, and reject non-finite numbers. Treat serialized output as sensitive because it includes credentials even though `Debug` redacts them. Parsing preserves incomplete nodes for the kernel to validate.

The [import drawer](../crates/app/src/pages/import.rs) opens on **远程订阅**. **节点链接** accepts one link per line or a Base64-encoded list. The two drafts are independent and only the selected source is validated. Editing an existing profile hides the source selector.

For a local paste, [`decode_share_links`](../crates/subscription/src/decode.rs) treats a single HTTP(S) link with no explicit port or a non-root path as a subscription address. It validates the generated YAML in `ExtractNodes` mode. [`Backend::import_share_links`](../crates/backend/src/facade.rs) requires an unused identifier and defaults the title to the first normalized node name, falling back to the identifier for an unsafe or oversized name. It creates a local profile without a network request, refresh schedule or activation.

### Remote subscriptions

[`mihomo-subscription`](../crates/subscription) belongs exclusively to the unprivileged user session. Never add it to the service dependency tree. The caller supplies proxy endpoints, runtime settings and the refresh clock. The library neither discovers system settings nor writes profiles.

`fetch_with_fallback` returns the successful route, untrusted metadata and the validated profile bytes. Auto tries direct, local core and system in that order, skipping duplicate endpoints. Only transport failures and HTTP 403, 451 or 5xx advance to another route. Each hop validates the destination. Basic credentials are dropped on an origin change. Wire and decompressed bodies each have an 8 MiB limit. Treat request parts, proxy URLs, filenames, web links and raw profile bytes as sensitive.

The [decoder](../crates/subscription/src/decode.rs) keeps complete YAML and proxies-only YAML fragments byte for byte, including the UTF-8 BOM. Plain or Base64 share links have no original YAML. The decoder generates an unlayered profile with selection and latency groups. Downloads must compile in the requested mode with the current runtime settings before storage. Refresh validates the new source with the current override layers before replacement.

The [backend subscription API](../crates/backend/src/subscriptions.rs) coordinates imports, option changes, single and batch refreshes and active-profile reloads. Its [transport adapter](../crates/backend/src/subscriptions/transport.rs) resolves local and system endpoints for the selected strategy and supplies the current runtime settings to the fetcher.

The [subscription store](../crates/backend/src/subscriptions/store.rs) executes the pure [persistence and recovery machine](../crates/backend/src/subscriptions/machine.rs), backed by a [breadth-first crash and concurrency model](../crates/backend/src/subscriptions/model.rs). It keeps credentials and provider metadata in `<data>/subscriptions.json`. Protect that file and the temporary `subscriptions.pending` recovery file like the raw profiles. Both contain plaintext secrets. Writers take `subscriptions.lock` before the profile index lock. They record the next subscription index in the recovery file, commit the profile, then atomically replace the subscription index. Treat the profile index as the commit point. Recovery checks the profile digest, title, mode and fragment flag, or confirms absence for a deletion. It publishes the exact recorded subscription revision without applying the edit again.

A combined edit validates the mode and subscription options before replacing the profile metadata. It leaves the raw source intact. A deletion checks that preferences are readable first. After committing the deletion, clear the saved selection and port only if the selection still points to the deleted name. Retain the intent until every dependent write succeeds. A failed final write reports `PublicationPending`. Preference reads, edits returning the selection and subscription lock acquisition retry recovery. Opening the backend and stopping a core remain possible while a subscription file is locked.

The remote edit drawer opens with an empty secret URL field. Blank input omits the URL patch. Changing the normalized URL clears usage, the home link, the provider interval, the route and the last error. The current bytes, source kind and last successful download time remain until refresh. Only a requested mode change considers reloading the saved bytes during the edit. Preview compares normalized URL digests and tracks the simulated provider interval privately on the worker.

`SubscriptionRefreshIssue` classifies the existing summary and batch strings without changing their serialized representation. Profile cards take download failures from the current summary and fall back to transient issues held by the desktop catalog. An unconfirmed reload gets a separate caution label. Only fixed localized text and a parsed HTTP number reach the status row.

A same-name local import removes the subscription and advances its deletion watermark in the same recovery transaction as the profile replacement. This prevents a later automatic refresh or an older in-flight download from replacing the local file. Desktop imports still require an unused identifier.

Downloads run outside storage and lifecycle locks. Each [batch](../crates/backend/src/subscriptions.rs) buffers at most three requests or completed results and commits in name order. Automatic requests recheck their deadline as they enter the window. A refresh must still match the saved URL, revision, profile digest, mode and fragment flag at commit. A concurrent rename survives. A failed download retains the previous profile and records a typed diagnostic only for the same subscription revision. After saving, the backend takes the lifecycle lease and asks the service which profile is running. A lost start reply can leave the local selection empty or stale. Recheck even when the local selection differs. Skip a different running profile or a confirmed stop. Standalone library edits can still save without an installed service when the profile was not locally active. `SubscriptionReload` indicates the save succeeded but activation failed.

The default monitor runs refreshes separately from the watchdog. It checks on startup, then waits 60 seconds between batches. Meridian uses `start_monitor_with_external_schedule()` and arms one deadline from the earliest `SubscriptionSummary::next_update_unix_ms` on a full refresh. It continues in the tray and has no subscription timer when the set of deadlines is empty. The desktop waits for `SubscriptionBatch::ready` alongside foreground requests. Cancelling the wait preserves the in-flight downloads. Each `commit_next` runs in the same serial queue as foreground writes. Closing the request queue drains accepted commands and drops outstanding downloads. A confirmed active reload [refreshes nodes and rules](../crates/app/src/bridge/live/catalogues.rs) and invalidates provider catalogues. An unreadable subscription list schedules a retry in 15 minutes. A failed batch defers deadlines already due at its start by 15 minutes. A newly due source can wake the entire backend batch earlier. Disabled subscriptions and those without an interval are excluded from automatic refresh. An explicit interval overrides the provider hint. Both have a 15-minute floor. Batch operations return one outcome per attempted profile, and shutdown cancels an outstanding download.

### Profile storage and compilation

[`ProfileStore`](../crates/config/src/store.rs) keeps original UTF-8 YAML bytes by SHA-256 under `<data>/profiles`. The sorted `index.json` maps each validated `ConfigName` to metadata and optional private inline `override_yaml`. Legacy records omit it. The public revision carries metadata and the override digest only. Changing a layer advances the revision while preserving the source digest. Refresh keeps the latest stored layer under the profile lock. Deletion removes the inline value in the same index transaction. A file lock serializes transactions across handles. Import flushes and syncs the content before replacing the index. Replacement and deletion reclaim unreferenced content after commit. An interrupted write can leave an unindexed file. Reads verify the digest. `export_candidate` publishes a compiled candidate by same-directory replacement in a provisioned inbox.

The [YAML reader](../crates/config/src/yaml.rs) accepts one mapping per input, with scalar keys, at most 8 MiB and 300,000 parser events. Each document has its own anchor IDs. The reader resolves aliases and [YAML 1.1 merges](https://yaml.org/type/merge.html) into plain values. Explicit keys take precedence regardless of position. In `<<: [*a, *b]`, the first source wins on conflicts. Merges are shallow. Duplicate explicit keys, unresolved or cyclic aliases, tags and invalid merge sources fail compilation.

The profile and both overrides share an 8 MiB input limit and an expansion budget of 200,000 nodes and 8 MiB of scalar and key data. Original nodes, retained anchor copies, aliases and discarded merge entries all count. Before copying a subtree, the reader checks its cost and the 32-level depth limit at its destination. The writer caps even escaped output at 8 MiB. Staged YAML contains no anchor, alias or merge syntax.

### Configuration assembly in the desktop

[配置组装](../crates/app/src/pages/pipeline.rs) presents the five stages as a centered Fluent 2 compilation topology: side-by-side Preserve and ExtractNodes source branches light up the active recipe through [native GPUI vector connectors](../crates/app/src/pages/pipeline/connector.rs) measured during prepaint, feeding centered override disclosures, a saved-runtime summary and a single clickable output terminal. The [page sheet](../crates/app/src/pages.rs) pins the scope selector and any draft decision above the scrolling document. The [picker](../crates/app/src/pages/pipeline/picker.rs) anchors a deferred, independently scrolling list to the trigger. It marks the active profile separately from the editing target and adds filenames for duplicate display names. Selecting a profile preserves the disclosure and scroll position. A profile card deep-link opens the independent editor at the start of the document. Expanding a layer pushes later stages down in place.

The inactive source card switches modes directly through a pure admission gate that blocks dirty drafts, active IME composition and in-flight writes. Two persistent YAML entities share one full-width expanded slot. The [window](../crates/app/src/shell/pipeline.rs) owns their text and uses independent one-shot replies for the editor and the inspection drawer. The worker verifies the source hash, counts inline nodes or extracted nodes and reports provider counts separately. The viewer requests a saved compilation by the selected configuration name. Preview uses in-memory fixture bytes and private layers keyed by that same name. After 280 ms without edits, a background task runs [static diagnostics](../crates/config/src/diagnostics.rs) on both drafts and the saved runtime settings. Saving validates the complete candidate independently.

The window remembers the last confirmed active name across pages. A changed name moves an existing clean binding through the same selection transition as the picker, even when the activation snapshot precedes its command acknowledgement. A dirty independent field (including composition), save, mode change or pending decision consumes the change without switching. Identical snapshots leave explicit inactive selections alone. The first visit chooses the active profile or the first available library entry. The global draft survives target changes. A dirty switch and its nested empty-save confirmation stay visible even with the independent layer collapsed.

The [production editor](../crates/app/src/pipeline.rs) owns target, pending switch, load state, dirty flag and save progress. Name and generation gate completions. The shell checks the read revision and submits that same expected revision. A committed revision can advance the binding without accepting newer keystrokes. Failed or stale writes preserve the draft. A deleted target with edits remains available for copying and explicit discard. The [verifier](../crates/app/src/pipeline/model.rs) explores two names and current versus stale generations directly through the production transition function. Reverse reachability checks for a path to a clean loaded editor assuming an available profile, user decisions and eventual successful I/O. The 96 activation-admission cases, 2,016 Pipeline status combinations and 16,128 mode-admission combinations run separately from the 2,612,736 desktop combinations.

### Profile compilation

New GUI and CLI imports default to `ExtractNodes`. The [desktop file picker](../crates/app/src/bridge/library.rs) retries in `Preserve` mode only on `ConfigError::NoProxies`. The profile index stores `mode` (`preserve` or `extract_nodes`) and `proxy_fragment`. Legacy entries without these fields use `Preserve` and a complete document. The flag distinguishes a downloaded fragment needing in-memory routing from a local file that intentionally omits groups or rules.

A read takes metadata and verified bytes under one index lock. The [mode setter](../crates/backend/src/facade.rs) validates the proposed candidate, changes only metadata and reloads if the session and running core agree on the active name. A reload failure leaves the saved mode visible and returns `ProfileReload`. Switching never downloads a subscription.

[Preview and staging](../crates/config/src/compiler.rs) share the same pipeline. Maps merge recursively across layers. Sequences and scalars replace earlier values.

1. Preserve starts from the stored document. For remote fragments, [node normalization](../crates/config/src/nodes.rs) supplies names, selection groups and private-network rules in memory. Extract nodes retains only inline `proxies` after YAML expansion. It drops information labels and local routing pseudo-nodes and rejects an empty result. It never resolves a provider to discover nodes.
2. Apply the optional global YAML. Use this layer for rule sets, routing, DNS policy, hosts, tunnels and exclusions.
3. Apply the selected profile’s independent YAML over the global result.
4. Apply runtime listener, routing, log, process, LAN, IPv6 (including `dns.ipv6`) and TUN settings. A blank MTU inherits the lower layers. DNS addresses are fallbacks. The GUI sniffer only takes ownership when enabled.
5. Strip `x-*`, `rule-anchor`, `proxy-anchor` and `group-anchor` helpers. Enforce policy and regex checks on materialized values and emit bounded YAML, preserving map declaration order so `dns.nameserver-policy` keeps its first-match precedence. The service re-verifies the candidate, injects its own controller endpoint and runs `mihomo -t` before activation.

Within each override the [rules compiler](../crates/config/src/rules.rs) first accepts a replacement `rules` list, then prepends and appends the respective string lists. Without replacement, profile prepends come before global prepends. Global appends precede profile appends. Only a last rule with an ASCII-trimmed, case-insensitive MATCH kind and a nonempty target stays at the end. The service rejects unmaterialized directives.

The [desktop base](../crates/config/src/desktop.yaml) targets a mainland China network. Its primary `节点选择` selector starts on a lazy `自动测速` URL test, and its explicit `GLOBAL` selector delegates to `节点选择` first so Global mode does not fall back to `DIRECT` (P-022). All three include the extracted nodes and use `REJECT` as the empty fallback. Unmatched traffic uses `节点选择`. Private addresses, Windows connectivity checks and UDP NTP take direct routes. Eleven daily [MetaCubeX rule sets](https://github.com/MetaCubeX/meta-rules-dat) cover high-bandwidth CN service CDNs (`microsoft@cn`, `win-update`, `steam@cn`, `apple@cn`, `apple-update`, `category-games@cn`), foreign-priority groups (`google`, `gfw`, `geolocation-!cn`) ahead of broader CN domains and CN IP ranges without a GeoSite or GeoIP database, leaving ad blocking to user overrides. The IP rule uses `no-resolve`. Mihomo [loads the local cache first](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/component/resource/fetcher.go#L52-L67) and refreshes from `fastly.jsdelivr.net` on the mutable `meta` branch with an 8 MiB limit. The providers specify `proxy: DIRECT` to avoid depending on the selected nodes (P-022). These downloads remain separate from the service update catalog.

`profile` persists both group selections and fake-IP mappings (`store-fake-ip: true`). Fake IP omits selected local, connectivity, time, quick-login, gaming and mesh names. Windows probes, CN service sets and CN domains use dual-vendor direct encrypted DoH (`223.5.5.5` and `1.12.12.12`), while foreign-priority sets and other lookups use dual-vendor DoH (`1.1.1.1` and `8.8.8.8`) through `节点选择`. The same IP-literal domestic DoH list bootstraps node hosts independently of the selector. Sniffing identifies HTTP, TLS and QUIC without changing the destination. Private, mesh, remote-desktop and Telegram MTProto CIDR ranges are excluded from sniffing. TUN excludes the shared IPv4 and Tailscale IPv6 ranges. The user still controls TUN, IPv6 and strict routing. This configuration cannot guarantee that every Windows application uses Mihomo DNS.

The shared [policy](../crates/config/src/policy.rs) checks direct option names in TUN, DNS, NTP, profile, experimental, tunnel and sniffer settings, including DNS fallback filters and per-protocol sniffing options. Proxy, group and provider maps reject folded collisions and aliases of protected fields before path and regex checks. For ASCII policy names the comparison includes ASCII case, long s, Kelvin sign and underscore-to-hyphen substitution. Root controller fields and secrets are stripped in all these spellings. Data keys such as provider names, hosts, DNS policy domains and HTTP headers retain their original spelling. Recursive local-reference checks still apply. See [P-016](PITFALLS.md#p-016--yaml-tags-and-mihomo-option-maps-resolve-keys-differently).

Explicit `dns.nameserver` lists survive settings, with overrides taking precedence. When absent, the compiler emits `primary_dns` followed by `additional_dns`. If the profile or override selects different upstreams, those runtime IPs supply a missing `default-nameserver` for bootstrap. This keeps plaintext addresses out of encrypted upstream lists. Both lists must be nonempty when present and reject `system`. The service requires `nameserver` in the candidate.

Accepted upstreams include IP literals, IPs with a port, and `udp://`, `tcp://`, `tls://`, `https://` or `quic://` URLs with optional routing or HTTP/3 fragments. Use brackets for IPv6 with a port. Meridian requires an IP host for bootstrap servers, including encrypted URLs. The [v1.19.36 DNS parser](https://github.com/MetaCubeX/mihomo/blob/v1.19.36/config/config.go#L1469-L1489) exempts system resolvers, which Meridian rejects.

The service reads at most 8 MiB plus one byte from the verified inbox handle and calls `compile_for_service` with its own `Policy` and a fresh `ControllerInjection`. Both entry points enforce the [same final policy](../crates/config/src/policy.rs). It strips external listeners, UI settings and secrets, rejects unsupported root fields, TLS files and geo sources, and confines explicit provider paths to private relative subtrees. File providers require opt-in and a pinned `providers/` tree. One leading `./` and filename characters such as `@` and `!` are accepted. HTTP providers may omit the cache path or use `proxies/`, `rules/` or `providers/`. The service must control those directories and prevent reparse points and links. The compiler checks supplied YAML only. Remote provider contents require separate trust decisions.

`ControllerInjection::named_pipe` and `::loopback` generate 256 random bits per launch. Keep the injection for same-child reloads. Only the service stages controller credentials. Never log staged YAML. Run `-t` against identical bytes in a separate private working directory. Syntax checks with `fancy-regex` cannot guarantee identical behavior in Go's `regexp2`.

### Controller ownership

Create one [`Client`](../crates/controller/src/transport.rs) per child and clone it to share the reload mutex. `Client::named_pipe` takes a `Connector` that reopens and verifies the pipe with `connect_child` on every request and reconnect. The HTTP host is `localhost` and carries no credentials. `Client::loopback` connects only to `127.0.0.1` and sends a sensitive bearer header. The same header rules apply to WebSocket handshakes.

The [wire decoder](../crates/controller/src/wire.rs) normalizes upstream JSON into contract types. Connection metadata borrows source and destination IP strings from the input where possible, then parses them into address types before publishing a snapshot, and prefers a nonempty upstream `processPath` over the basename `process` without changing IPC v2 fields.

Meridian's [Activity telemetry](../crates/app/src/bridge/telemetry/flows.rs) reconciles consecutive connection snapshots on the worker before `watch` coalescing: it computes per-UUID byte rates from monotonic intervals (rejecting gaps over 3 s and invalidating the baseline on pause, tab/page switches, or disconnect), retains up to 200 recently closed connections in memory, and suppresses already-retired UUIDs until the stream confirms their absence. Filtered disconnects execute serial `close_connection` RPCs with an immediate 20-flow burst and 10 s window pacing within the service's 30-mutation budget, reconciling uncertain replies via read-only `get_connections` and never broadening to `close_all_connections`.

The decoder orders strategy groups once for Meridian and `mihomo-ctl proxy groups`. It puts selectors first, other groups next and `GLOBAL` last, sorting by exact name within each tier. Member order comes from the core. The [Proxies page](../crates/app/src/pages/proxies.rs) tracks selection and scroll position by group name across catalogue refreshes ([P-023](PITFALLS.md#p-023--group-order-can-change-after-a-node-selection)).

Each request owns its Hyper connection driver and has a 30 s default deadline. The body and WebSocket message limits are 4 MiB. The [stream adapters](../crates/controller/src/streams.rs) keep the latest snapshot or 32 log messages and report dropped items via `RecvError::Lagged`. The service resumes with the latest snapshot after lag and disconnects lagging log subscribers.

`Timeouts.idle` defaults to 10 s for `/traffic` and `/memory`. `/connections` adds its requested interval. `/logs` is event-driven and uses `Timeouts.log_idle`, which defaults to `None`. A quiet log socket stays open until EOF, a close frame, an error or cancellation. Set `Some(duration)` only when a log silence deadline is intentional. All streams retain a handshake deadline and reconnect with delays doubling from 250 ms to 8 s. Dropping the final receiver interrupts connection setup, reads and backoff.

### Windows adapter boundaries

- Pin the installation and working directories with [`ProtectedDirectory`](../crates/platform/src/paths.rs). Use a fixed local drive and a protected chain owned by SYSTEM, Administrators or TrustedInstaller. On the inbox grant the enrolled SID create-file access only. Read a bounded candidate from `open_inbox` and stage it privately. Each call to `process::spawn` consumes one SHA-256-verified binary. Only service policy supplies launch arguments and environment values. Drain both captured streams concurrently. Run blocking waits off the Tokio executor.
- Keep the [pipe listener](../crates/platform/src/pipe.rs) alive inside an I/O runtime. At eight instances defer replacement until one connection ends. Reserve two slots for control by allowing at most six streams. Call `authenticate` after each frame and `authorize` with the enrolled user, service-selected session policy and connection's bound logon SID. Use `connect_service_at` for a provisioned custom name.
- Under `SessionPolicy::Interactive` require a nonzero, non-sentinel token session and `WTSActive` before and after querying the session's primary token. Its SID and session must match the enrolled owner and authenticated request. After all pipe identity and bound-logon checks pass, a disconnected session closes the transport. The existing lifecycle watchdog protects the proxy, retries with capped backoff and authenticates again before reconciliation. A lock or disconnect does not count as confirmed session end. Only a separately provisioned headless policy may use `SessionPolicy::Exact(id)`, including zero. The service chooses that ID independently of the caller. The VM harness uses its own authenticated session to exercise both console and remote execution (W-014).
- `Autostart::with_args` takes unquoted arguments and shares Windows CRT quoting with process creation. The adapter accepts up to 1,024 UTF-16 units including the terminator. Microsoft [documents a 260-character limit for Run processing](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys). Registry read-back confirms the saved command only.
- Keep the session mutex, COM firewall adapter and notification guard on their creating threads. Move the monitor receiver to the recovery task. Suspend cancels a pending timer. Resume and network events start a fresh recovery window. Firewall rules permit TCP and UDP from `LocalSubnet` on domain and private profiles only. A duplicate or mismatched rule blocks modification. Serialize policy changes and revalidate opaque package IDs before calling the loopback adapter.
- Give each [proxy manager](../crates/platform/src/proxy.rs) a private absolute journal path for one WinINet connection. Call `recover` before first use and `disable` on shutdown or loss of core. The drop guard is a fallback for a successfully enabled manager. Retry `RestorePending` after I/O failures. WinINet offers no atomic compare-and-set with other applications.

### VM verification

Build with `cargo test -p mihomo-platform --no-run`. Copy the reported test executable to `DESKTOP-1RDAL33`. In an elevated user session **inside that isolated VM only**, set `MIHOMO_VM_OS_TESTS=1` and run the executable with `--ignored --test-threads=1`. For PowerShell Direct in Session 0, add `--skip native_tray_activation_and_cleanup`. Run `--ignored --exact tray::tests::native_tray_activation_and_cleanup --test-threads=1` separately in a signed-in guest desktop with the Explorer taskbar visible. Session 0 has no notification area. The platform suite needs a loaded user profile, a running own-process service such as Spooler or Windows Search, and an NTFS system drive. Tests exercise protected fixtures at the drive root and under ProgramData, live LAN proxy settings, a temporary Run entry, firewall rules and an installed AppContainer. The job fixture copies the test harness into a private directory and runs only its child test. No external kernel download is needed.

For M3, build with `cargo test -p mihomo-controller --test m3_vm --no-run`. Check the reported executable with `dumpbin /dependents` and copy it as `target/mihomo-m3-vm-tests.exe`. The [VM harness](../crates/controller/tests/m3_vm.rs) requires the supplied `test-assets/mihomo.exe` at `C:\mihomo-test\mihomo.exe` in the guest. The executable and directory must have trusted owners and only Administrators and SYSTEM should have write access. Apply those permissions to children so the two private temporary working directories also pass `ProtectedDirectory::pin`. The harness pins SHA-256 `34b3b52480a079e496e44b0058ad0b29b6e5f3c873970b2764a429837494028a` before each launch. Keep port 27890 available.

Run the following only in elevated PowerShell **inside the isolated VM** after copying the test executable there.

```powershell
$env:MIHOMO_VM_OS_TESTS = '1'
.\mihomo-m3-vm-tests.exe --ignored --test-threads=1 --nocapture
```

The harness compiles an anchored selector and explicit DoH and DoT servers, then runs preflight and the live core in a kill-on-close job with the locked pipe SDDL. It checks version, proxy and group discovery, rules, routing mode, forced reload, DNS flush, connections and three live WebSocket topics. It terminates the job and waits for both process exit and an empty job. TUN and LAN sharing stay disabled.

### Outbound Layer 2 guest verification

Build the `mihomo-outbound` harness with `cargo test --locked -p mihomo-outbound --test share_reference --no-run`. Copy the reported executable to `C:\mihomo-test\share_reference.exe` in the guest alongside the verified core. Run the following **only inside the isolated Windows 11 VM**.

```powershell
$env:MIHOMO_VM_OS_TESTS = '1'
$env:MIHOMO_VM_BINARY = 'C:\mihomo-test\mihomo.exe'
C:\mihomo-test\share_reference.exe --ignored --exact acceptance::layer2::guest_kernel_version_profile_and_configs --test-threads=1 --nocapture
```

The [Layer 2 harness](../crates/outbound/tests/acceptance/layer2.rs) checks for Mihomo Meta v1.19.36 with `with_gvisor`, then runs `mihomo -t` in a fresh directory for each of 410 documents (205 cases in JSON and YAML). It expects 396 acceptances and 14 intentional rejections. Host tests check serialization and inventory without launching the core.

### Subscription Layer 2 guest verification

On the host, `cargo test --locked -p mihomo-subscription --test kernel_vm` fetches three loopback fixtures through `ReqwestTransport` and compiles each in both modes with `mihomo_config::compile_profile`. The [harness](../crates/subscription/tests/kernel_vm.rs) covers gzipped Base64 share links, an unlabeled zlib proxy fragment with YAML merges, and a complete native profile with a UTF-8 BOM and comments. The kernel test stays ignored.

Build with `cargo test --locked -p mihomo-subscription --test kernel_vm --no-run`. Copy the reported executable into the guest as `C:\mihomo-test\kernel_vm.exe` alongside the verified core. Run the following **only inside the isolated Windows 11 VM**.

```powershell
$env:MIHOMO_VM_OS_TESTS = '1'
$env:MIHOMO_VM_BINARY = 'C:\mihomo-test\mihomo.exe'
C:\mihomo-test\kernel_vm.exe --ignored --exact guest_kernel_accepts_fetched_and_synthesized_subscriptions --test-threads=1 --nocapture
```

The guest checks the absolute binary path and the Mihomo Meta v1.19.36 banner with `with_gvisor`. It repeats the loopback fetches and runs `mihomo -t -d <home> -f <compiled.yaml>` with a 30-second timeout per profile. Each home starts empty with no GeoIP or MMDB assets.

### Milestone 4 guest verification

Build `cargo build -p mihomo-service --bin mihomo-service` and `cargo test -p mihomo-service --test m4_vm --no-run`. Copy the reported test executable to `target/mihomo-m4-vm-tests.exe` and inspect both executables with `dumpbin /dependents`. Place the harness and `target/debug/mihomo-service.exe` beside the protected M3 core at `C:\mihomo-test` in the guest. Use elevated PowerShell Direct in Session 0. Keep port 27890 free and start with no running cores or existing service firewall rules.

Run only inside the isolated Windows 11 VM.

```powershell
$env:MIHOMO_VM_OS_TESTS = '1'
C:\mihomo-test\mihomo-m4-vm-tests.exe --ignored --test-threads=1 --nocapture
```

The [M4 harness](../crates/service/tests/m4_vm.rs) creates its own ACL-protected fixture, installs a uniquely named service, checks the SCM and pipe PIDs, exercises the control and dedicated stream connections and checks that Stop leaves zero cores. Cleanup stops and removes the service and attempts to remove fixture firewall rules on early return. A separate test exercises verified replacement and forced rollback on a private staging copy without changing the supplied executable.

### Milestone 5 guest verification

Milestone 6 extends the same guest run with a standard-user probe. Build the release service, CLI and test harness from the workspace root in an MSVC Developer PowerShell. The test build only compiles the harness.

```powershell
cargo build --release --locked -p mihomo-service -p mihomo-ctl
if ($LASTEXITCODE) { throw 'Release build failed' }
$messages = cargo test --release --locked -p mihomo-backend --test m5_e2e_vm --no-run --message-format=json
if ($LASTEXITCODE) { throw 'Harness build failed' }
$exe = @($messages | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
    Where-Object { $_.target.name -eq 'm5_e2e_vm' -and $_.executable } |
    Select-Object -ExpandProperty executable)
if ($exe.Count -ne 1) { throw 'Expected one VM harness' }
Copy-Item -LiteralPath $exe[0] -Destination target/mihomo-m5-vm-tests.exe -Force -ErrorAction Stop
foreach ($file in 'target/release/mihomo-service.exe','target/release/mihomo-ctl.exe','target/mihomo-m5-vm-tests.exe') {
    $imports = dumpbin /dependents $file
    if ($LASTEXITCODE -or -not ($imports -match 'kernel32\.dll')) { throw "Cannot inspect $file" }
    if ($imports -match '(vcruntime140\S*|ucrtbase|api-ms-win-crt\S*)\.dll') { throw "Dynamic CRT in $file" }
}
```

The guest needs the protected M4 core in `C:\mihomo-test`, port 27891 free, no running core and no existing `MihomoM5` adapter. Use a guest administrator who can create local users and register tasks. Task Scheduler must be running and guest policy must permit batch logon for the temporary user (W-022). From an elevated Hyper-V management shell, [`.\scripts\Invoke-M5Vm.ps1 -Release -Credential (Get-Credential)`](../scripts/Invoke-M5Vm.ps1) connects to the running `mihomo` VM, checks the guest name, session and elevation, copies the service, CLI and harness (Meridian runs separately in the interactive desktop session), and runs the ignored test through PowerShell Direct. Omitting `-Release` selects the debug service and CLI.

For manual deployment, copy the three files beside the M4 core and use elevated PowerShell Direct in Session 0 on `DESKTOP-1RDAL33`. Run the following **only inside that guest**.

```powershell
$env:MIHOMO_VM_OS_TESTS = '1'
C:\mihomo-test\mihomo-m5-vm-tests.exe --ignored --exact full_stack_windows_guest --test-threads=1 --nocapture
```

The [M5 harness](../crates/backend/tests/m5_e2e_vm.rs) installs a private automatic-start service, checks the CLI and live LAN proxy round trip, and requires the named TUN adapter to come up with IPv4 and disappear after stop. It tests malformed requests and invalid regexes against a running generation, kills only the supervised PID, observes restoration and a new healthy PID, then checks the binary pin against a modified fixture copy. The cleanup guard retries journal recovery and service removal and preserves the fixture on cleanup failure.

The [cross-account stage](../crates/backend/tests/m5_e2e_vm/cross_account.rs) verifies the controller PID and shares both pipe names through a read-only fixture file. The [launcher](../crates/backend/tests/m5_e2e_vm/probe.ps1) grants and verifies `SeBatchLogonRight` for the temporary user SID alone, then registers a limited password task with no triggers. The harness embeds the [LSA helper](../crates/backend/tests/m5_e2e_vm/BatchLogon.cs) for offline compilation with Windows PowerShell 5.1 `Add-Type`. The task runs the same `full_stack_windows_guest` entry point with `M6_PROBE_MODE=1`. This is the only ignored test in the binary, so `--ignored` alone also runs the full suite once.

The child verifies its SID, standard-user groups and batch logon, reads the probe executable and replaces a scratch file. It then requires Win32 error 5 for both pipe opens and for creation, write, overwrite, replacement and deletion in the inbox, runtime and install directories. The launcher waits up to 30 seconds, captures `scratch\probe.out` and `scratch\probe.err`, and checks the exit code and success marker. Its cleanup unregisters the task, revokes and verifies removal of the batch right, then deletes the account by SID. The Rust guard repeats cleanup after a failure or timeout. The parent checks unchanged files and PIDs, owner access and a clean stop.

### Dependencies

- **Desktop** uses GPUI 0.3.0 and its Windows platform with default features disabled, `time` for local timestamps and Unicode segmentation for editing. The `visual-tests` feature enables GPUI test support and PNG export.
- **Foundation** uses Tokio I/O and timers, Serde and `serde_json` for typed wire data, `thiserror` for stable errors, `uuid` for connection IDs, `url` for parsed sources and `hex` for fixed-width digests.
- **Windows** uses `windows` for generated bindings and `windows-service` for SCM. Resolve `FOLDERID_LocalAppData` via `SHGetKnownFolderPath` or detect portable `<exe_dir>/data` for user files only. Respect HKCU Run and StartupApproved. Use `INetFwPolicy2` and FirewallAPI network isolation calls for scoped, idempotent changes.
- **Config** uses `granit-parser` for bounded events, `serde-saphyr` for YAML emission and `fancy-regex` for filter and rule checks. Force `geo-auto-update: false` and `ntp.write-to-system: false`, default `find-process-mode` to `strict` and require explicit DNS upstreams. Always emit `tun.enable`, default to [`mips`](https://raw.githubusercontent.com/MetaCubeX/mihomo/v1.19.36/constant/tun.go) and accept an optional nonzero MTU. Enabled TUN forces DNS on and adds `any:53` only when no wildcard port-53 target exists.
- **Controller** uses Hyper 1 with `hyper-util` and the Tokio adapter of `async-tungstenite` over the injected stream. Drop the initial zero memory sample on each connection and require connection intervals ≥100 ms.
- **Updater** uses streaming `reqwest` with rustls and `sha2`. Accept only approved HTTPS origins and authenticated manifests. Enforce independent size caps, exact byte count and mandatory SHA-256. Stage on the target volume, stop and wait, back up, atomically replace and health-check. Restore backup and trusted pin on failure. Never use live `/upgrade` or `/upgrade/geo`.
- **Operations** use `tracing` for redacted structured events and an exact argument match for the four service commands. Host tests use isolated fixtures and local mocks. The optional visual suite uses hidden GPUI windows on a real desktop. Real OS tests require both `#[ignore]` and `std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1")`, exclusively inside the Hyper-V VM.
