//! Serial mutations and lossless replies. Only telemetry and its visibility gate
//! are latest-value channels. No backend or file handles on the GPUI executor.
pub(crate) mod catalog;
mod fixtures;
mod library;
mod live;
mod preview;
pub(crate) mod samples;
mod telemetry;

use crate::Options;
use mihomo_backend::controller::{ConnectionId, Rule, RuleChange};
use mihomo_backend::{
    AppContainerId, RuntimeSettings, Settings, SubscriptionUsage,
    config::{FindProcessMode, LogLevel, RoutingMode, TunStack},
    update::{Asset, UpdateProgress},
    windows::{AutostartStatus, FirewallStatus, ProxyOwnership, SystemProxyStatus},
};
use serde::{Deserialize, Serialize};
use std::{io, net::IpAddr, num::NonZeroU16, path::Path, sync::Arc};
pub(crate) use telemetry::{Metrics, Stream, TelemetryScope};
use tokio::{
    runtime::{Builder, Runtime},
    sync::{mpsc, watch},
    task::JoinHandle,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Appearance {
    pub(crate) mica: bool,
    pub(crate) grain: bool,
    pub(crate) motion: bool,
}
impl Default for Appearance {
    fn default() -> Self {
        Self {
            mica: true,
            grain: true,
            motion: true,
        }
    }
}
impl Appearance {
    fn load(dir: &Path) -> io::Result<Self> {
        match std::fs::read(dir.join("ui-prefs.json")) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
    fn save(self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        mihomo_config::write_atomic(
            &dir.join("ui-prefs.json"),
            &serde_json::to_vec_pretty(&self)?,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AppId {
    Live(AppContainerId),
    Preview(usize),
}
#[derive(Clone, Debug)]
pub(crate) struct Uwp {
    pub(crate) id: AppId,
    pub(crate) name: String,
    pub(crate) exempt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Connecting,
    Offline,
    Stopped,
    Running,
    Starting,
    Reloading,
    Stopping,
    Failed,
}
impl State {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Connecting => "正在连接",
            Self::Offline => "服务未连接",
            Self::Stopped => "内核已停止",
            Self::Running => "已连接",
            Self::Starting => "正在启动",
            Self::Reloading => "正在重载",
            Self::Stopping => "正在停止",
            Self::Failed => "连接失败",
        }
    }
}
#[derive(Clone)]
pub(crate) struct Snapshot {
    pub(crate) rules: Arc<Vec<Rule>>,
    pub(crate) nodes: Arc<catalog::Nodes>,
    pub(crate) library: Vec<catalog::Profile>,
    pub(crate) state: State,
    pub(crate) port: Option<u16>,
    pub(crate) version: Option<String>,
    pub(crate) usage: Option<SubscriptionUsage>,
    pub(crate) profiles: Option<usize>,
    pub(crate) profile: Option<String>,
    pub(crate) settings: Settings,
    pub(crate) proxy: Option<SystemProxyStatus>,
    pub(crate) startup: Option<AutostartStatus>,
    pub(crate) firewall: Option<FirewallStatus>,
    pub(crate) apps: Option<Arc<Vec<Uwp>>>,
    pub(crate) update: Option<UpdateProgress>,
    pub(crate) update_known: bool,
}
impl Snapshot {
    pub(crate) fn empty(state: State) -> Self {
        Self {
            state,
            nodes: Arc::default(),
            rules: Arc::default(),
            library: Vec::new(),
            port: None,
            version: None,
            usage: None,
            profiles: None,
            profile: None,
            settings: Settings::default(),
            proxy: None,
            startup: None,
            firewall: None,
            apps: None,
            update: None,
            update_known: false,
        }
    }
    pub(crate) fn ownership(&self) -> Option<ProxyOwnership> {
        self.proxy.as_ref().map(|v| v.ownership).map(|o| {
            if o == ProxyOwnership::Unowned && self.settings.system_proxy_overridden {
                ProxyOwnership::ExternallyChanged
            } else {
                o
            }
        })
    }
    pub(crate) fn endpoint(&self) -> Option<String> {
        self.port.map(|port| format!("127.0.0.1:{port}"))
    }
    pub(crate) fn fraction(&self) -> f32 {
        let Some(usage) = self.usage.filter(|u| u.total > 0) else {
            return 0.;
        };
        let used = usage.upload.saturating_add(usage.download).min(usage.total);
        let basis_points = u128::from(used) * 10_000 / u128::from(usage.total);
        f32::from(u16::try_from(basis_points).unwrap_or_default()) / 10_000.
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Edit {
    Tun(bool),
    Stack(TunStack),
    AutoRoute(bool),
    StrictRoute(bool),
    Mtu(Option<NonZeroU16>),
    Lan(bool),
    Ipv6(bool),
    Listener(NonZeroU16, String),
    Dns(IpAddr, Vec<IpAddr>),
    Process(FindProcessMode),
    Log(LogLevel),
}
impl Edit {
    fn apply(self, r: &mut RuntimeSettings, bypass: &mut String) {
        match self {
            Self::Tun(v) => r.tun.enable = v,
            Self::Stack(v) => r.tun.stack = v,
            Self::AutoRoute(v) => r.tun.auto_route = v,
            Self::StrictRoute(v) => r.tun.strict_route = v,
            Self::Mtu(v) => r.tun.mtu = v,
            Self::Lan(v) => r.allow_lan = v,
            Self::Ipv6(v) => r.ipv6 = v,
            Self::Listener(port, list) => {
                r.mixed_port = port;
                *bypass = list;
            }
            Self::Dns(ip, others) => {
                r.primary_dns = ip;
                r.additional_dns = others;
            }
            Self::Process(v) => r.find_process_mode = v,
            Self::Log(v) => r.log_level = v,
        }
    }
}

pub(crate) enum Command {
    LoadRules,
    RefreshRules,
    SetRuleDisabled(RuleChange),
    CloseConnection(ConnectionId),
    CloseAllConnections,
    Nodes(catalog::Probe),
    Profile(Box<catalog::ProfileOp>),
    Observe,
    Refresh,
    StartCore,
    StopCore,
    ReloadCore,
    RestartCore,
    SetRoutingMode(RoutingMode),
    SetSystemProxy(bool),
    RecoverSystemProxy,
    Update(Edit),
    SetAutostart(bool),
    ApplyFirewall,
    RemoveFirewall,
    ListUwpLoopback,
    SetUwpLoopback(AppId, bool),
    FlushDnsCache,
    FlushFakeipCache,
    RefreshUpdateStatus,
    TriggerUpdate(Asset),
    Save(Appearance),
}
pub(crate) const INVALID_BYPASS: &str = "请用分号分隔地址，检查路径、隐藏字符和列表长度。";
pub(crate) fn bypass(value: &str) -> Result<String, &'static str> {
    mihomo_platform::proxy::normalize_bypass(value)
        .map(std::borrow::Cow::into_owned)
        .map_err(|_| INVALID_BYPASS)
}
type Outcome = Result<&'static str, &'static str>;
pub(crate) enum Event {
    Initial(Appearance),
    Snapshot(Box<Snapshot>),
    Done(Outcome),
    Saved(Outcome),
    Warning(&'static str),
}
struct Session {
    events: mpsc::UnboundedSender<Event>,
    requests: mpsc::UnboundedReceiver<Option<Command>>,
    running: watch::Sender<bool>,
    samples: watch::Sender<Metrics>,
}
impl Session {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }
    fn running(&self, running: bool) {
        self.running.send_if_modified(|v| {
            let changed = *v != running;
            *v = running;
            changed
        });
    }
    fn publish(&self, s: Snapshot) {
        self.running(s.state == State::Running);
        self.send(Event::Snapshot(Box::new(s)));
    }
}
trait Service {
    fn execute(&mut self, command: Command) -> impl Future<Output = Outcome>;
    fn snapshot(&mut self) -> impl Future<Output = Snapshot>;
    async fn changed(&mut self);
}
async fn serve(service: &mut impl Service, session: &mut Session) {
    session.publish(service.snapshot().await);
    loop {
        tokio::select! {
            command = session.requests.recv() => {
                let Some(Some(command)) = command else { break };
                if matches!(command, Command::Observe) {
                    session.publish(service.snapshot().await);
                    continue;
                }
                if matches!(command, Command::StopCore | Command::RestartCore) {
                    session.running(false);
                    tokio::task::yield_now().await;
                }
                let save = matches!(command, Command::Save(_));
                let closed = match &command {
                    Command::CloseConnection(id) => Some(Some(*id)),
                    Command::CloseAllConnections => Some(None),
                    _ => None,
                };
                let automatic = matches!(command, Command::LoadRules);
                let result = service.execute(command).await;
                if result.is_ok() && let Some(id) = closed {
                    session.samples.send_modify(|data| data.closed(id));
                }
                // Navigation reads must not acknowledge an unrelated pending action.
                if automatic {
                    session.publish(service.snapshot().await);
                    if let Err(error) = result {
                        session.send(Event::Warning(error));
                    }
                    continue;
                }
                if save {
                    session.send(Event::Saved(result));
                } else {
                    session.publish(service.snapshot().await);
                    session.send(Event::Done(result));
                }
            }
            () = service.changed() => session.publish(service.snapshot().await),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Client {
    requests: mpsc::UnboundedSender<Option<Command>>,
    scope: watch::Sender<TelemetryScope>,
    samples: watch::Sender<Metrics>,
}
impl Client {
    pub(crate) fn suspend(&self) {
        self.scope(TelemetryScope::default());
    }
    #[cfg(test)]
    pub(crate) fn current_scope(&self) -> TelemetryScope {
        *self.scope.borrow()
    }
    pub(crate) fn clear_logs(&self) {
        self.samples.send_modify(|data| data.logs = Arc::default());
    }
    pub(crate) fn send(&self, command: Command) -> bool {
        self.requests.send(Some(command)).is_ok()
    }
    pub(crate) fn scope(&self, scope: TelemetryScope) {
        self.scope.send_if_modified(|v| {
            let changed = *v != scope;
            *v = scope;
            changed
        });
    }
}
type Recovery = Box<dyn FnOnce() + Send>;
pub(crate) struct Connection {
    pub(crate) recovery: Option<tokio::sync::oneshot::Receiver<Recovery>>,
    pub(crate) client: Client,
    pub(crate) events: mpsc::UnboundedReceiver<Event>,
    pub(crate) metrics: watch::Receiver<Metrics>,
}
pub(crate) struct BackendBridge {
    client: Client,
    runtime: Runtime,
    worker: JoinHandle<mihomo_backend::Result<()>>,
}
impl BackendBridge {
    pub(crate) fn start(options: Options) -> io::Result<(Self, Connection)> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("meridian-backend")
            .enable_all()
            .build()?;
        let (tx, events) = mpsc::unbounded_channel();
        let (requests, rx) = mpsc::unbounded_channel();
        let (scope, visible) = watch::channel(TelemetryScope::default());
        let (running, active) = watch::channel(false);
        let (samples, metrics) = watch::channel(Metrics::default());
        let mut session = Session {
            events: tx,
            requests: rx,
            running,
            samples: samples.clone(),
        };
        let feed = telemetry::Feed {
            visible,
            active,
            samples: samples.clone(),
        };
        let (register, recovery) = tokio::sync::oneshot::channel();
        let worker = runtime.spawn(async move {
            if options.preview {
                preview::run(&mut session, feed).await;
                Ok(())
            } else {
                live::run(&mut session, feed, options, register).await
            }
        });
        let client = Client {
            requests,
            scope,
            samples,
        };
        Ok((
            Self {
                client: client.clone(),
                runtime,
                worker,
            },
            Connection {
                recovery: Some(recovery),
                client,
                events,
                metrics,
            },
        ))
    }
    // The stop marker follows accepted writes even if GPUI retains its client.
    pub(crate) fn shutdown(self) -> mihomo_backend::Result<()> {
        let _ = self.client.requests.send(None);
        self.runtime.block_on(self.worker)?
    }
}
#[cfg(test)]
mod tests;
