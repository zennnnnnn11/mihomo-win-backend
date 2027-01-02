# Clearway for Windows 11

Clearway is a GPUI 0.3.0 desktop client for mihomo v1.19.36. The desktop app and `mihomo-ctl` share a Rust backend in the user session. A `LocalSystem` service authenticates requests over a local named pipe, verifies the pinned core, runs `mihomo -t` and supervises the process in a kill-on-close Job Object. The user session owns profiles, subscription credentials and WinINet proxy settings.

**Upgrade together.** The desktop client, CLI and Windows service now use [IPC v2](docs/ARCHITECTURE.md#ipc-v2). Replace all three from the same build. A mixed v1/v2 pair rejects the handshake. Existing profile and preference files keep their formats.

During automatic retries, choose **立即启动** to start with saved settings or **启用** on another profile to switch directly. **取消重试** stops automatic recovery. If the core fails, Overview explains why. A stop timeout requires **重试停止** before another launch.

## Try the desktop client

Use Rust 1.101+ with the MSVC toolchain, Visual Studio C++ Build Tools and a Windows SDK. Run PowerShell from the workspace root.

```powershell
cargo run -p mihomo-app -- --preview
```

Preview uses in-memory fixtures. It skips service discovery, live profile storage, network requests, tray registration and single-instance election. Explore core controls and traffic, proxy groups and providers, profiles and YAML overrides, rules, connections and logs, and Windows preferences. DNS and subscription actions use offline examples.

In Profiles, choose **从链接导入**. Use **远程订阅** for a subscription URL or **节点链接** to paste one proxy link per line or a Base64-encoded list. Pasted links are visible in the editor. Clearway generates a local YAML profile without fetching a URL or scheduling updates. Leave the display name blank to use the first node’s name.

New desktop and CLI imports default to **Extract nodes**, which uses inline proxies with the [desktop base](crates/config/src/desktop.yaml). The desktop file picker retries in **Preserve** mode if there are no usable inline proxies. Older index entries without a mode also use **Preserve**. Clearway keeps local and downloaded YAML byte for byte. Switching modes reuses the stored source. Clearway checks which profile the service is running before reloading it.

Open **配置组装** to follow a profile from source through global YAML, independent YAML, interface settings and security checks. **配置订阅 → 独立覆写** opens that profile directly. The selector inspects a profile without activating it. If you switch with unsaved changes, choose **保存并切换**, **放弃更改** or **取消**. A refresh retains the saved independent override. Deleting its profile removes it.

Use `prepend-rules` and `append-rules` for lists of rule strings. Appends go before a final `MATCH` or at the end when there is no final catch-all. An explicit `rules` list replaces all earlier rules before the same layer’s additions. Use Ctrl+Tab to leave a YAML editor. The viewer compiles saved layers only and omits private service injection.

The CLI supports `profile set-override NAME FILE`, `profile show-override NAME` and `profile clear-override NAME`. Treat the output of `show-override` as sensitive.

The compiler gives independent YAML priority over global YAML, then applies runtime settings. Explicit DNS servers survive. A disabled GUI sniffer leaves the underlying policy intact. See [profile compilation](docs/ARCHITECTURE.md#profile-compilation) for routing, DNS and trust boundaries.

Clearway saves the name, compilation mode and subscription options together. If a reload fails, the saved edit survives. Runtime controls and tray checkmarks show saved preferences. Overview and the tray tooltip report the confirmed port, routing mode and TUN state. You can switch TUN back immediately.

To replace a remote subscription link, choose **编辑** and paste the new URL into **新订阅链接（可选）**. The field opens empty and masks input. Leave it blank to keep the current link. Saving keeps the downloaded profile. Choose **刷新** to fetch the new source immediately. The card shows the reason for a failed refresh and flags updates whose activation is still unconfirmed.

In **实时连接**, each connection shows the matched rule and its payload, such as `RuleSet(google)`, followed by the proxy chain. Search also matches the payload.

For **待应用**, choose **应用更改** in Overview, Preferences, the current profile card or the tray to apply the saved configuration. For **待确认**, Clearway could not compare the saved configuration with the running one. Check the local files and refresh status. **重启内核** uses the last accepted configuration.

Clearway refreshes due subscriptions while open or in the tray. The standalone outbound crate also converts local subscription text to JSON or YAML proxy lists.

**Host safety.** Use `--preview` on the development host. Never launch `mihomo.exe`, run ignored tests or exercise live Windows integrations there. Use the isolated Windows 11 guest for those checks.

## Build and verify

The generator check needs Python 3.10+. The visual suite needs an interactive Windows desktop with Direct3D 11. It renders hidden preview windows and checks input, layout, frame scheduling and window recreation.

```powershell
python crates/outbound/tools/generate.py --check
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p mihomo-app --all-targets --features visual-tests -- -D warnings
cargo test --workspace --locked
cargo test -p mihomo-app --features visual-tests
$env:RUSTDOCFLAGS = '-D warnings'
cargo doc --workspace --no-deps
cargo build --release -p mihomo-app -p mihomo-service -p mihomo-ctl
```

To save PNGs, set `$env:CLEARWAY_FRAME_DIR = Join-Path $PWD 'target\frames'` before running the visual suite. Release binaries go to `target\release\`.

### Offline Windows installer

From PowerShell 7.4+ with the .NET SDK and MSVC build tools, run `pwsh -NoProfile -ExecutionPolicy Bypass -File scripts\Build-Installer.ps1`. The [build](scripts/Build-Installer.ps1) verifies the pinned downloads, restores WiX 7.0.1 from the local cache and writes the MSI, offline `-Setup.exe` and `SHA256SUMS` under `target\installer\release`. Supply `-CertThumbprint` for Authenticode signing. Local builds default to unsigned.

Test Setup only in the isolated guest. Start as the intended user in an active local or remote desktop session and approve elevation when prompted. Setup supports upgrade, repair and removal. Uninstall keeps user data unless you clear the retention checkbox. See [packaged deployment](docs/ARCHITECTURE.md#packaged-deployment-boundary).

### Optional MiSans fonts

Clearway uses **MiSans by Xiaomi Inc.** Download the static TTFs from [Xiaomi's MiSans download and license page](https://hyperos.mi.com/font/en/download/). Keep the files local and untracked. Do not redistribute the font files with the binaries.

Place `MiSans-Regular.ttf`, `MiSans-Medium.ttf`, `MiSans-Semibold.ttf` and `MiSans-Bold.ttf` in the repository's `fonts\` directory for debug builds and tests. Stage them for a local release build with the following commands.

```powershell
$dest = New-Item -ItemType Directory -Force -Path .\target\release\fonts
foreach ($face in 'Regular','Medium','Semibold','Bold') {
    Copy-Item -LiteralPath ".\fonts\MiSans-$face.ttf" -Destination $dest.FullName
}
```

Clearway looks beside the executable in `fonts\` first. Only debug builds and tests also search the repository. Without private fonts it uses installed MiSans or falls back to Segoe UI Variable Text and Microsoft YaHei UI. Registration waits until the first window opens.

## Workspace

| Crate | Responsibility |
| --- | --- |
| [mihomo-app](crates/app) | Clearway desktop UI, tray lifecycle, preview and on-demand telemetry |
| [mihomo-backend](crates/backend) | Shared client API, profile activation, monitoring and proxy recovery |
| [mihomo-ctl](crates/ctl) | Headless client and JSON output |
| [mihomo-service](crates/service) | SCM, authorization, core lifecycle and watchdog |
| [mihomo-provision](crates/provision) | MSI provisioning, rollback and cleanup |
| [mihomo-contract](crates/contract) | Validated types, IPC frames and sessions |
| [mihomo-platform](crates/platform) | Win32 adapters, ACLs, pipes, jobs and OS integration |
| [mihomo-config](crates/config) | Profile store, layered YAML compilation and policy |
| [mihomo-outbound](crates/outbound) | Typed outbound models, share-link parsing and JSON/YAML serialization |
| [mihomo-subscription](crates/subscription) | User-session subscription fetching, metadata, profile synthesis and refresh deadlines |
| [mihomo-controller](crates/controller) | Typed REST calls and WebSocket streams |
| [mihomo-updater](crates/updater) | Verified downloads, atomic replacement and rollback |

See the [current contract](docs/REQUIREMENTS.md), [architecture](docs/ARCHITECTURE.md) and [implementation pitfalls](docs/PITFALLS.md).

## Live deployment and VM checks

In the isolated guest, follow [service provisioning](docs/ARCHITECTURE.md#service-provisioning-and-updates) as an administrator. Use a separate user-readable directory for the clients. In that directory, run one of these commands as the enrolled user in the interactive console session.

```powershell
.\mihomo-app.exe             # Open Clearway or focus the running instance
.\mihomo-app.exe --silent    # Start in the tray or leave an existing instance alone
```

`--silent` and `--preview` are mutually exclusive. With a registered tray, closing the window suspends graphics and telemetry. Monitoring and scheduled subscription refresh continue. User data defaults to `%LOCALAPPDATA%\Mihomo` or an existing `data\` directory beside the client.

The tray offers two ways to exit. Both restore the system proxy if Clearway owns it and leave the Windows service running.

- **仅退出应用** closes Clearway and leaves the core running. An active TUN interface stays up.
- **停止内核并退出** stops the core, including TUN, then closes Clearway once the service confirms the stop. If the stop fails or cannot be confirmed, Clearway shows the error and stays open for a retry.

For the automated backend run, follow the [guest prerequisites and harness build](docs/ARCHITECTURE.md#milestone-5-guest-verification) first. In elevated Hyper-V PowerShell on the host, run [`.\scripts\Invoke-M5Vm.ps1 -Release -Credential (Get-Credential)`](scripts/Invoke-M5Vm.ps1). The script stages the service, CLI and test harness and runs the full-stack test in the running `mihomo` guest (`DESKTOP-1RDAL33`). Only the guest sets `MIHOMO_VM_OS_TESTS=1`. [Desktop checks](docs/ARCHITECTURE.md#verification) and [subscription kernel checks](docs/ARCHITECTURE.md#subscription-layer-2-guest-verification) run separately.

## CLI

Run as the enrolled interactive user from the directory containing `mihomo-ctl.exe` and the input `profile.yaml`. Runtime settings take effect on start or reload. Clearing the MTU removes the runtime override.

```powershell
.\mihomo-ctl.exe profile import work.yaml Work .\profile.yaml
.\mihomo-ctl.exe settings set --mixed-port 7890 --tun-mtu 1400
.\mihomo-ctl.exe core validate work.yaml
.\mihomo-ctl.exe core start work.yaml
.\mihomo-ctl.exe --json stream traffic --count 3
.\mihomo-ctl.exe settings set --clear-tun-mtu
.\mihomo-ctl.exe core reload
.\mihomo-ctl.exe core stop
```

Both `profile import` and `profile import-url` default to `--mode extract-nodes`. Use `--mode preserve` to keep the source configuration’s groups and rules. Use `profile list` to inspect saved modes. Treat the output of `profile show` and `profile compile` as sensitive.

```powershell
.\mihomo-ctl.exe profile set-mode work.yaml extract-nodes
.\mihomo-ctl.exe profile compile work.yaml
.\mihomo-ctl.exe profile set-mode work.yaml preserve
```

### Remote subscriptions

With the provider URL in `MIHOMO_SUBSCRIPTION_URL`, import a profile, list subscriptions and refresh one or all due profiles. Summaries mask the source URL. Keep the command line private because it contains the expanded URL.

```powershell
.\mihomo-ctl.exe profile import-url remote.yaml "$env:MIHOMO_SUBSCRIPTION_URL" --display-name Work --interval-minutes 60
.\mihomo-ctl.exe --json profile subscriptions
.\mihomo-ctl.exe profile update remote.yaml
.\mihomo-ctl.exe --json profile update --due
```

Use `profile update --all` to include profiles with automatic updates disabled. Both batch commands print every outcome to stdout and exit with code 1 if any refresh failed. See [subscription commands](docs/ARCHITECTURE.md#subscription-commands) for proxy and schedule options.
