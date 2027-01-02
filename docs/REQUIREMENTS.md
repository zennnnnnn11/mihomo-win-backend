# Meridian architectural contract

This contract covers the Windows 11 desktop client, CLI and backend for mihomo v1.19.36. The first backend milestone accepted only local YAML. The current workspace also owns the GPUI interface, remote subscriptions, share-link conversion and scheduled refresh. See the [workspace and build instructions](../README.md) and [implementation boundaries](ARCHITECTURE.md#dependency-graph).

## Process ownership

| Owner | Required behavior |
| --- | --- |
| Meridian (`mihomo-app`) | Run as the enrolled user. Keep blocking work off GPUI, serialize mutations and display confirmed state. Support isolated preview, silent sign-in, single-instance activation and close to tray. |
| `mihomo-ctl` | Expose the shared backend through typed commands, JSON output and bounded stream samples. Return a failing exit code for failed operations, including partial batch failure. |
| `mihomo-backend` | Own user settings, profile storage, subscription credentials, controller requests through the service, monitoring, WinINet recovery and per-user autostart. Resolve portable `data` or Known Folder LocalAppData independently of protected service paths. |
| `mihomo-service` | Run under SCM as `LocalSystem`. Authorize operations, supervise the pinned core, broker the private controller and own privileged Windows changes and verified updates. |

## Trust and lifecycle

- Accept the enrolled owner's active physical or remote desktop, including Hyper-V Enhanced Session. Deny Session 0 except under explicit exact-session policy. Restore the proxy on connection loss and recover monitoring after an authenticated reconnect.
- Keep uninstall data by default. Explicit purge must preserve unknown user files, refuse pending proxy recovery and avoid following reparse points. Present actionable Chinese setup failures only on a full interactive desktop. Quiet runs must log without prompting.
- Authenticate both ends of the local service pipe. Enforce the enrolled SID, session policy, bounded versioned frames, typed replies and request ordering. Recheck authorization on long-lived streams. Reconcile uncertain mutations before retrying.
- Accept only validated names and typed operations across the [privilege boundary](ARCHITECTURE.md#privilege-boundary). Keep executable paths, launch arguments, controller injection, asset origins and trusted digests under administrator control.
- Verify the core digest, run isolated `mihomo -t` preflight and supervise the live child in a kill-on-close Job Object. Serialize lifecycle changes and full reloads. Recover from crashes with bounded backoff. Stop cleanly on SCM stop, shutdown or preshutdown. Handle suspend, resume and network changes.
- Require matching IPC v2 peers. On start and reload, compare the child controller's mixed port, mode and TUN enable flag with the candidate before publishing Running. A successful mode change must survive a supervised restart. An uncertain mutation requires observation before retry.
- Use the child-bound named pipe for production controller traffic. Keep authenticated loopback transport in the controller library. Never expose arbitrary controller requests, partial TUN patches or the core's own restart and upgrade routes to clients.
- Journal the original WinINet state before takeover. Restore owned settings on loss of service or core, explicit exit and confirmed session end. Preserve external edits. Keep firewall and AppContainer changes policy-gated and scoped to the approved executable or package.
- Download only catalogued assets. Enforce origin, size and SHA-256 checks before replacement. Coordinate installation with the supervisor and roll back a failed replacement.

## Profiles and subscriptions

- Keep local and downloaded YAML byte for byte, including proxies-only fragments. Store a generated YAML source for share links. Default new GUI and CLI imports to `ExtractNodes` and legacy index entries without a mode to `Preserve`. Extraction requires usable inline outbounds. Only the desktop file picker retries in `Preserve` mode when none are available. Changing modes reuses verified bytes. Consult the service under the lifecycle lease to decide which profile to reload, including after a lost start reply.
- Accept plain or Base64-encoded proxy links in the desktop import drawer. Keep this draft separate from the remote subscription form. Save pasted links as a new local profile without fetching, scheduling refreshes or activating it.
- Keep independent YAML private to each profile. Validate it against the source, global layer and runtime before saving. Check the expected revision under lock, retain the latest independent layer across refresh, and remove it on deletion. Only reload a confirmed running target.
- Compile the chosen base, global override YAML, independent override YAML, runtime settings and security policy in that order. In each override, replace explicit `rules` first and then apply `prepend-rules` and `append-rules`. Insert appended rules ahead of a final MATCH. Bound shared inputs, expansion and output. Reject leftover directives at the service boundary.
- Preserve explicit DNS upstreams and bootstrap lists. A disabled GUI sniffer leaves lower layers intact. Preserve exclusion lists when enabled. Enforce controller isolation, provider path restrictions, DNS and TUN constraints, regex checks and disabled automatic geo updates and system clock writes. The service rechecks the candidate independently, injects private controller credentials and runs kernel preflight.
- Bundle verified desktop rule sets for offline preflight and first launch. Seed only missing HTTP cache files and preserve online updates across restarts and upgrades.
- Keep subscription transport and parsing in the user session. Bound redirects, wire bodies and decoded content. Mask URLs in summaries and keep credentials out of diagnostics. Convert proxy fragments and share links into runnable profiles without requiring a GeoIP database.
- Commit profiles and subscription metadata with recoverable writes. Reject stale refresh results. Keep the last good profile after fetch failure and report a saved profile separately from a failed reload.
- Limit a batch to three downloads in flight, then commit results in configuration name order. Recheck eligibility when starting each automatic request and revalidate the source before publishing. A successful same-name local replacement detaches the old subscription.
- Use one scheduler per monitored session. Meridian owns the earliest due deadline, including while suspended in the tray. An empty schedule needs no subscription timer.

## Desktop behavior

- Validate the entire profile edit before writing. Recover interrupted changes to the profile index, subscription record and saved selection together. Preserve unrelated settings and replay the exact committed subscription revision. Keep the stop command available during storage recovery and automatic restart backoff.
- Distinguish a confirmed stop from a transitional, failed or unreachable core. Report a saved change separately from its activation outcome.
- Let an explicit start replace a scheduled retry or recover from a failed launch. Preserve the failure reason and offer a stop retry after a stop timeout. Never replace a retained child.
- Show confirmed runtime values separately from saved preferences. Base runtime edits in the window and tray on the saved value so a failed reload can be reversed. Offer a reload for pending changes and distinguish unreadable state from a known mismatch. Keep foreground commands available while automatic downloads wait for network I/O.
- Provide Overview, Proxies, Profiles, Pipeline (配置组装), Rules, Activity and Preferences. Keep advanced configuration and DNS inspection in dismissible drawers. Support keyboard navigation, Windows IME input, reduced motion and system font fallback.
- Link each profile card to its independent editor. Show source counts, both override layers, runtime ownership, static conflict hints and a saved-only configuration viewer on Pipeline. Keep both drafts across disclosure changes. A target switch requires save, discard or cancel when dirty. Retain edits made after submission and protect drafts on external change or deletion. Support these interactions offline in preview.
- Stream telemetry only for Overview or the selected, unpaused Activity tab while the window is visible (shown and not minimized) and the core is running and connected. Keep streams open across keyboard focus changes. Bound retained history and virtualize large lists. Label Kernel Logs with the time offset used for the newest matching entry.
- Stop requesting animation frames at rest. Poll active asset progress only while Preferences is visible.
- With a working tray, release the window and graphics session on close. Keep the backend monitor and session recovery alive. Offer **仅退出应用** to leave the core running and **停止内核并退出** to exit only after a confirmed core stop. On stop failure, show the error and allow retry. Both actions leave the Windows service running. Preview must bypass live backend discovery, persisted settings, election and tray registration.

## Engineering and verification

Follow the [workspace lints](../Cargo.toml). Keep unsafe Rust inside `mihomo-platform` with safe interfaces, documented invariants and deterministic resource cleanup. Production code must propagate errors without `.unwrap()`, `.expect()` or `panic!()`.

Run the [host-safe gates](../README.md#build-and-verify) with isolated fixtures. Never launch the core or mutate host Windows settings. OS integration tests require both `#[ignore]` and `MIHOMO_VM_OS_TESTS=1` inside the isolated Hyper-V guest. Follow [W-005](PITFALLS.md#w-005-strict-host-isolation-rule-during-development--testing) and the [guest procedures](ARCHITECTURE.md#vm-verification).
