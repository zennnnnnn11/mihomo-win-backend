//! Serial mutations and lossless replies. Only telemetry and its visibility gate
//! are latest-value channels. No backend or file handles on the GPUI executor.
pub(crate) mod catalog;
pub(crate) mod exit;
mod fixtures;
mod inspect;
mod library;
pub(crate) use inspect::{EditorData, Inspection};
mod live;
mod preview;
pub(crate) mod providers;
pub(crate) mod samples;
mod telemetry;
mod worker;
use worker::{Service, serve};

use crate::Options;
use mihomo_backend::controller::{ConnectionId, Rule, RuleChange};
use mihomo_backend::{
    AppContainerId, RuntimeSettings, Settings, SubscriptionUsage,
    config::{FindProcessMode, LogLevel, RoutingMode, TunStack},
    lifecycle::CoreFailure,
    update::{Asset, UpdateProgress},
    windows::{AutostartStatus, FirewallStatus, ProxyOwnership, SystemProxyStatus},
};
use serde::{Deserialize, Serialize};
use std::{io, net::IpAddr, num::NonZeroU16, path::Path, sync::Arc};
pub(crate) use telemetry::{ClosedConnection, FlowRate, Metrics, Stream, TelemetryScope};
use tokio::{
    runtime::{Builder, Runtime},
    sync::{mpsc, watch},
    task::JoinHandle,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Appearance {
    pub(crate) mica: bool,
    pub(crate) motion: bool,
}
impl Default for Appearance {
    fn default() -> Self {
        Self {
            mica: true,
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
    Retrying,
    Reloading,
    Stopping,
    Failed(CoreFailure),
}
impl State {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Connecting => "正在连接",
            Self::Offline => "服务未连接",
            Self::Stopped => "内核已停止",
            Self::Running => "已连接",
            Self::Starting => "正在启动",
            Self::Retrying => "等待自动重试",
            Self::Reloading => "正在重载",
            Self::Stopping => "正在停止",
            Self::Failed(reason) => match reason {
                CoreFailure::InvalidConfig => "配置检查未通过",
                CoreFailure::IntegrityCheck => "内核文件校验失败",
                CoreFailure::Spawn => "无法启动内核",
                CoreFailure::HealthCheck => "内核未就绪",
                CoreFailure::CrashLoop => "内核反复退出",
                CoreFailure::StopTimeout => "内核停止超时",
            },
        }
    }

    pub(crate) fn can_start(self) -> bool {
        match self {
            Self::Stopped | Self::Retrying => true,
            Self::Failed(reason) => match reason {
                CoreFailure::StopTimeout => false,
                CoreFailure::InvalidConfig
                | CoreFailure::IntegrityCheck
                | CoreFailure::Spawn
                | CoreFailure::HealthCheck
                | CoreFailure::CrashLoop => true,
            },
            Self::Connecting
            | Self::Offline
            | Self::Running
            | Self::Starting
            | Self::Reloading
            | Self::Stopping => false,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ConfigSync {
    #[default]
    Current,
    Pending,
    Unknown,
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub(crate) generation: Option<(std::num::NonZeroU32, u64)>,
    pub(crate) applied: Option<mihomo_backend::lifecycle::AppliedConfig>,
    pub(crate) sync: ConfigSync,
    pub(crate) providers: providers::Providers,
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
    pub(crate) settings_readable: bool,
    pub(crate) proxy: Option<SystemProxyStatus>,
    pub(crate) startup: Option<AutostartStatus>,
    pub(crate) capabilities: Option<Arc<mihomo_backend::Capabilities>>,
    pub(crate) firewall: Option<FirewallStatus>,
    pub(crate) apps: Option<Arc<Vec<Uwp>>>,
    pub(crate) update: Option<UpdateProgress>,
    pub(crate) update_known: bool,
}
fn updating(progress: Option<&UpdateProgress>) -> bool {
    use mihomo_backend::update::UpdateStage;
    progress.is_some_and(|p| !matches!(p.stage, UpdateStage::Complete | UpdateStage::Failed { .. }))
}
impl Snapshot {
    pub(crate) fn updating(&self) -> bool {
        self.has_catalog() && updating(self.update.as_ref())
    }

    pub(crate) fn has_catalog(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| !caps.assets.is_empty())
    }

    pub(crate) fn empty(state: State) -> Self {
        Self {
            state,
            generation: None,
            applied: None,
            sync: ConfigSync::Current,
            nodes: Arc::default(),
            providers: providers::Providers::default(),
            rules: Arc::default(),
            library: Vec::new(),
            port: None,
            version: None,
            usage: None,
            profiles: None,
            profile: None,
            settings: Settings::default(),
            settings_readable: false,
            proxy: None,
            startup: None,
            capabilities: None,
            firewall: None,
            apps: None,
            update: None,
            update_known: false,
        }
    }
    pub(crate) fn mode(&self) -> RoutingMode {
        self.applied
            .map_or(self.settings.runtime.mode, |a| a.runtime.mode)
    }

    pub(crate) fn tun_difference(&self) -> Option<&'static str> {
        let live = self.applied?.runtime.tun_enabled;
        (live != self.settings.runtime.tun.enable).then_some(if live {
            "当前已开启 · 关闭尚未生效"
        } else {
            "当前已关闭 · 开启尚未生效"
        })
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
    Sniffer(Sniff, bool),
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
            Self::Sniffer(option, v) => *option.value(&mut r.sniffer) = v,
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

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Sniff {
    Enable,
    Destination,
    Mapping,
    PureIp,
}
impl Sniff {
    pub(crate) const ALL: [Self; 4] =
        [Self::Enable, Self::Destination, Self::Mapping, Self::PureIp];
    pub(crate) fn enabled(self, mut settings: mihomo_backend::config::SnifferSettings) -> bool {
        *self.value(&mut settings)
    }
    fn value(self, s: &mut mihomo_backend::config::SnifferSettings) -> &mut bool {
        match self {
            Self::Enable => &mut s.enable,
            Self::Destination => &mut s.override_destination,
            Self::Mapping => &mut s.force_dns_mapping,
            Self::PureIp => &mut s.parse_pure_ip,
        }
    }
}

pub(crate) enum Command {
    LoadProviders(providers::Kind),
    Maintain(providers::Job, providers::Providers),
    Collect,
    SaveProbe(mihomo_backend::controller::DelayProbeOverride),
    Inspect(Inspection),
    LoadRules,
    RefreshRules,
    SetRulesDisabled {
        source: Arc<Vec<Rule>>,
        changes: Vec<RuleChange>,
    },
    RefreshDue,
    CloseConnection(ConnectionId),
    CloseConnections(Vec<ConnectionId>),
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
const RELEASED: &str = "已释放空闲内存";
const DEBUG_REQUIRED: &str = "需将日志级别设为调试并重启内核后可用";
pub(crate) const INVALID_BYPASS: &str = "请用分号分隔地址，检查路径、隐藏字符和列表长度。";
pub(crate) fn bypass(value: &str) -> Result<String, &'static str> {
    mihomo_platform::proxy::normalize_bypass(value)
        .map(std::borrow::Cow::into_owned)
        .map_err(|_| INVALID_BYPASS)
}
type Outcome = Result<&'static str, &'static str>;

pub(crate) type CommandResult = Result<&'static str, CommandError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandError {
    /// The local edit committed, but its live application was not confirmed.
    Saved(&'static str),
    Failed(&'static str),
}

impl From<&'static str> for CommandError {
    fn from(message: &'static str) -> Self {
        Self::Failed(message)
    }
}

impl CommandError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Saved(msg) | Self::Failed(msg) => msg,
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Background {
    #[default]
    Idle,
    RefreshDue,
}

// Controller-only commands replace these shared indexes without reading or
// cloning profile documents, registry settings or the firewall snapshot.
#[derive(Clone)]
pub(crate) struct Catalogues {
    pub(crate) providers: providers::Providers,
    pub(crate) nodes: Arc<catalog::Nodes>,
    pub(crate) rules: Arc<Vec<Rule>>,
}
impl Catalogues {
    pub(crate) fn apply(self, snapshot: &mut Snapshot) {
        snapshot.nodes = self.nodes;
        snapshot.rules = self.rules;
        snapshot.providers = self.providers;
    }
}

pub(crate) enum Event {
    Catalogues(Catalogues),
    ProviderRow(usize),
    Initial(Appearance),
    Background(Background),
    Progress(Option<UpdateProgress>),
    Snapshot(Box<Snapshot>),
    Done(CommandResult),
    StopReply(Result<(), &'static str>),
    Saved(Outcome),
    Warning(&'static str),
}

// Exit is ordered behind accepted writes. A stop has its own acknowledgement:
// an earlier foreground command's Done event must never authorize exit.
enum Request {
    Run(Command),
    Exit,
    StopAndExit,
}

struct Session {
    inspect: watch::Receiver<bool>,
    events: mpsc::UnboundedSender<Event>,
    requests: mpsc::UnboundedReceiver<Request>,
    running: watch::Sender<bool>,
    samples: watch::Sender<Metrics>,
}
impl Session {
    fn send(&self, event: Event) {
        let _ = self.events.send(event);
    }
    fn running(&self, running: bool) {
        // A fast restart can coalesce both edges of the running watch.
        if !running && *self.running.borrow() {
            self.samples.send_replace(Metrics::default());
        }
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
pub(super) fn revised_rules(
    current: &Arc<Vec<Rule>>,
    source: &Arc<Vec<Rule>>,
    changes: &[RuleChange],
) -> Result<Arc<Vec<Rule>>, &'static str> {
    // An automatic reload may have replaced the catalogue while this write
    // waited in the queue. An index alone does not identify the same policy.
    if !Arc::ptr_eq(current, source) || changes.is_empty() {
        return Err("规则已变化，请刷新");
    }
    let mut edits: std::collections::HashMap<_, _> = changes
        .iter()
        .map(|change| (change.index, change.disabled))
        .collect();
    if edits.len() != changes.len() {
        return Err("规则编号重复");
    }
    let mut revised = current.as_ref().clone();
    for rule in &mut revised {
        if let Some(disabled) = edits.remove(&rule.index) {
            rule.disabled = disabled;
        }
    }
    if edits.is_empty() {
        Ok(Arc::new(revised))
    } else {
        Err("规则已变化，请刷新")
    }
}

#[derive(Clone)]
pub(crate) struct Client {
    phase: watch::Sender<exit::Phase>,
    requests: mpsc::UnboundedSender<Request>,
    scope: watch::Sender<TelemetryScope>,
    inspect: watch::Sender<bool>,
    samples: watch::Sender<Metrics>,
}
impl Client {
    /// Hold the actual one-shots at the FIFO boundary so GPUI tests can
    /// observe the dispatch time and decide when (or whether) to reply.
    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) fn capture_exit_checks(
        &mut self,
    ) -> impl FnMut() -> Option<inspect::ExitReply> + use<> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        self.requests = tx;
        move || {
            while let Ok(request) = rx.try_recv() {
                if let Request::Run(Command::Inspect(Inspection::Exit(reply))) = request {
                    return Some(reply);
                }
            }
            None
        }
    }

    pub(crate) fn inspect_updates(&self, visible: bool) {
        self.inspect
            .send_if_modified(|v| std::mem::replace(v, visible) != visible);
    }
    pub(crate) fn suspend(&self) {
        self.inspect_updates(false);
        self.scope(TelemetryScope::default());
    }
    #[cfg(test)]
    pub(crate) fn current_scope(&self) -> TelemetryScope {
        *self.scope.borrow()
    }
    pub(crate) fn clear_closed(&self) {
        self.samples
            .send_modify(|data| data.closed = Arc::default());
    }
    pub(crate) fn clear_logs(&self) {
        self.samples.send_modify(|data| data.logs = Arc::default());
    }
    pub(crate) fn accepts_commands(&self) -> bool {
        self.phase.borrow().accepts_commands()
    }
    pub(crate) fn send(&self, command: Command) -> bool {
        // Hold admission through the enqueue so the exit marker cannot pass us.
        let phase = self.phase.borrow();
        phase.accepts_commands() && self.requests.send(Request::Run(command)).is_ok()
    }

    fn transition(&self, input: exit::Input) -> exit::Effect {
        let mut effect = exit::Effect::Ignore;
        self.phase.send_if_modified(|phase| {
            let (next, action) = phase.step(input);
            effect = action;
            std::mem::replace(phase, next) != next
        });
        effect
    }

    pub(crate) fn exit(&self, input: exit::Input) -> exit::Effect {
        use exit::Effect;
        // The marker follows accepted commands. Retained views and file
        // dialogs see the sealed phase before they can enqueue another write.
        let effect = self.transition(input);
        match effect {
            Effect::RequestStop => {
                if self.requests.send(Request::StopAndExit).is_err() {
                    return self.transition(exit::Input::StopReply(Err(
                        "后台连接已关闭，无法确认内核停止",
                    )));
                }
            }
            Effect::DrainAndExit => {
                self.suspend();
                if self.requests.send(Request::Exit).is_err() {
                    // A completed worker is joined by BackendBridge::shutdown.
                    eprintln!("Clearway: backend already closed during exit");
                }
            }
            Effect::ExitConfirmed => self.suspend(),
            Effect::Report(_) | Effect::Ignore => {}
        }
        effect
    }

    pub(crate) fn close(&self) {
        self.exit(exit::Input::Teardown);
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
            .thread_name("clearway-backend")
            .enable_all()
            .build()?;
        let (tx, events) = mpsc::unbounded_channel();
        let (requests, rx) = mpsc::unbounded_channel();
        let (scope, visible) = watch::channel(TelemetryScope::default());
        let (running, active) = watch::channel(false);
        let (samples, metrics) = watch::channel(Metrics::default());
        let (observe, inspect) = watch::channel(false);
        let mut session = Session {
            inspect,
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
        let (phase, shutdown) = watch::channel(exit::Phase::Open);
        let (register, recovery) = tokio::sync::oneshot::channel();
        let worker = runtime.spawn(async move {
            if options.preview {
                preview::run(&mut session, feed).await;
                Ok(())
            } else {
                live::run(&mut session, feed, options, register, shutdown).await
            }
        });
        let client = Client {
            phase,
            requests,
            inspect: observe,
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
        self.client.close();
        self.runtime.block_on(self.worker)?
    }
}
#[cfg(test)]
mod tests;
