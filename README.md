# Mihomo Windows backend

On Windows 11, `mihomo-ctl` imports and refreshes remote subscriptions through `mihomo-backend` and `mihomo-subscription` in the user session. This Rust workspace targets mihomo v1.19.36. The backend stores complete profiles as raw YAML. For proxy fragments and share links, the subscription crate builds a runnable profile with selection groups and rules that need no GeoIP database. The standalone `mihomo-outbound` crate also converts local share links and subscription text into JSON or YAML proxy lists.

The GUI or CLI runs as the enrolled user. It talks to a `LocalSystem` service through an authenticated local named pipe. The service verifies the core's SHA-256, runs `mihomo -t`, supervises the core in a kill-on-close Job Object and brokers its private controller pipe. WinINet proxy ownership stays in the user session.

| Crate | Responsibility |
| --- | --- |
| [mihomo-backend](crates/backend) | GUI API, profile activation, monitoring and proxy recovery |
| [mihomo-ctl](crates/ctl) | Headless client and JSON output |
| [mihomo-service](crates/service) | SCM, authorization, core lifecycle and watchdog |
| [mihomo-contract](crates/contract) | Validated types, IPC frames and sessions |
| [mihomo-platform](crates/platform) | Win32 adapters, ACLs, pipes, jobs and OS integration |
| [mihomo-config](crates/config) | Profile store, layered YAML compilation and policy |
| [mihomo-outbound](crates/outbound) | Typed outbound models, share-link parsing and JSON/YAML serialization |
| [mihomo-subscription](crates/subscription) | User-session subscription fetching, metadata, profile synthesis and refresh deadlines |
| [mihomo-controller](crates/controller) | Typed REST calls and WebSocket streams |
| [mihomo-updater](crates/updater) | Verified downloads, atomic replacement and rollback |

See [architecture and provisioning](docs/ARCHITECTURE.md) and [Windows and core pitfalls](docs/PITFALLS.md).

## GUI integration

Depend only on `mihomo-backend` from this workspace. Run on Tokio with I/O and timers enabled. This example ends the session after one sample. A GUI keeps the backend and subscription alive until exit.

```rust
use mihomo_backend::{Backend, BackendConfig, ConfigName, controller::Traffic};

async fn sample(yaml: &[u8]) -> Result<Traffic, Box<dyn std::error::Error>> {
    let mut config = BackendConfig::discover()?;
    config.single_instance_name = Some("MihomoBackend".into());
    let mut backend = Backend::open(config).await?;
    backend.start_monitor()?;
    let name: ConfigName = "work.yaml".parse()?;
    backend.import_profile(&name, "Work", yaml)?;
    backend.start_profile(&name).await?;
    let mut traffic = backend.subscribe_traffic();
    let sample = traffic.recv().await;
    backend.shutdown(true).await?;
    Ok(sample?)
}
```

`shutdown(true)` restores the owned proxy and stops the core. Use `false` to leave the core running. User data defaults to `%LOCALAPPDATA%\Mihomo` or an existing `data` directory beside the client.

### Remote profiles

Use `backend.import_subscription(&name, url, Some("Work"), SubscriptionImportOptions::default()).await?` to import a remote profile. Import `SubscriptionImportOptions` from `mihomo_backend`. Keep the subscription URL private. Use `get_subscription` or `list_subscriptions` for the masked URL, usage and next refresh time.

`start_monitor` checks for due subscriptions at startup and every minute after a batch finishes. The user interval takes precedence over the provider hint, with a 15-minute minimum. Without either interval, refresh manually with `refresh_subscription`. A successful update reloads the matching running profile. If the service rejects the reload, the downloaded profile remains saved for inspection.

## Service provisioning

On the deployment machine, use an elevated administrator account. Put the release service in `C:\Program Files\Mihomo`, the verified `mihomo.exe` in `install_dir` and the following UTF-8 policy in `C:\ProgramData\Mihomo\private\policy.json`. Replace the SID with the intended console user's SID and verify the digest against your trusted core. The example pins the v1.19.36 test binary.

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

Create the directories first on a fixed local drive. Use SYSTEM or Administrators ownership and protected ACLs granting only those principals inheritable full control. Block inherited user writes and keep the directory chain free of reparse points. Grant the enrolled SID **create files only** (`WD`, this folder only) on the inbox. Keep the client in a user-readable location.

```powershell
$service = 'C:\Program Files\Mihomo\mihomo-service.exe'
& $service install --name MihomoWinService --policy 'C:\ProgramData\Mihomo\private\policy.json' --auto-start
Start-Service -Name MihomoWinService
```

## CLI

Run as the enrolled console user. Settings take effect on start or reload. Clearing the MTU removes the runtime override.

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

### Remote subscriptions

With the provider URL in `MIHOMO_SUBSCRIPTION_URL`, import a profile, list subscriptions and refresh one or all due profiles. Summaries mask the source URL. Keep the command line private because it contains the expanded URL.

```powershell
.\mihomo-ctl.exe profile import-url remote.yaml "$env:MIHOMO_SUBSCRIPTION_URL" --display-name Work --interval-minutes 60
.\mihomo-ctl.exe --json profile subscriptions
.\mihomo-ctl.exe profile update remote.yaml
.\mihomo-ctl.exe --json profile update --due
```

Use `profile update --all` to include profiles with automatic updates disabled. Both batch commands print every outcome to stdout and exit with code 1 if any refresh failed. See [subscription commands](docs/ARCHITECTURE.md#subscription-commands) for proxy and schedule options.

## Build and verify

Use Rust 1.101+ with the MSVC toolchain and Visual Studio C++ Build Tools. The outbound generator check requires Python 3.10+. Run these host-safe checks from the workspace root.

```powershell
python crates/outbound/tools/generate.py --check
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --release -p mihomo-service -p mihomo-ctl
$env:RUSTDOCFLAGS = '-D warnings'
cargo doc --workspace --no-deps
```

**Never run ignored tests or launch the core on the host.** The [subscription guest test](docs/ARCHITECTURE.md#subscription-layer-2-guest-verification) checks all three subscription formats with the real kernel in empty directories.

Follow the [guest build and import checks](docs/ARCHITECTURE.md#milestone-5-guest-verification) to stage `target\mihomo-m5-vm-tests.exe`. From elevated Hyper-V PowerShell, run `.\scripts\Invoke-M5Vm.ps1 -Release -Credential (Get-Credential)` for the isolated `mihomo` VM (`DESKTOP-1RDAL33`). Only the guest sets `MIHOMO_VM_OS_TESTS=1`. The full-stack run covers SCM, TUN, cross-account access denials, crash recovery, WinINet restoration and core tampering.
