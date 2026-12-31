//! Elevated, isolated Hyper-V guest only. Keep both executables beside the pinned core.
#![cfg(windows)]
#![forbid(unsafe_code)]

use std::{
    error::Error,
    fs, io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use futures_util::{StreamExt, stream};
use mihomo_contract::{
    config::{ConfigName, RoutingMode},
    ipc::{
        Envelope, FRAME_TIMEOUT, REQUEST_TIMEOUT, Request, Response, Session, StreamEvent,
        StreamTopic, read_frame, write_frame,
    },
    lifecycle::{AppliedConfig, CoreState},
    windows::{FirewallRuleState, FirewallStatus, ServiceStatus},
};
use mihomo_platform::{
    firewall::Firewall,
    paths::{self, ProtectedDirectory},
    pipe,
};
use mihomo_service::scm;
use mihomo_updater::{
    Asset, Fetch, Fetcher, InstallHooks, Origins, Sha256Digest, StagedUpdate, UpdateFailure,
    UpdateManifest,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::{net::windows::named_pipe::NamedPipeClient, sync::watch, time::sleep};
use url::Url;
use windows_service::{
    service::{ServiceAccess, ServiceState},
    service_manager::{ServiceManager, ServiceManagerAccess},
};

const ROOT: &str = r"C:\mihomo-test";
const SHA: &str = "34b3b52480a079e496e44b0058ad0b29b6e5f3c873970b2764a429837494028a";
type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn digest(data: &[u8]) -> Sha256Digest {
    Sha256Digest(Sha256::digest(data).into())
}

fn icacls(path: &Path, args: &[&str]) -> Result<()> {
    let result = Command::new(r"C:\Windows\System32\icacls.exe")
        .arg(path)
        .args(args)
        .status()?;
    if !result.success() {
        return Err("fixture ACL failed".into());
    }
    Ok(())
}

fn protect(path: &Path) -> Result<()> {
    icacls(path, &["/setowner", "*S-1-5-32-544"])?;
    icacls(
        path,
        &[
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-32-544:(OI)(CI)F",
            "*S-1-5-18:(OI)(CI)F",
        ],
    )?;
    ProtectedDirectory::pin(path)?;
    Ok(())
}

fn no_cores() -> Result<()> {
    let result=Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
        .args(["-NoProfile","-NonInteractive","-Command",
            "$ErrorActionPreference='Stop'; if ([Diagnostics.Process]::GetProcessesByName('mihomo').Length -ne 0) {exit 1}"]).status()?;
    if !result.success() {
        return Err("unexpected surviving mihomo.exe".into());
    }
    Ok(())
}

struct Fixture {
    name: String,
    pipe: String,
    exe: PathBuf,
    policy: PathBuf,
    config: ConfigName,
}

fn provision(dir: &Path) -> Result<Fixture> {
    protect(dir)?;
    let suffix = format!(
        "{:016x}",
        getrandom::u64().map_err(|_| "random service name")?
    );
    let name = format!("MihomoM4-{suffix}");
    let pipe = format!(r"\\.\pipe\{name}");
    let sid = pipe::current_user_sid()?;
    let inbox = dir.join("inbox");
    let runtime = dir.join("runtime");
    let assets = dir.join("assets");
    for path in [&runtime, &inbox, &assets] {
        fs::create_dir(path)?;
        protect(path)?;
    }
    icacls(&inbox, &["/grant", &format!("*{sid}:(WD)")])?;
    let config: ConfigName = "work.yaml".parse()?;
    let settings = serde_json::from_value(json!({"mixed_port":27890,"primary_dns":"1.1.1.1"}))?;
    let raw = br"
proxy-groups:
  - { name: vm-select, type: select, proxies: [DIRECT, REJECT] }
dns:
  nameserver: ['tls://1.1.1.1:853']
rules: ['MATCH,vm-select']
";
    let candidate = inbox.join(&config);
    fs::write(&candidate, mihomo_config::compile(raw, &settings, None)?)?;
    icacls(&candidate, &["/setowner", &format!("*{sid}")])?;
    paths::open_inbox(&inbox, &sid, &config)?;
    let exe = dir.join("mihomo-service.exe");
    let policy = dir.join("policy.json");
    fs::copy(Path::new(ROOT).join("mihomo-service.exe"), &exe)?;
    let data = json!({"owner_sid":sid,"service_name":name,"pipe_name":pipe,
        "session_mode":{"exact_session":0},"install_dir":ROOT,"runtime_dir":runtime,
        "inbox_dir":inbox,"assets_dir":assets,"pinned_core_sha256":SHA,"allow_firewall":true});
    fs::write(&policy, serde_json::to_vec_pretty(&data)?)?;
    for path in [&exe, &policy] {
        icacls(path, &["/setowner", "*S-1-5-32-544"])?;
    }
    Ok(Fixture {
        name,
        pipe,
        exe,
        policy,
        config,
    })
}

struct Installed<'a> {
    fixture: &'a Fixture,
    firewall: bool,
    registered: bool,
}
impl Drop for Installed<'_> {
    fn drop(&mut self) {
        if self.registered
            && let Err(e) = scm::uninstall(&self.fixture.name)
        {
            eprintln!("service cleanup failed: {e}");
        }
        if self.firewall
            && let Ok(root) = ProtectedDirectory::pin(Path::new(ROOT))
        {
            let _ = Firewall::open(&root).and_then(|fw| fw.remove());
        }
    }
}

impl Fixture {
    fn install(&self) -> Result<Installed<'_>> {
        let exit = Command::new(&self.exe)
            .args(["install", "--name", &self.name, "--policy"])
            .arg(&self.policy)
            .status()?;
        if !exit.success() {
            return Err("install command failed".into());
        }
        Ok(Installed {
            fixture: self,
            firewall: false,
            registered: true,
        })
    }

    async fn start(&self) -> Result<()> {
        let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
        let service = manager.open_service(
            &self.name,
            ServiceAccess::QUERY_CONFIG | ServiceAccess::QUERY_STATUS | ServiceAccess::START,
        )?;
        let account = service
            .query_config()?
            .account_name
            .ok_or("service account")?;
        assert!(account.eq_ignore_ascii_case("LocalSystem"));
        service.start::<&str>(&[])?;
        let begin = Instant::now();
        loop {
            let status = service.query_status()?;
            if status.current_state == ServiceState::Running {
                return Ok(());
            }
            if status.current_state == ServiceState::Stopped || begin.elapsed() > REQUEST_TIMEOUT {
                return Err(format!("SCM startup failed {status:?}").into());
            }
            sleep(Duration::from_millis(100)).await;
        }
    }
}

struct Client {
    pipe: NamedPipeClient,
    session: Session,
    id: u64,
}
impl Client {
    async fn open(f: &Fixture) -> Result<Self> {
        let pid = pipe::service_pid(&f.name)?;
        let begin = Instant::now();
        let pipe = loop {
            match pipe::connect_service_at(&f.name, &f.pipe) {
                Ok(c) => break c,
                Err(e) if pipe::busy(&e) && begin.elapsed() < FRAME_TIMEOUT => {
                    sleep(Duration::from_millis(25)).await;
                }
                Err(e) => return Err(e.into()),
            }
        };
        pipe::verify_server(&pipe, pid)?;
        let mut client = Self {
            pipe,
            session: Session::default(),
            id: 0,
        };
        assert_eq!(client.rpc(Request::Hello).await?, Response::Hello);
        Ok(client)
    }

    async fn rpc(&mut self, request: Request) -> Result<Response> {
        self.id += 1;
        let frame = Envelope::new(NonZeroU64::new(self.id).ok_or("id")?, request);
        self.session.on_request(&frame)?;
        write_frame(&mut self.pipe, &frame).await?;
        let reply = read_frame::<Response>(&mut self.pipe, REQUEST_TIMEOUT)
            .await?
            .ok_or("unexpected EOF")?;
        self.session.on_response(&reply)?;
        if let Response::Error(e) = reply.body {
            return Err(format!("{:?}: {e}", frame.body).into());
        }
        Ok(reply.body)
    }

    async fn subscribe(f: &Fixture, topic: StreamTopic) -> Result<Self> {
        let mut client = Self::open(f).await?;
        assert_eq!(
            client.rpc(Request::Subscribe { topic }).await?,
            Response::Subscribed
        );
        Ok(client)
    }

    async fn next(&mut self) -> Result<StreamEvent> {
        let frame = read_frame::<StreamEvent>(&mut self.pipe, REQUEST_TIMEOUT)
            .await?
            .ok_or("stream closed")?;
        self.session.on_event(&frame)?;
        Ok(frame.body)
    }
}

fn firewall(state: FirewallRuleState) -> Response {
    Response::FirewallStatus(FirewallStatus {
        inbound_tcp: state,
        inbound_udp: state,
    })
}

async fn verify_mode_restart(
    c: &mut Client,
    config: ConfigName,
    initial: AppliedConfig,
) -> Result<()> {
    assert_eq!(initial.runtime.mixed_port.get(), 27890);
    assert_eq!(initial.runtime.mode, RoutingMode::Rule);
    assert!(!initial.runtime.tun_enabled);
    assert_eq!(
        c.rpc(Request::SetRoutingMode {
            mode: RoutingMode::Direct
        })
        .await?,
        Response::Applied
    );
    let Response::Status(ServiceStatus {
        core:
            Some(CoreState::Running {
                generation: 0,
                applied: patched,
                ..
            }),
        ..
    }) = c.rpc(Request::Status).await?
    else {
        return Err("mode patch unexpectedly replaced the generation".into());
    };
    assert_eq!(patched.runtime.mode, RoutingMode::Direct);
    assert_ne!(initial.digest, patched.digest);
    let Response::Status(ServiceStatus {
        core:
            Some(CoreState::Running {
                pid,
                generation: 0,
                applied: restarted,
                ..
            }),
        ..
    }) = c.rpc(Request::Restart).await?
    else {
        return Err("restart failed".into());
    };
    assert_eq!(restarted, patched);
    let Response::Status(ServiceStatus {
        core:
            Some(CoreState::Running {
                pid: after,
                generation: 1,
                applied: reloaded,
                ..
            }),
        ..
    }) = c.rpc(Request::Reload { config }).await?
    else {
        return Err("full reload did not advance the generation".into());
    };
    assert_eq!(pid, after);
    assert_eq!(reloaded, initial);
    Ok(())
}

async fn exercise(guard: &mut Installed<'_>) -> Result<()> {
    let f = guard.fixture;
    let config = f.config.clone();
    let mut c = Client::open(f).await?;
    assert!(matches!(
        c.rpc(Request::Status).await?,
        Response::Status(ServiceStatus {
            core: Some(CoreState::Stopped),
            ..
        })
    ));
    assert_eq!(
        c.rpc(Request::Validate {
            config: config.clone()
        })
        .await?,
        Response::Validated
    );
    let Response::Status(ServiceStatus {
        core: Some(CoreState::Running { applied, .. }),
        ..
    }) = c
        .rpc(Request::Start {
            config: config.clone(),
        })
        .await?
    else {
        return Err("not running".into());
    };
    assert!(
        matches!(c.rpc(Request::GetCoreVersion).await?,Response::CoreVersion(v) if v.version=="v1.19.36")
    );
    assert!(
        matches!(c.rpc(Request::GetProxies).await?,Response::Proxies(v) if v.iter().any(|p|p.name=="DIRECT"))
    );
    assert!(
        matches!(c.rpc(Request::GetGroups).await?,Response::Groups(v) if v.iter().any(|g|g.name=="vm-select"))
    );
    verify_mode_restart(&mut c, config, applied).await?;
    assert!(matches!(c.rpc(Request::GetRules).await?,Response::Rules(v) if !v.is_empty()));
    assert_eq!(c.rpc(Request::FlushDnsCache).await?, Response::Applied);
    drop(c);
    let mut traffic = Client::subscribe(f, StreamTopic::Traffic).await?;
    let mut memory = Client::subscribe(f, StreamTopic::Memory).await?;
    let mut events = Client::subscribe(f, StreamTopic::LifecycleEvents).await?;
    let (rates, usage) = tokio::try_join!(traffic.next(), memory.next())?;
    assert!(matches!(rates, StreamEvent::Traffic(_)));
    assert!(matches!(usage,StreamEvent::Memory(s) if s.in_use_bytes>0));
    let mut c = Client::open(f).await?;
    assert_eq!(
        c.rpc(Request::GetFirewallStatus).await?,
        firewall(FirewallRuleState::Missing)
    );
    guard.firewall = true;
    assert_eq!(
        c.rpc(Request::ApplyFirewall).await?,
        firewall(FirewallRuleState::Enabled)
    );
    assert_eq!(
        c.rpc(Request::GetFirewallStatus).await?,
        firewall(FirewallRuleState::Enabled)
    );
    assert_eq!(
        c.rpc(Request::RemoveFirewall).await?,
        firewall(FirewallRuleState::Missing)
    );
    guard.firewall = false;
    assert!(matches!(
        c.rpc(Request::ListUwpLoopback).await?,
        Response::UwpLoopback(_)
    ));
    assert!(matches!(
        c.rpc(Request::Stop).await?,
        Response::Status(ServiceStatus {
            core: Some(CoreState::Stopped),
            ..
        })
    ));
    loop {
        if events.next().await? == StreamEvent::Lifecycle(CoreState::Stopped) {
            break;
        }
    }
    no_cores()
}

#[test]
#[ignore = "installs Windows service / launches real mihomo.exe; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn scm_end_to_end() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "Hyper-V guest only"
    );
    let root = ProtectedDirectory::pin(Path::new(ROOT))?;
    let pin = digest(&fs::read(root.path().join("mihomo.exe"))?);
    assert_eq!(pin.to_string(), SHA);
    root.verify_binary(pin)?;
    no_cores()?;
    let dir = tempfile::tempdir_in(root.path())?;
    let f = provision(dir.path())?;
    let mut installed = f.install()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(f.start())?;
    runtime.block_on(exercise(&mut installed))?;
    scm::uninstall(&f.name)?;
    installed.registered = false;
    no_cores()?;
    Ok(())
}

struct Local(Vec<u8>);

#[allow(clippy::unused_async_trait_impl, reason = "offline guest fixture")]
impl Fetcher for Local {
    async fn get(&self, _: &Url) -> mihomo_updater::Result<Fetch> {
        let chunks = self
            .0
            .chunks(65536)
            .map(|s| Ok(s.to_vec()))
            .collect::<Vec<_>>();
        Ok(Fetch::Body {
            length: Some(self.0.len() as u64),
            chunks: stream::iter(chunks).boxed(),
        })
    }
}

struct CopyHooks {
    dir: ProtectedDirectory,
    pin: Sha256Digest,
    fail: bool,
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "the staging copy is never launched"
)]
impl InstallHooks for CopyHooks {
    async fn stop_and_wait(&mut self) -> io::Result<()> {
        Ok(())
    }
    async fn start_and_check(&mut self) -> io::Result<()> {
        self.dir.verify_binary(self.pin).map_err(io::Error::other)?;
        if std::mem::take(&mut self.fail) {
            return Err(io::Error::other("forced readiness failure"));
        }
        Ok(())
    }
    fn current_pin(&self) -> Sha256Digest {
        self.pin
    }
    fn set_pin(&mut self, digest: Sha256Digest) -> io::Result<()> {
        mihomo_config::write_atomic(
            &self.dir.path().join("core-pin.json"),
            &serde_json::to_vec(&digest)?,
        )?;
        self.pin = digest;
        Ok(())
    }
}

#[test]
#[ignore = "installs Windows service / launches real mihomo.exe; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn protected_local_swap_and_rollback() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "Hyper-V guest only"
    );
    let root = ProtectedDirectory::pin(Path::new(ROOT))?;
    let tmp = tempfile::tempdir_in(root.path())?;
    protect(tmp.path())?;
    let target = tmp.path().join("mihomo.exe");
    let bytes = fs::read(root.path().join("mihomo.exe"))?;
    let pin = digest(&bytes);
    assert_eq!(pin.to_string(), SHA);
    let mut hooks = CopyHooks {
        dir: ProtectedDirectory::pin(tmp.path())?,
        pin: digest(b"initial"),
        fail: false,
    };
    fs::write(&target, b"initial")?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for (data, fail) in [(bytes, false), (b"unhealthy".to_vec(), true)] {
        hooks.fail = fail;
        let manifest = UpdateManifest {
            asset: Asset::Core,
            version: "guest".into(),
            url: "https://github.com/fixture/mihomo.exe".parse()?,
            sha256: digest(&data),
            size_bytes: NonZeroU64::new(data.len() as u64).ok_or("empty")?,
        };
        let staged = rt
            .block_on(StagedUpdate::prepare(
                &Local(data),
                &Origins::default(),
                &manifest,
                target.clone(),
                watch::channel(None).0,
            ))
            .map_err(|e| format!("staging failed {e:?}"))?;
        let result = rt.block_on(staged.install(&mut hooks));
        assert_eq!(
            result,
            if fail {
                Err(UpdateFailure::HealthCheck)
            } else {
                Ok(())
            }
        );
        hooks.dir.verify_binary(pin)?;
        assert_eq!(hooks.pin, pin);
        assert_eq!(
            serde_json::from_reader::<_, Sha256Digest>(hooks.dir.open_file("core-pin.json")?)?,
            pin
        );
    }
    Ok(())
}
