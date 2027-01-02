mod remote;
mod session;

use crate::{
    lifecycle::{BackendState, CoreFailure, CoreState},
    windows::{LoopbackStatus, ProxyOwnership, ProxySettings, ServiceState, ServiceStatus},
    *,
};
use mihomo_contract::ipc::{
    self, Envelope, Request, Response, Session, StreamEvent, StreamTopic, read_frame, write_frame,
};
use std::{
    num::{NonZeroU16, NonZeroU32, NonZeroU64},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, DuplexStream, duplex},
    sync::{broadcast, mpsc, watch},
    time::{sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(5);
const RAW: &[u8] = br"
x-choice: &choice
  type: select
  proxies: [DIRECT, REJECT]
proxy-groups:
  - {<<: *choice, name: choice}
dns:
  nameserver: ['https://1.1.1.1/dns-query']
rules: ['MATCH,choice']
";

#[derive(Clone)]
struct Inet {
    history: Arc<Mutex<Vec<ProxySettings>>>,
    before_write: Option<Arc<dyn Fn() -> mihomo_platform::Result<()> + Send + Sync>>,
    rewrite_once: Arc<Mutex<Option<String>>>,
}

impl Inet {
    fn new() -> Self {
        Self {
            history: Arc::new(Mutex::new(vec![ProxySettings {
                flags: 13,
                server: Some("corp:8080".into()),
                bypass: None,
                auto_config_url: Some("https://corp/pac".into()),
            }])),
            before_write: None,
            rewrite_once: Arc::default(),
        }
    }
    fn current(&self) -> ProxySettings {
        self.query(None).unwrap()
    }
}

impl WinInetBackend for Inet {
    fn query(&self, _: Option<&str>) -> mihomo_platform::Result<ProxySettings> {
        Ok(self.history.lock().unwrap().last().unwrap().clone())
    }
    fn apply(&mut self, _: Option<&str>, v: &ProxySettings) -> mihomo_platform::Result<()> {
        if let Some(before) = &self.before_write {
            before()?;
        }
        let mut live = v.clone();
        if let Some(rewrite) = self.rewrite_once.lock().unwrap().take() {
            live.bypass = Some(rewrite);
        }
        self.history.lock().unwrap().push(live);
        Ok(())
    }
}

struct Service {
    inbox: std::path::PathBuf,
    core: Mutex<CoreState>,
    requests: Mutex<Vec<Request>>,
    events: broadcast::Sender<Option<CoreState>>,
    traffic: AtomicUsize,
    active: AtomicUsize,
    lose_reply: AtomicBool,
    stall_reply: AtomicBool,
    reject_reload: AtomicBool,
    unavailable: AtomicBool,
}

fn test_port() -> NonZeroU16 {
    NonZeroU16::new(7890).unwrap()
}

fn running(pid: u32) -> CoreState {
    CoreState::Running {
        pid: NonZeroU32::new(pid).unwrap(),
        config: name(),
        generation: 0,
        applied: lifecycle::AppliedConfig {
            digest: update::Sha256Digest([0; 32]),
            runtime: lifecycle::LiveRuntime {
                mixed_port: test_port(),
                mode: config::RoutingMode::Rule,
                tun_enabled: false,
            },
        },
    }
}

fn name() -> ConfigName {
    "work.yaml".parse().unwrap()
}

impl Service {
    fn change(&self, core: CoreState) {
        *self.core.lock().unwrap() = core.clone();
        let _ = self.events.send(Some(core));
    }

    fn reply(&self, req: &Request) -> Response {
        match req {
            Request::Hello => return Response::Hello,
            Request::Reload { .. } if self.reject_reload.load(SeqCst) => {
                return Response::Error(ErrorCode::InvalidConfig);
            }
            Request::Start { config } | Request::Reload { config } => {
                let candidate = std::fs::read(self.inbox.join(config)).unwrap();
                self.change(CoreState::Running {
                    config: config.clone(),
                    pid: NonZeroU32::new(42).unwrap(),
                    generation: 1,
                    applied: mihomo_config::compiler::candidate_state(&candidate).unwrap(),
                });
            }
            Request::SetRoutingMode { mode } => {
                let mut current = self.core.lock().unwrap().clone();
                let CoreState::Running { applied, .. } = &mut current else {
                    return Response::Error(ErrorCode::InvalidState);
                };
                applied.runtime.mode = *mode;
                self.change(current);
                return Response::Applied;
            }
            Request::Restart => self.change(running(43)),
            Request::Stop => self.change(CoreState::Stopped),
            Request::Validate { .. } => return Response::Validated,
            Request::Status => (),
            Request::Subscribe { .. } => return Response::Subscribed,
            Request::ListUwpLoopback => {
                return Response::UwpLoopback(vec![ipc::LoopbackEntry {
                    id: ipc::AppContainerId(NonZeroU64::MIN),
                    status: LoopbackStatus {
                        app_container_sid: "package".into(),
                        display_name: "App".into(),
                        exempt: false,
                    },
                }]);
            }
            Request::GetCoreVersion => {
                return Response::CoreVersion(controller::CoreVersion {
                    version: "v1.19.36".into(),
                    meta: true,
                });
            }
            Request::GetRuleProviders => return Response::RuleProviders(vec![]),
            Request::GetProxyProviders => return Response::ProxyProviders(vec![]),
            Request::TestProxyDelay { .. } => {
                return Response::ProxyDelay {
                    delay_ms: NonZeroU32::MIN,
                };
            }
            Request::TestGroupDelay { .. } => {
                return Response::GroupDelay {
                    delays_ms: [("p".into(), None)].into(),
                };
            }
            Request::RunCoreGc
            | Request::UpdateRuleProvider { .. }
            | Request::UpdateProxyProvider { .. }
            | Request::HealthcheckProxyProvider { .. }
            | Request::SetUwpLoopbackExemption { .. }
            | Request::FlushDnsCache => {
                return Response::Applied;
            }
            _ => return Response::Error(ErrorCode::InvalidRequest),
        }
        Response::Status(ServiceStatus {
            state: ServiceState::Running,
            core: Some(self.core.lock().unwrap().clone()),
        })
    }

    async fn serve(&self, mut io: DuplexStream) -> Result<()> {
        let mut session = Session::default();
        while let Some(frame) = read_frame::<Request>(&mut io, Duration::MAX).await? {
            session.on_request(&frame)?;
            self.requests.lock().unwrap().push(frame.body.clone());
            let reply = Envelope::new(frame.id, self.reply(&frame.body));
            if frame.body != Request::Hello && self.lose_reply.swap(false, SeqCst) {
                break;
            }
            if matches!(frame.body, Request::Reload { .. }) && self.stall_reply.swap(false, SeqCst)
            {
                let _ = io.read_u8().await;
                break;
            }
            let mut events = self.events.subscribe();
            session.on_response(&reply)?;
            write_frame(&mut io, &reply).await?;
            if let Request::Subscribe { topic } = frame.body {
                loop {
                    let event = match topic {
                        StreamTopic::LifecycleEvents => tokio::select! {
                            _ = io.read_u8() => break,
                            event = events.recv() => match event {
                                Ok(Some(core)) => StreamEvent::Lifecycle(core),
                                _ => break,
                            }
                        },
                        StreamTopic::Traffic => {
                            let n = self.traffic.fetch_add(1, SeqCst) + 1;
                            StreamEvent::Traffic(controller::Traffic {
                                upload_bytes_per_second: n as u64,
                                download_bytes_per_second: 0,
                            })
                        }
                        _ => {
                            let _ = io.read_u8().await;
                            break;
                        }
                    };
                    let frame = Envelope::new(frame.id, event);
                    session.on_event(&frame)?;
                    write_frame(&mut io, &frame).await?;
                    if topic == StreamTopic::Traffic {
                        break;
                    }
                }
                break;
            }
        }
        Ok(())
    }

    fn count(&self, request: &Request) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|&r| r == request)
            .count()
    }
}

#[derive(Clone)]
struct Mock(Arc<Service>);

impl ServiceTransport for Mock {
    type Stream = DuplexStream;
    fn connect(&self) -> impl Future<Output = Result<DuplexStream>> {
        if self.0.unavailable.load(SeqCst) {
            return std::future::ready(Err(Error::Disconnected));
        }
        let (local, remote) = duplex(256);
        let server = self.0.clone();
        server.active.fetch_add(1, SeqCst);
        tokio::spawn(async move {
            let result = server.serve(remote).await;
            server.active.fetch_sub(1, SeqCst);
            if let Err(e) = result {
                assert!(matches!(e, Error::Frame(ipc::FrameError::Io(_))));
            }
        });
        std::future::ready(Ok(local))
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    config: BackendConfig,
    service: Arc<Service>,
    inet: Inet,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = BackendConfig {
            data_dir: dir.path().to_owned(),
            inbox_dir: dir.path().join("inbox"),
            service_name: "mock".into(),
            pipe_name: "mock".into(),
            autostart_name: "mock".into(),
            autostart_exe: dir.path().join("mock.exe"),
            single_instance_name: None,
        };
        std::fs::create_dir(&config.inbox_dir).unwrap();
        Self {
            _tmp: dir,
            inet: Inet::new(),
            service: Arc::new(Service {
                inbox: config.inbox_dir.clone(),
                core: Mutex::new(CoreState::Stopped),
                requests: Mutex::default(),
                events: broadcast::channel(16).0,
                traffic: AtomicUsize::default(),
                active: AtomicUsize::default(),
                lose_reply: AtomicBool::default(),
                stall_reply: AtomicBool::default(),
                reject_reload: AtomicBool::default(),
                unavailable: AtomicBool::default(),
            }),
            config,
        }
    }
    async fn open(&self) -> Backend<Inet> {
        Backend::with_adapters(
            self.config.clone(),
            Mock(self.service.clone()),
            self.inet.clone(),
        )
        .await
        .unwrap()
    }
    async fn start(&self) -> Backend<Inet> {
        let b = self.open().await;
        b.import_profile(&name(), "Work", RAW).unwrap();
        b.start_profile(&name()).await.unwrap();
        b.enable_system_proxy().await.unwrap();
        b
    }
}

async fn until(f: impl Fn() -> bool) {
    timeout(WAIT, async {
        while !f() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

async fn state(rx: &mut watch::Receiver<BackendState>, expected: BackendState) {
    timeout(WAIT, rx.wait_for(|s| *s == expected))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn profile_staging_cli_handoff_and_atomic_port_change() -> Result<()> {
    let f = Fixture::new();
    let initial = f.inet.current();
    let b = f.open().await;
    let s = b.settings()?;
    assert_eq!(s.runtime.mixed_port.get(), 7890);
    assert!(!s.runtime.tun.enable);
    assert_eq!(s.runtime.tun.stack, config::TunStack::Mips);
    b.import_profile(&name(), "Old", RAW)?;
    b.rename_profile(&name(), "Work")?;
    assert_eq!(b.list_profiles()?[0].display_name, "Work");
    assert_eq!(b.read_profile(&name())?, RAW);
    b.set_override_yaml(Some("mode: direct".into()))?;
    let preview = b.compile_preview(&name())?;
    assert!(!preview.contains("x-choice") && preview.contains("https://1.1.1.1/dns-query"));
    let inbox = f.config.inbox_dir.join(name());
    assert!(!inbox.exists());
    b.validate_profile(&name()).await?;
    assert_eq!(std::fs::read_to_string(&inbox)?, preview);
    b.start_profile(&name()).await?;
    b.enable_system_proxy().await?;
    drop(b);
    assert_eq!(f.inet.current().server.as_deref(), Some("127.0.0.1:7890"));
    let b = f.open().await;
    b.update_settings(|r, _| r.mixed_port = 8181.try_into().unwrap())?;
    assert_eq!(f.inet.current().server.as_deref(), Some("127.0.0.1:7890"));
    b.reload_active().await?;
    assert_eq!(f.inet.current().server.as_deref(), Some("127.0.0.1:8181"));
    assert_eq!(f.inet.history.lock().unwrap().len(), 3);
    b.set_override_yaml(Some("mixed-port: 9191".into()))?;
    b.reload_active().await?;
    assert_eq!(f.inet.current().server.as_deref(), Some("127.0.0.1:8181"));
    b.stop_core().await?;
    assert_eq!(f.inet.current(), initial);
    b.start_profile(&name()).await?;
    assert_eq!(b.system_proxy_status()?.ownership, ProxyOwnership::Owned);
    b.stop_core().await?;
    b.delete_profile(&name()).await?;
    assert!(b.settings()?.active_profile.is_none());
    Ok(())
}

#[tokio::test]
async fn bypass_edits_and_legacy_preferences_match_the_verified_proxy() -> Result<()> {
    let f = Fixture::new();
    let before = f.inet.current();
    let b = f.open().await;
    let default_bypass = b.settings()?.system_proxy_bypass;
    assert!(default_bypass.split(';').any(|entry| entry == "*.local"));
    assert!(default_bypass.split(';').any(|entry| entry == "<local>"));
    let path = f.config.data_dir.join("backend-state.json");
    let mut legacy = b.settings()?;
    legacy.system_proxy_bypass = ",localhost;\u{3000}::1,corp/;/;\t<local>;;".into();
    std::fs::write(&path, serde_json::to_vec(&legacy)?)?;
    let expected = "localhost;[::1];corp;<local>";
    assert_eq!(b.settings()?.system_proxy_bypass, expected);
    b.import_profile(&name(), "Work", RAW)?;
    b.start_profile(&name()).await?;
    let status = b.enable_system_proxy().await?;
    assert_eq!(status.current.bypass.as_deref(), Some(expected));
    assert_eq!(status.ownership, ProxyOwnership::Owned);

    let edited = b.update_settings(|_, bypass| *bypass = "fe80::1%4/;*.test/".into())?;
    assert_eq!(edited.system_proxy_bypass, "[fe80::1%4];*.test");
    let saved = std::fs::read(&path)?;
    assert_eq!(
        serde_json::from_slice::<Settings>(&saved)?.system_proxy_bypass,
        edited.system_proxy_bypass
    );
    assert_eq!(f.inet.current(), status.current);
    for invalid in [
        "bad\0".to_owned(),
        "bad\u{85}".to_owned(),
        "foo\u{200d}bar".to_owned(),
        "2001:db8::/32".to_owned(),
        "//example.test".to_owned(),
        format!("{};::1", "x".repeat(32_763)),
    ] {
        assert!(matches!(
            b.update_settings(|_, bypass| *bypass = invalid),
            Err(Error::InvalidBypass)
        ));
        assert_eq!(std::fs::read(&path)?, saved);
    }
    b.reload_active().await?;
    assert_eq!(f.inet.current().bypass, Some(edited.system_proxy_bypass));
    assert_eq!(b.disable_system_proxy()?, ProxyOwnership::Unowned);
    assert_eq!(f.inet.current(), before);
    Ok(())
}

#[tokio::test]
async fn an_unwritable_legacy_bypass_can_still_be_corrected() -> Result<()> {
    let f = Fixture::new();
    let b = f.open().await;
    let path = f.config.data_dir.join("backend-state.json");
    let mut legacy = b.settings()?;
    for invalid in [
        format!("{};::1", "x".repeat(32_763)),
        "\u{feff}localhost".to_owned(),
        "10.0.0.0/8".to_owned(),
        "https://host/path".to_owned(),
        "http://".to_owned(),
    ] {
        legacy.system_proxy_bypass = invalid;
        let saved = serde_json::to_vec(&legacy)?;
        std::fs::write(&path, &saved)?;
        assert!(matches!(b.settings(), Err(Error::InvalidBypass)));
        assert_eq!(std::fs::read(&path)?, saved);
        b.update_settings(|_, bypass| *bypass = "::1/;http://例子.test/".into())?;
        assert_eq!(b.settings()?.system_proxy_bypass, "[::1];http://例子.test");
    }
    Ok(())
}

#[tokio::test]
async fn unwritable_preference_cannot_block_opt_out_or_startup_after_an_outside_edit() -> Result<()>
{
    for outside_edit in [true, false] {
        let f = Fixture::new();
        let mut expected = f.inet.current();
        let b = f.start().await;
        let path = f.config.data_dir.join("backend-state.json");
        let mut legacy = b.settings()?;
        legacy.system_proxy_bypass = "10.0.0.0/8".into();
        std::fs::write(&path, serde_json::to_vec(&legacy)?)?;
        let b = if outside_edit {
            drop(b);
            expected = ProxySettings {
                bypass: Some("outside".into()),
                ..f.inet.current()
            };
            f.inet.clone().apply(None, &expected)?;
            f.service.unavailable.store(true, SeqCst);
            f.open().await
        } else {
            assert_eq!(b.disable_system_proxy()?, ProxyOwnership::Unowned);
            b
        };
        assert_eq!(b.data.ownership()?, ProxyOwnership::Unowned);
        assert!(matches!(b.settings(), Err(Error::InvalidBypass)));
        let repaired = b.update_settings(|_, bypass| {
            assert_eq!(*bypass, legacy.system_proxy_bypass);
            *bypass = "corp".into();
        })?;
        assert!(!repaired.system_proxy_enabled);
        b.data.apply(&name(), test_port(), false)?;
        assert_eq!(f.inet.current(), expected);
    }
    Ok(())
}

#[tokio::test]
async fn empty_preference_compares_as_null_and_reconciles_without_rewriting() -> Result<()> {
    let f = Fixture::new();
    let before = f.inet.current();
    let mut b = f.open().await;
    b.import_profile(&name(), "Work", RAW)?;
    b.start_profile(&name()).await?;
    let s = b.update_settings(|_, bypass| *bypass = ";; /\t,\u{a0}".into())?;
    assert_eq!(s.system_proxy_bypass, "");
    let status = b.enable_system_proxy().await?;
    assert_eq!(status.current.bypass, None);
    assert_eq!(status.ownership, ProxyOwnership::Owned);
    assert_eq!(b.settings()?.system_proxy_bypass, "");
    // An equivalent write must skip even the listener probe.
    Arc::get_mut(&mut b.data).unwrap().verify_listener = |_| Err(Error::NoListener);
    b.data.apply(&name(), test_port(), false)?;
    assert_eq!(f.inet.history.lock().unwrap().len(), 2);
    b.disable_system_proxy()?;
    assert_eq!(f.inet.current(), before);
    Ok(())
}

#[tokio::test]
async fn failed_replacement_cannot_reclaim_an_ambiguous_bypass_on_the_next_probe() -> Result<()> {
    let f = Fixture::new();
    let before = f.inet.current();
    let b = f.start().await;
    b.update_settings(|_, bypass| *bypass = "new".into())?;
    *f.inet.rewrite_once.lock().unwrap() = Some("ambiguous".into());
    assert!(b.data.apply(&name(), test_port(), false).is_err());
    let rolled_back = ProxySettings {
        bypass: Some("ambiguous".into()),
        ..before
    };
    assert_eq!(f.inet.current(), rolled_back);
    assert_eq!(b.data.ownership()?, ProxyOwnership::Unowned);
    assert!(!b.settings()?.system_proxy_enabled);
    b.data.apply(&name(), test_port(), false)?;
    assert_eq!(f.inet.current(), rolled_back);
    b.enable_system_proxy().await?;
    assert_eq!(f.inet.current().bypass.as_deref(), Some("new"));
    b.disable_system_proxy()?;
    assert_eq!(f.inet.current(), rolled_back);
    Ok(())
}

#[tokio::test]
async fn bypass_only_outside_edit_clears_the_preference_and_survives_reload() -> Result<()> {
    let f = Fixture::new();
    let b = f.start().await;
    b.update_settings(|_, bypass| *bypass = "::1;corp".into())?;
    b.reload_active().await?;
    let outside = ProxySettings {
        bypass: Some("::1;corp/".into()),
        ..f.inet.current()
    };
    f.inet.clone().apply(None, &outside)?;
    assert_eq!(
        b.system_proxy_status()?.ownership,
        ProxyOwnership::ExternallyChanged
    );
    assert_eq!(b.recover_system_proxy()?, ProxyOwnership::ExternallyChanged);
    assert!(!b.settings()?.system_proxy_enabled);
    b.reload_active().await?;
    assert_eq!(f.inet.current(), outside);
    Ok(())
}

#[tokio::test]
async fn startup_recovers_orphan_even_when_pipe_is_unavailable() {
    let f = Fixture::new();
    let initial = f.inet.current();
    drop(f.start().await);
    f.service.unavailable.store(true, SeqCst);
    drop(f.open().await);
    assert_eq!(f.inet.current(), initial);
    assert!(!f.config.data_dir.join("proxy-journal.json").exists());
}

#[tokio::test]
async fn watchdog_restores_on_crash_failure_and_lost_stream_then_reapplies() -> Result<()> {
    let f = Fixture::new();
    let initial = f.inet.current();
    let mut b = f.start().await;
    let owned = f.inet.current();
    let (_tx, rx) = mpsc::channel(4);
    let mut states = b.backend_state();
    b.start_monitor_with(rx)?;
    state(&mut states, BackendState::Ready).await;
    for failure in [
        CoreState::Stopped,
        CoreState::Backoff {
            attempt: NonZeroU32::MIN,
            retry_after_ms: 1000,
        },
        CoreState::Failed {
            reason: CoreFailure::CrashLoop,
        },
    ] {
        f.service.change(failure);
        until(|| f.inet.current() == initial).await;
        f.service.change(running(99));
        until(|| f.inet.current() == owned).await;
    }
    f.service.unavailable.store(true, SeqCst);
    f.service.events.send(None).unwrap();
    until(|| f.inet.current() == initial).await;
    f.service.unavailable.store(false, SeqCst);
    until(|| f.inet.current() == owned).await;
    b.shutdown(true).await?;
    assert_eq!(*states.borrow(), BackendState::ShuttingDown);
    assert_eq!(f.inet.current(), initial);
    assert_eq!(f.service.count(&Request::Stop), 1);
    Ok(())
}

#[tokio::test]
async fn power_and_network_recovery_are_debounced() -> Result<()> {
    let f = Fixture::new();
    let mut b = f.start().await;
    let (tx, rx) = mpsc::channel(8);
    let mut states = b.backend_state();
    b.start_monitor_with(rx)?;
    state(&mut states, BackendState::Ready).await;
    assert!(tx.send(Event::Suspended).await.is_ok());
    state(&mut states, BackendState::Suspended).await;
    assert!(tx.send(Event::NetworkChanged).await.is_ok());
    assert!(tx.send(Event::Resumed).await.is_ok());
    state(&mut states, BackendState::Recovering).await;
    assert_eq!(f.service.count(&Request::GetCoreVersion), 0);
    assert_eq!(f.service.count(&Request::FlushDnsCache), 0);
    assert!(tx.send(Event::RecoveryDue).await.is_ok());
    state(&mut states, BackendState::Ready).await;
    assert_eq!(f.service.count(&Request::GetCoreVersion), 1);
    assert_eq!(f.service.count(&Request::FlushDnsCache), 0);
    assert!(tx.send(Event::NetworkChanged).await.is_ok());
    state(&mut states, BackendState::Recovering).await;
    assert!(tx.send(Event::RecoveryDue).await.is_ok());
    state(&mut states, BackendState::Ready).await;
    assert_eq!(f.service.count(&Request::GetCoreVersion), 2);
    assert_eq!(f.service.count(&Request::FlushDnsCache), 0);
    b.shutdown(false).await?;
    assert_eq!(f.service.count(&Request::Stop), 0);
    Ok(())
}

#[tokio::test]
async fn capabilities_expire_on_relist_and_reconnect_even_if_wire_id_repeats() -> Result<()> {
    let f = Fixture::new();
    let b = f.open().await;
    let one = b.list_uwp_loopback().await?[0].id;
    let two = b.list_uwp_loopback().await?[0].id;
    assert!(matches!(
        b.set_uwp_loopback(one, true).await,
        Err(Error::StaleAppContainer)
    ));
    b.set_uwp_loopback(two, true).await?;
    f.service.lose_reply.store(true, SeqCst);
    b.service_status().await?;
    let three = b.list_uwp_loopback().await?[0].id;
    assert!(matches!(
        b.set_uwp_loopback(two, true).await,
        Err(Error::StaleAppContainer)
    ));
    b.set_uwp_loopback(three, false).await?;
    assert_eq!(f.service.count(&Request::Hello), 2);
    Ok(())
}

#[tokio::test]
async fn ambiguous_mutation_is_never_replayed() -> Result<()> {
    let f = Fixture::new();
    let b = f.open().await;
    f.service.lose_reply.store(true, SeqCst);
    assert!(matches!(b.stop_core().await, Err(Error::Ambiguous(_))));
    b.service_status().await?;
    assert_eq!(f.service.count(&Request::Stop), 1);
    assert_eq!(f.service.count(&Request::Hello), 2);
    Ok(())
}

#[tokio::test]
async fn cancelled_reload_drops_the_control_pipe_and_restores_proxy() -> Result<()> {
    let f = Fixture::new();
    let initial = f.inet.current();
    let b = f.start().await;
    f.service.stall_reply.store(true, SeqCst);
    let request = Request::Reload { config: name() };
    tokio::select! {
        result = b.reload_active() => panic!("expected stalled reload {result:?}"),
        () = until(|| f.service.count(&request) == 1) => (),
    }
    assert_eq!(f.inet.current(), initial);
    b.service_status().await?;
    assert_eq!(f.service.count(&Request::Hello), 2);
    assert_eq!(f.service.count(&request), 1);
    Ok(())
}

#[tokio::test]
async fn outside_change_survives_crash_and_watchdog_restart() -> Result<()> {
    let f = Fixture::new();
    let mut b = f.start().await;
    let (_tx, rx) = mpsc::channel(4);
    let mut states = b.backend_state();
    b.start_monitor_with(rx)?;
    state(&mut states, BackendState::Ready).await;
    let outside = ProxySettings {
        server: Some("different:3128".into()),
        ..f.inet.current()
    };
    f.inet.clone().apply(None, &outside)?;
    f.service.change(CoreState::Stopped);
    state(&mut states, BackendState::Offline).await;
    f.service.change(running(23));
    state(&mut states, BackendState::Ready).await;
    assert!(!b.settings()?.system_proxy_enabled);
    assert_eq!(f.inet.current(), outside);
    b.shutdown(false).await?;
    assert_eq!(f.inet.current(), outside);
    Ok(())
}

#[tokio::test]
async fn invalid_override_preserves_settings_and_active_candidate() -> Result<()> {
    let f = Fixture::new();
    let b = f.start().await;
    let preview = b.compile_preview(&name())?;
    assert!(
        b.set_override_yaml(Some("tun: {file-descriptor: 0}".into()))
            .is_err()
    );
    assert!(
        b.set_override_yaml(Some("proxy-groups: [{filter: '['}]".into()))
            .is_err()
    );
    assert!(b.update_settings(|_, bypass| bypass.push('\0')).is_err());
    assert_eq!(b.compile_preview(&name())?, preview);
    assert_eq!(
        std::fs::read_to_string(f.config.inbox_dir.join(name()))?,
        preview
    );
    b.shutdown(false).await
}

#[tokio::test]
async fn stream_reconnect_and_drop_cancel_blocked_read_and_backoff() -> Result<()> {
    let f = Fixture::new();
    let b = f.open().await;
    let logs = b.subscribe_logs(config::LogLevel::Info);
    let mut traffic = b.subscribe_traffic();
    for n in 1..=2 {
        assert_eq!(
            timeout(WAIT, traffic.recv())
                .await
                .unwrap()?
                .upload_bytes_per_second,
            n
        );
    }
    drop(traffic);
    drop(logs);
    until(|| f.service.active.load(SeqCst) == 0).await;
    sleep(Duration::from_millis(150)).await;
    assert_eq!(f.service.traffic.load(SeqCst), 2);
    let mut stream = b.subscribe_lifecycle();
    b.shutdown(false).await?;
    assert!(matches!(stream.recv().await, Err(Error::StreamClosed)));
    Ok(())
}

#[tokio::test]
async fn probe_and_sniffer_settings_migrate_and_commit_together() -> Result<()> {
    let f = Fixture::new();
    let path = f.config.data_dir.join("backend-state.json");
    let mut legacy = serde_json::to_value(Settings::default())?;
    legacy["runtime"].as_object_mut().unwrap().remove("sniffer");
    assert!(legacy.get("delay_probe").is_none());
    std::fs::write(&path, serde_json::to_vec(&legacy)?)?;
    let b = f.open().await;
    let s = b.settings()?;
    assert_eq!(s.runtime.sniffer, config::SnifferSettings::default());
    assert!(s.delay_probe.is_empty());
    b.test_proxy_delay("p".into()).await?;
    assert_eq!(
        f.service.count(&Request::TestProxyDelay {
            proxy: "p".into(),
            probe: s.delay_probe
        }),
        1
    );

    let saved = b.update_settings_with_probe(|runtime, _, probe| {
        runtime.sniffer.enable = true;
        probe.url = Some("https://example.org/204".into());
        probe.timeout_ms = Some(2750);
    })?;
    drop(b);
    let b = f.open().await;
    assert!(b.settings()? == saved);
    b.import_profile(&name(), "Work", RAW)?;
    let compiled = b.compile_preview(&name())?;
    assert_eq!(
        mihomo_config::parse_mapping(compiled.as_bytes())?["sniffer"]["enable"],
        true
    );
    assert!(!compiled.contains("example.org/204"));
    let before = std::fs::read(&path)?;
    assert!(matches!(
        b.update_settings_with_probe(|r, _, p| {
            r.sniffer.enable = false;
            p.url = Some("https://user@host".into());
        }),
        Err(Error::InvalidProbe)
    ));
    assert_eq!(std::fs::read(&path)?, before);
    assert_eq!(b.test_proxy_delay("p".into()).await?, NonZeroU32::MIN);
    assert_eq!(b.test_group_delay("g".into(), true).await?["p"], None);
    assert_eq!(
        f.service.count(&Request::TestProxyDelay {
            proxy: "p".into(),
            probe: saved.delay_probe.clone()
        }),
        1
    );
    assert_eq!(
        f.service.count(&Request::TestGroupDelay {
            group: "g".into(),
            keep_fixed: true,
            probe: saved.delay_probe
        }),
        1
    );
    b.update_settings_with_probe(|_, _, p| {
        p.url = Some(String::new());
        p.timeout_ms = None;
    })?;
    assert!(b.settings()?.delay_probe.is_empty());
    Ok(())
}

#[tokio::test]
async fn provider_catalogs_retry_but_maintenance_is_never_replayed() -> Result<()> {
    let f = Fixture::new();
    let b = f.open().await;
    f.service.lose_reply.store(true, SeqCst);
    assert_eq!(
        b.rule_providers().await?,
        Vec::<controller::RuleProvider>::new()
    );
    assert_eq!(f.service.count(&Request::GetRuleProviders), 2);
    assert_eq!(
        b.proxy_providers().await?,
        Vec::<controller::ProxyProvider>::new()
    );
    b.update_rule_provider("r".into()).await?;
    b.update_proxy_provider("p".into()).await?;
    b.healthcheck_proxy_provider("p".into()).await?;
    b.run_core_gc().await?;
    for req in [
        Request::UpdateRuleProvider { name: "r".into() },
        Request::UpdateProxyProvider { name: "p".into() },
        Request::HealthcheckProxyProvider { name: "p".into() },
        Request::RunCoreGc,
    ] {
        assert_eq!(f.service.count(&req), 1);
        f.service.lose_reply.store(true, SeqCst);
        assert!(matches!(
            b.rpc.call(req.clone()).await,
            Err(Error::Ambiguous(_))
        ));
        assert_eq!(f.service.count(&req), 2);
    }
    Ok(())
}

#[tokio::test]
async fn only_confirmed_routing_changes_update_preferences() {
    use config::RoutingMode::{Direct, Global, Rule};
    let f = Fixture::new();
    let b = f.open().await;
    assert!(matches!(
        b.set_routing_mode(Direct).await,
        Err(Error::Service(ErrorCode::InvalidState))
    ));
    assert_eq!(b.settings().unwrap().runtime.mode, Rule);
    f.service.change(running(42));
    b.set_routing_mode(Direct).await.unwrap();
    assert_eq!(b.settings().unwrap().runtime.mode, Direct);
    f.service.lose_reply.store(true, SeqCst);
    assert!(matches!(
        b.set_routing_mode(Global).await,
        Err(Error::Ambiguous(_))
    ));
    assert_eq!(b.settings().unwrap().runtime.mode, Direct);
    assert_eq!(
        f.service.count(&Request::SetRoutingMode { mode: Global }),
        1
    );
}

#[tokio::test]
async fn monitor_notifies_once_per_change_while_ready() -> Result<()> {
    let f = Fixture::new();
    let mut b = f.start().await;
    let (_tx, rx) = mpsc::channel(2);
    let mut states = b.backend_state();
    b.start_injected_monitor(rx, false)?;
    state(&mut states, BackendState::Ready).await;
    let mut next = f.service.core.lock().unwrap().clone();
    let CoreState::Running { generation, .. } = &mut next else {
        return Err(Error::NoProfile);
    };
    *generation += 1;
    f.service.change(next.clone());
    timeout(WAIT, states.changed()).await.unwrap().unwrap();
    assert_eq!(*states.borrow_and_update(), BackendState::Ready);
    let calls = f.service.count(&Request::Status);
    f.service.change(next);
    until(|| f.service.count(&Request::Status) > calls).await;
    assert!(!states.has_changed().unwrap());
    b.shutdown(false).await
}

#[tokio::test]
async fn preview_uses_the_shown_settings_and_rejects_racing_profile_edits() -> Result<()> {
    let f = Fixture::new();
    let b = f.open().await;
    let profile = b.import_profile(&name(), "Work", RAW)?;
    let shown = b.settings()?;
    let expected = mihomo_config::digest(b.compile_preview(&name())?.as_bytes());
    b.update_settings(|r, _| r.mode = config::RoutingMode::Direct)?;
    assert_eq!(b.preview_digest(&profile, &shown)?, expected);
    assert_ne!(b.preview_digest(&profile, &b.settings()?)?, expected);
    b.import_profile(&name(), "Work", b"rules: [MATCH]")?;
    assert!(matches!(
        b.preview_digest(&profile, &shown),
        Err(Error::StaleProfile)
    ));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn watchdog_defers_status_until_the_foreground_lease_is_free() -> Result<()> {
    let f = Fixture::new();
    let mut b = f.start().await;
    let lease = b.data.lease()?;
    let (_tx, rx) = mpsc::channel(2);
    let mut states = b.backend_state();
    let calls = f.service.count(&Request::Status);
    b.start_injected_monitor(rx, false)?;
    until(|| {
        f.service.count(&Request::Subscribe {
            topic: StreamTopic::LifecycleEvents,
        }) == 1
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(f.service.count(&Request::Status), calls);
    drop(lease);
    f.service.change(running(45));
    state(&mut states, BackendState::Ready).await;
    assert!(f.service.count(&Request::Status) > calls);
    b.shutdown(false).await
}

#[tokio::test]
async fn profile_activation_supersedes_retry_but_never_a_retained_child() -> Result<()> {
    let f = Fixture::new();
    let b = f.open().await;
    let other: ConfigName = "other.yaml".parse().unwrap();
    b.import_profile(&name(), "Work", RAW)?;
    b.import_profile(&other, "Other", RAW)?;
    let start = Request::Start {
        config: other.clone(),
    };
    let reload = Request::Reload { config: name() };

    let lease = b.data.lease()?;
    assert!(matches!(b.activate_profile(&other).await, Err(Error::Busy)));
    assert_eq!(f.service.count(&Request::Status), 0);
    drop(lease);
    f.service.change(CoreState::Backoff {
        attempt: NonZeroU32::MIN,
        retry_after_ms: 1000,
    });
    assert!(matches!(b.delete_profile(&name()).await, Err(Error::Busy)));
    b.activate_profile(&other).await?;
    assert_eq!(b.settings()?.active_profile, Some(other.clone()));
    b.activate_profile(&name()).await?;
    assert_eq!(f.service.count(&reload), 1);
    assert_eq!(b.settings()?.active_profile, Some(name()));

    f.service.change(CoreState::Failed {
        reason: CoreFailure::CrashLoop,
    });
    b.activate_profile(&other).await?;
    f.service.change(CoreState::Failed {
        reason: CoreFailure::StopTimeout,
    });
    assert!(matches!(
        b.activate_profile(&other).await,
        Err(Error::CoreFailed)
    ));
    assert!(matches!(b.delete_profile(&other).await, Err(Error::Busy)));
    f.service.change(CoreState::Stopping {
        pid: NonZeroU32::MIN,
    });
    assert!(matches!(b.activate_profile(&other).await, Err(Error::Busy)));
    assert_eq!(f.service.count(&start), 2);
    assert_eq!(f.service.count(&Request::Stop), 0);
    assert_eq!(f.service.count(&Request::Restart), 0);
    f.service.change(CoreState::Failed {
        reason: CoreFailure::InvalidConfig,
    });
    b.delete_profile(&other).await?;
    assert!(b.settings()?.active_profile.is_none());
    Ok(())
}

#[tokio::test]
async fn exit_lookup_requires_a_confirmed_running_core() {
    let f = Fixture::new();
    let b = f.open().await;
    for core in [
        CoreState::Stopped,
        CoreState::Backoff {
            attempt: NonZeroU32::MIN,
            retry_after_ms: 1000,
        },
        CoreState::Failed {
            reason: CoreFailure::CrashLoop,
        },
    ] {
        f.service.change(core);
        assert!(matches!(
            b.check_current_exit().await,
            Err(Error::CoreStopped)
        ));
    }
    let pid = NonZeroU32::MIN;
    for core in [
        CoreState::Validating { config: name() },
        CoreState::Starting { config: name() },
        CoreState::Reloading {
            pid,
            active: name(),
            candidate: name(),
        },
        CoreState::Stopping { pid },
    ] {
        f.service.change(core);
        assert!(matches!(b.check_current_exit().await, Err(Error::Busy)));
    }
    assert_eq!(f.service.count(&Request::Status), 7);
    f.service.unavailable.store(true, SeqCst);
    let offline = f.open().await;
    assert!(matches!(
        offline.check_current_exit().await,
        Err(Error::Disconnected)
    ));
}

#[tokio::test]
async fn exit_lookup_uses_the_applied_port_and_one_deadline() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let f = Fixture::new();
    let b = f.open().await;
    let mut core = running(42);
    if let CoreState::Running { applied, .. } = &mut core {
        applied.runtime.mixed_port = NonZeroU16::new(proxy.local_addr().unwrap().port()).unwrap();
    }
    f.service.change(core);
    let (result, ()) = tokio::join!(b.check_current_exit(), async {
        let (mut preflight, _) = timeout(Duration::from_millis(700), proxy.accept())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(preflight.read(&mut [0]).await.unwrap(), 0);
        // The fake proxy never forwards the CONNECT or supplies a response.
        let (socket, _) = timeout(Duration::from_millis(700), proxy.accept())
            .await
            .unwrap()
            .unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line, "CONNECT www.cloudflare.com:443 HTTP/1.1\r\n");
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(6)).await;
        tokio::time::resume();
    });
    assert!(matches!(result, Err(Error::ExitTimeout)));
}

#[tokio::test]
async fn only_confirmed_stop_defers_saved_changes() -> Result<()> {
    use config::RoutingMode::{Direct, Global, Rule};
    let f = Fixture::new();
    let b = f.open().await;
    let lease = b.data.lease()?;
    assert!(matches!(
        b.set_routing_preference(Direct).await,
        Err(Error::Busy)
    ));
    assert_eq!(b.settings()?.runtime.mode, Rule);
    drop(lease);
    assert!(!b.set_routing_preference(Direct).await?);
    assert_eq!(b.settings()?.runtime.mode, Direct);
    assert_eq!(
        f.service.count(&Request::SetRoutingMode { mode: Direct }),
        0
    );
    assert!(!b.core_running().await?);
    assert!(b.reload_if_running().await?.is_none());
    assert!(matches!(b.reload_active().await, Err(Error::CoreStopped)));
    f.service.change(CoreState::Starting { config: name() });
    assert!(matches!(
        b.set_routing_preference(Global).await,
        Err(Error::Busy)
    ));
    assert_eq!(b.settings()?.runtime.mode, Direct);
    assert!(matches!(b.core_running().await, Err(Error::Busy)));
    assert!(matches!(b.reload_if_running().await, Err(Error::Busy)));
    f.service.change(CoreState::Failed {
        reason: CoreFailure::CrashLoop,
    });
    assert!(matches!(b.core_running().await, Err(Error::CoreFailed)));
    assert!(matches!(
        b.reload_if_running().await,
        Err(Error::CoreFailed)
    ));
    f.service.change(running(42));
    assert!(b.set_routing_preference(Global).await?);
    assert_eq!(b.settings()?.runtime.mode, Global);
    assert_eq!(
        f.service.count(&Request::SetRoutingMode { mode: Global }),
        1
    );
    f.service.unavailable.store(true, SeqCst);
    let offline = f.open().await;
    assert!(matches!(
        offline.core_running().await,
        Err(Error::Disconnected)
    ));
    assert!(matches!(
        offline.reload_if_running().await,
        Err(Error::Disconnected)
    ));
    assert_eq!(f.service.count(&Request::Reload { config: name() }), 0);
    Ok(())
}
