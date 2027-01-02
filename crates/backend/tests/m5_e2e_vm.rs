//! Windows 11 guest only. All three binaries and the pinned core live in C:\mihomo-test.
#![cfg(windows)]
#![forbid(unsafe_code)]

#[path = "m5_e2e_vm/cross_account.rs"]
mod cross_account;
#[path = "m5_e2e_vm/tun_recovery.rs"]
mod tun_recovery;

use mihomo_backend::{
    Backend, BackendConfig, Error, ErrorCode, WinInetBackend,
    config::TunStack,
    lifecycle::{BackendState, CoreState},
    windows::{ProxyOwnership, ProxySettings, ServiceStatus},
};
use mihomo_contract::{
    ipc::{
        Envelope, FRAME_TIMEOUT, REQUEST_TIMEOUT, Request, RequestId, Response, read_frame,
        write_frame,
    },
    update::Sha256Digest,
};
use mihomo_platform::{
    paths::{self, ProtectedDirectory},
    pipe,
    proxy::{SystemProxyManager, WinInet},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Seek, Write},
    num::NonZeroU32,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const ROOT: &str = r"C:\mihomo-test";
const PIN: &str = "34b3b52480a079e496e44b0058ad0b29b6e5f3c873970b2764a429837494028a";
const PORT: &str = "27891";
const SERVER: &str = "127.0.0.1:27891";
const PROFILE: &str = r"
x-selector: &selector
  type: select
  proxies: [DIRECT, REJECT]
proxy-groups:
  - { <<: *selector, name: vm-select }
dns:
  nameserver: ['https://1.1.1.1/dns-query', 'tls://1.1.1.1:853']
tun:
  device: MihomoM5
  auto-detect-interface: true
rules: ['MATCH,vm-select']
";

// Keep child stderr out of PowerShell remoting and stdout clean for --json.
// Files avoid blocking on either stream while waiting for the child.
fn checked(cmd: &mut Command) -> Result<String> {
    let mut out = tempfile::tempfile()?;
    let mut err = tempfile::tempfile()?;
    let mut child = cmd
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?)
        .spawn()?;
    // Keep embedded PowerShell scripts out of failure messages.
    let program = cmd.get_program().display();
    let start = Instant::now();
    let failure = loop {
        if let Some(status) = child.try_wait()? {
            break (!status.success()).then(|| format!("failed ({status})"));
        }
        if start.elapsed() > Duration::from_secs(135) {
            child.kill()?;
            child.wait()?;
            break Some("timed out".to_owned());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    out.rewind()?;
    let mut bytes = Vec::new();
    out.read_to_end(&mut bytes)?;
    let output = String::from_utf8_lossy(&bytes).into_owned();
    if let Some(reason) = failure {
        err.rewind()?;
        bytes.clear();
        err.read_to_end(&mut bytes)?;
        let diagnostics = String::from_utf8_lossy(&bytes);
        return Err(format!("{program} {reason}\n{output}\n{diagnostics}").into());
    }
    Ok(output)
}

#[test]
fn checked_keeps_json_clean_and_reports_both_streams_on_failure() -> Result<()> {
    let run = |code: &str| {
        checked(Command::new("cmd.exe").args([
            "/d",
            "/c",
            &format!("echo 42&echo diagnostic 1>&2&exit /b {code}"),
        ]))
    };
    assert_eq!(run("0")?.trim(), "42");
    let error = run("7").unwrap_err().to_string();
    assert!(error.contains("42") && error.contains("diagnostic"));
    Ok(())
}

fn powershell(script: &str) -> Command {
    let mut cmd = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &format!("$ErrorActionPreference='Stop'; {script}"),
    ]);
    cmd
}

fn ps(script: &str) -> Result<String> {
    checked(&mut powershell(script))
}

fn no_cores() -> Result<()> {
    ps(
        "if ([Diagnostics.Process]::GetProcessesByName('mihomo').Length) {throw 'surviving mihomo.exe'}",
    )?;
    Ok(())
}

fn adapter(present: bool) -> Result<()> {
    let check = if present {
        "$nic -and $nic.Status -eq 'Up' -and (Get-NetIPAddress -InterfaceIndex $nic.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue)"
    } else {
        "!$nic"
    };
    ps(&format!(
        r"
        for ($i=0; $i -lt 40; ++$i) {{
            $nic=Get-NetAdapter -IncludeHidden | Where-Object Name -eq 'MihomoM5'
            if ({check}) {{exit 0}}
            Start-Sleep -Milliseconds 250
        }}
        throw 'unexpected MihomoM5 adapter state'
    "
    ))?;
    Ok(())
}

fn acl(path: &Path, args: &[&str]) -> Result<()> {
    checked(
        Command::new(r"C:\Windows\System32\icacls.exe")
            .arg(path)
            .args(args),
    )?;
    Ok(())
}

fn protect(path: &Path) -> Result<()> {
    acl(path, &["/setowner", "*S-1-5-32-544"])?;
    acl(
        path,
        &[
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
        ],
    )?;
    ProtectedDirectory::pin(path)?;
    Ok(())
}

struct Guest {
    dir: tempfile::TempDir,
    config: BackendConfig,
    installed: bool,
}

impl Guest {
    fn provision(root: &ProtectedDirectory) -> Result<Self> {
        let pin: Sha256Digest = serde_json::from_value(json!(PIN))?;
        let binary = root.verify_binary(pin)?;
        let dir = tempfile::Builder::new()
            .prefix("MihomoM5-")
            .tempdir_in(root.path())?;
        let home = dir.path();
        protect(home)?;
        let name = home
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("fixture name")?
            .to_owned();
        let sid = pipe::current_user_sid()?;
        let config = BackendConfig {
            pipe_name: format!(r"\\.\pipe\{name}"),
            service_name: name,
            data_dir: home.join("user"),
            inbox_dir: home.join("inbox"),
            ..BackendConfig::discover()?
        };
        let runtime = home.join("runtime");
        let install = home.join("install");
        let assets = home.join("assets");
        for path in [&runtime, &install, &assets, &config.inbox_dir] {
            fs::create_dir(path)?;
            protect(path)?;
        }
        acl(&config.inbox_dir, &["/grant", &format!("*{sid}:(WD)")])?;
        let exe = home.join("mihomo-service.exe");
        let core = install.join("mihomo.exe");
        fs::copy(binary.path(), &core)?;
        fs::copy(root.path().join("mihomo-service.exe"), &exe)?;
        let policy = home.join("policy.json");
        fs::write(
            &policy,
            serde_json::to_vec(&json!({
                "owner_sid":sid,"service_name":config.service_name,"pipe_name":config.pipe_name,
                "session_mode":{"exact_session":0},"install_dir":install,"runtime_dir":runtime,
                "assets_dir":assets,"inbox_dir":config.inbox_dir,"pinned_core_sha256":PIN
            }))?,
        )?;
        for file in [&exe, &core, &policy] {
            acl(file, &["/setowner", "*S-1-5-32-544"])?;
        }
        ProtectedDirectory::pin(&install)?.verify_binary(pin)?;
        Ok(Self {
            dir,
            config,
            installed: false,
        })
    }

    fn service(&self) -> Command {
        Command::new(self.dir.path().join("mihomo-service.exe"))
    }

    fn install(&mut self) -> Result<()> {
        let name = &self.config.service_name;
        checked(
            self.service()
                .args(["install", "--name", name, "--policy"])
                .arg(self.dir.path().join("policy.json"))
                .arg("--auto-start"),
        )?;
        self.installed = true;
        checked(Command::new(r"C:\Windows\System32\sc.exe").args(["start", name]))?;
        ps(&format!(
            r#"
            (Get-Service -Name '{name}').WaitForStatus('Running',[timespan]::FromSeconds(30))
            $s=Get-CimInstance Win32_Service -Filter "Name='{name}'"
            if ($s.StartMode -ne 'Auto' -or $s.StartName -ne 'LocalSystem') {{throw 'unexpected SCM settings'}}
        "#
        ))?;
        pipe::service_pid(name)?;
        Ok(())
    }

    fn uninstall(&mut self) -> Result<()> {
        if self.installed {
            checked(
                self.service()
                    .args(["uninstall", "--name", &self.config.service_name]),
            )?;
            self.installed = false;
        }
        Ok(())
    }

    fn cli(&self, args: &[&str]) -> Result<Value> {
        let c = &self.config;
        let output = checked(
            Command::new(Path::new(ROOT).join("mihomo-ctl.exe"))
                .args([
                    "--json",
                    "--service-name",
                    &c.service_name,
                    "--pipe-name",
                    &c.pipe_name,
                    "--data-dir",
                ])
                .arg(&c.data_dir)
                .arg("--inbox-dir")
                .arg(&c.inbox_dir)
                .args(args),
        )?;
        Ok(serde_json::from_str(&output)?)
    }

    fn cli_flow(&self, initial: &ProxySettings) -> Result<()> {
        let raw = self.dir.path().join("source.yaml");
        fs::write(&raw, PROFILE)?;
        self.cli(&[
            "profile",
            "import",
            "--mode",
            "preserve",
            "work.yaml",
            "Work",
            raw.to_str().ok_or("fixture path")?,
        ])?;
        self.cli(&[
            "settings",
            "set",
            "--mixed-port",
            PORT,
            "--primary-dns",
            "1.1.1.1",
            "--tun-enable",
            "false",
        ])?;
        let compiled = self.cli(&["profile", "compile", "work.yaml"])?;
        let compiled = compiled.as_str().ok_or("compiled YAML")?;
        assert!(compiled.contains("https://1.1.1.1/dns-query") && !compiled.contains("x-selector"));
        self.cli(&["core", "validate", "work.yaml"])?;
        let status = self.cli(&["core", "start", "work.yaml"])?;
        assert!(status["core"]["running"]["pid"].is_number());
        assert!(self.cli(&["uwp", "list"])?.is_array());
        assert_eq!(self.cli(&["core", "version"])?["version"], "v1.19.36");
        for (cmd, name) in [("list", "DIRECT"), ("groups", "vm-select")] {
            let v = self.cli(&["proxy", cmd])?;
            assert!(
                v.as_array()
                    .is_some_and(|a| a.iter().any(|p| p["name"] == name))
            );
        }
        assert!(
            self.cli(&["rules", "list"])?
                .as_array()
                .is_some_and(|a| !a.is_empty())
        );
        assert!(
            self.cli(&["stream", "traffic", "--count", "1"])?["upload_bytes_per_second"]
                .is_number()
        );
        assert!(
            self.cli(&["stream", "memory", "--count", "1"])?["in_use_bytes"]
                .as_u64()
                .is_some_and(|v| v > 0)
        );
        self.cli(&["sysproxy", "enable"])?;
        let live = WinInet.query(None)?;
        assert_eq!(live.flags & 2, 2);
        assert_eq!(live.server.as_deref(), Some(SERVER));
        assert_eq!(self.cli(&["core", "stop"])?["core"], "stopped");
        assert_eq!(&WinInet.query(None)?, initial);
        self.cli(&["sysproxy", "disable"])?;
        no_cores()
    }

    async fn authenticated(&self) -> Result<tokio::net::windows::named_pipe::NamedPipeClient> {
        let c = &self.config;
        let start = Instant::now();
        let mut io = loop {
            match pipe::connect_service_at(&c.service_name, &c.pipe_name) {
                Err(e) if pipe::busy(&e) && start.elapsed() < FRAME_TIMEOUT => {
                    sleep(Duration::from_millis(25)).await;
                }
                result => break result?,
            }
        };
        write_frame(&mut io, &Envelope::new(RequestId::MIN, Request::Hello)).await?;
        assert_eq!(
            read_frame::<Response>(&mut io, FRAME_TIMEOUT).await?,
            Some(Envelope::new(RequestId::MIN, Response::Hello))
        );
        Ok(io)
    }

    async fn reject_bad_candidates(&self, b: &Backend, before: NonZeroU32) -> Result<()> {
        // Bypass CLI validation to exercise the privileged decoder itself.
        let mut io = self.authenticated().await?;
        let payload = br#"{"version":2,"id":2,"body":{"reload":{"config":"../work.yaml"}}}"#;
        let mut frame = u32::try_from(payload.len())?.to_be_bytes().to_vec();
        frame.extend_from_slice(payload);
        io.write_all(&frame).await?;
        match timeout(FRAME_TIMEOUT, io.read_u8()).await? {
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof || pipe::disconnected(&e) => {}
            other => return Err(format!("traversal frame did not close pipe {other:?}").into()),
        }
        assert_eq!(pid(b.service_status().await?)?, before);
        let config = "invalid.yaml".parse()?;
        paths::publish_inbox(
            &self.config.inbox_dir,
            &config,
            br"
mixed-port: 27891
mode: rule
tun: {enable: false}
dns: {nameserver: ['tls://1.1.1.1:853']}
proxy-groups:
  - {name: bad, type: select, proxies: [DIRECT], filter: '['}
rules: ['MATCH,bad']
",
        )?;
        let mut io = self.authenticated().await?;
        let id = RequestId::new(2).ok_or("id")?;
        write_frame(&mut io, &Envelope::new(id, Request::Reload { config })).await?;
        assert_eq!(
            read_frame::<Response>(&mut io, REQUEST_TIMEOUT).await?,
            Some(Envelope::new(id, Response::Error(ErrorCode::InvalidConfig)))
        );
        assert_eq!(pid(b.service_status().await?)?, before);
        assert_eq!(b.core_version().await?.version, "v1.19.36");
        Ok(())
    }

    async fn tun_and_crash(&self, initial: &ProxySettings) -> Result<()> {
        let mut b = Backend::open(self.config.clone()).await?;
        // W-023: a second enumeration on another connection must work. With
        // the default policy even a no-op set must be denied before launch.
        if let Some(app) = b.list_uwp_loopback().await?.first() {
            assert!(matches!(
                b.set_uwp_loopback(app.id, app.status.exempt).await,
                Err(Error::Service(ErrorCode::AccessDenied))
            ));
        }
        let name = "work.yaml".parse()?;
        b.update_settings(|r, _| {
            r.tun.enable = true;
            r.tun.stack = TunStack::Mips;
            r.tun.auto_route = true;
        })?;
        let before = pid(b
            .start_profile(&name)
            .await
            .map_err(|e| format!("TUN start: {e}"))?)?;
        adapter(true)?;
        let reloaded = b
            .reload_active()
            .await
            .map_err(|e| format!("TUN reload: {e}"))?;
        assert_eq!(pid(reloaded)?, before);
        adapter(true)?;
        self.reject_bad_candidates(&b, before).await?;
        cross_account::verify(self, &b, before).await?;
        assert_eq!(b.stop_core().await?.core, Some(CoreState::Stopped));
        no_cores()?;
        adapter(false)?;

        b.update_settings(|r, _| r.tun.enable = false)?;
        let first = pid(b
            .start_profile(&name)
            .await
            .map_err(|e| format!("watchdog start: {e}"))?)?;
        b.enable_system_proxy().await?;
        b.start_monitor()?;
        let mut states = b.backend_state();
        timeout(
            REQUEST_TIMEOUT,
            states.wait_for(|s| *s == BackendState::Ready),
        )
        .await??;
        assert_eq!(WinInet.query(None)?.server.as_deref(), Some(SERVER));
        checked(Command::new(r"C:\Windows\System32\taskkill.exe").args([
            "/F",
            "/FI",
            "IMAGENAME eq mihomo.exe",
            "/PID",
            &first.to_string(),
        ]))?;
        let start = Instant::now();
        let mut restored = false;
        loop {
            if start.elapsed() > REQUEST_TIMEOUT {
                return Err("watchdog recovery timeout".into());
            }
            let live = b.system_proxy_status()?;
            if live.ownership == ProxyOwnership::Unowned && live.current == *initial {
                restored = true;
            }
            if let Some(CoreState::Running { pid, .. }) = b.service_status().await?.core
                && pid != first
                && live.ownership == ProxyOwnership::Owned
                && live.current.server.as_deref() == Some(SERVER)
            {
                assert!(restored, "no observed lossless restoration during crash");
                println!("watchdog restarted {first} as {pid}");
                break;
            }
            sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(b.core_version().await?.version, "v1.19.36");
        b.shutdown(true).await?;
        assert_eq!(&WinInet.query(None)?, initial);
        no_cores()?;

        // Alter only the fixture copy while stopped. Keep the original pin.
        fs::OpenOptions::new()
            .append(true)
            .open(self.dir.path().join("install/mihomo.exe"))?
            .write_all(b"tampered")?;
        let b = Backend::open(self.config.clone()).await?;
        assert!(matches!(
            b.start_profile(&name).await,
            Err(Error::Service(ErrorCode::IntegrityFailure))
        ));
        no_cores()
    }
}

fn pid(status: ServiceStatus) -> Result<NonZeroU32> {
    match status.core {
        Some(CoreState::Running { pid, .. }) => Ok(pid),
        other => Err(format!("expected running core, got {other:?}").into()),
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        let path = self.config.data_dir.join("proxy-journal.json");
        if let Err(e) = SystemProxyManager::new(WinInet, path, None).and_then(|mut m| m.recover()) {
            self.dir.disable_cleanup(true);
            eprintln!(
                "proxy recovery failed, retained {} ({e})",
                self.dir.path().display()
            );
        }
        if let Err(e) = self.uninstall() {
            self.dir.disable_cleanup(true);
            eprintln!(
                "SCM cleanup failed, retained {} ({e})",
                self.dir.path().display()
            );
        }
    }
}

fn require_guest() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    let identity = powershell(
        r"
        [Environment]::MachineName
        [Diagnostics.Process]::GetCurrentProcess().SessionId
        if ($env:M6_PROBE_MODE -eq '1') {
            $groups = [Security.Principal.WindowsIdentity]::GetCurrent().Groups.Value
            if ('S-1-5-32-544' -in $groups -or 'S-1-5-32-545' -notin $groups) {
                throw 'Expected a standard Users token'
            }
            if ('S-1-5-3' -notin $groups) { throw 'Expected a batch logon token' }
        }
    ",
    )
    .output()?;
    assert!(
        identity.status.success(),
        "guest token check failed: {}",
        String::from_utf8_lossy(&identity.stderr)
    );
    assert_eq!(
        std::str::from_utf8(&identity.stdout)?
            .lines()
            .collect::<Vec<_>>(),
        ["DESKTOP-1RDAL33", "0"]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "full-stack Windows SCM/TUN/WinINet E2E; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
async fn full_stack_windows_guest() -> Result<()> {
    require_guest()?;
    if std::env::var("M6_PROBE_MODE").as_deref() == Ok("1") {
        return cross_account::standard_user_probe();
    }
    let root = ProtectedDirectory::pin(Path::new(ROOT))?;
    no_cores()?;
    adapter(false)?;
    let initial = WinInet.query(None)?;
    let mut guest = Guest::provision(&root)?;
    guest.install()?;
    guest.cli_flow(&initial)?;
    tun_recovery::run(&guest, &initial).await?;
    guest.tun_and_crash(&initial).await?;
    guest.uninstall()?;
    no_cores()?;
    adapter(false)?;
    assert_eq!(WinInet.query(None)?, initial);
    Ok(())
}
