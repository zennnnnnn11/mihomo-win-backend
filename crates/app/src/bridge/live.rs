mod catalogues;
mod close;
use super::{
    AppId, Appearance, Command, CommandError, CommandResult, Edit, Event, INVALID_BYPASS, Outcome,
    Request, Service, Session, Snapshot, State, Uwp, exit::Phase, inspect::ExitReply,
    telemetry::Feed,
};
use crate::Options;
use mihomo_backend::{
    Backend, BackendConfig, Error, ErrorCode,
    lifecycle::{BackendState, CoreState},
    windows::{ProxyOwnership, StartupApproval},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{mpsc, watch};

fn config(o: &Options) -> mihomo_backend::Result<BackendConfig> {
    let mut c = BackendConfig::discover()?;
    c.single_instance_name = Some("MihomoBackend".into());
    if let Some(name) = &o.service_name {
        c.service_name.clone_from(name);
    }
    if let Some(pipe) = &o.pipe_name {
        c.pipe_name.clone_from(pipe);
    }
    if let Some(dir) = &o.data_dir {
        c.data_dir = std::path::absolute(dir)?;
    }
    if let Some(dir) = &o.inbox_dir {
        c.inbox_dir = std::path::absolute(dir)?;
    }
    Ok(c)
}
pub(super) fn message(e: &Error) -> &'static str {
    match e {
        Error::InvalidBypass => INVALID_BYPASS,
        Error::NoProfile => "请先导入配置，再启动内核",
        Error::ProfileExists => "配置标识已存在，请更换标识",
        Error::CoreStopped => "内核已停止，请先启动内核",
        Error::CoreFailed => "内核异常，请在「概览」查看原因并重试",
        Error::PublicationPending(_) => "更改尚未全部保存，请检查文件权限后刷新",
        Error::StaleSubscription | Error::StaleProfile => "配置已更改，请刷新后重试",
        Error::NoListener => "请先启动内核并确认混合端口可用",
        Error::Busy | Error::Service(ErrorCode::Busy) => "另一项操作正在进行，请稍后再试",
        Error::StaleAppContainer => "应用列表已失效，请重新打开列表",
        Error::Ambiguous(_) => "操作结果未确认，请刷新状态后再试",
        Error::Disconnected => "服务未连接，请检查 Windows 服务后重新连接",
        Error::Io(_) | Error::State(_) => "无法读写本地设置，请检查文件和访问权限",
        Error::RoutingModeSave(_) => "实时路由已切换，但设置未能保存",
        Error::Service(ErrorCode::CoreGcUnavailable) => super::DEBUG_REQUIRED,
        Error::Service(ErrorCode::VersionMismatch) => "版本不兼容，请同步更新桌面端和服务",
        Error::Service(ErrorCode::AccessDenied) => "当前账户无权执行此操作，请检查服务授权",
        Error::Service(ErrorCode::InvalidConfig) => "配置检查未通过，请检查配置和覆写",
        Error::Service(ErrorCode::InvalidState) => "内核状态已改变，请确认后重试",
        Error::Service(ErrorCode::CoreFailure) => "内核操作失败，请在「概览」查看运行状态",
        Error::Service(ErrorCode::IntegrityFailure) => "文件完整性检查失败，请核对内核和资源版本",
        Error::Service(ErrorCode::Timeout) => "服务响应超时，请刷新状态后再试",
        Error::Service(_) => "服务未接受此操作，请检查运行状态和权限",
        Error::Platform(_) => "Windows 设置已更改或不可用，请刷新后确认",
        Error::ProfileReload(_) => "配置已保存，未能确认生效，请查看当前配置",
        Error::Config(mihomo_backend::ConfigError::NoProxies)
        | Error::Subscription(mihomo_backend::SubscriptionError::EmptyNodes) => {
            "没有可提取的代理节点，请检查 proxies 列表或保留原配置"
        }
        Error::SubscriptionReload(_) => "订阅已更新，未能确认生效，请查看当前配置",
        Error::Subscription(_) => "订阅未能更新，请检查链接、证书和网络",
        Error::Config(mihomo_backend::ConfigError::InvalidDirective { .. }) => {
            "规则追加与前置指令需要非空字符串列表"
        }
        Error::Config(mihomo_backend::ConfigError::IndexCapacity) => {
            "配置索引超过 8 MiB，请缩短覆写内容"
        }
        Error::Config(mihomo_backend::ConfigError::InvalidYaml) => {
            "YAML 无效，请检查缩进、重复键与顶层映射"
        }
        Error::Config(mihomo_backend::ConfigError::Policy(_)) => {
            "配置包含受保护的字段，请检查覆写策略"
        }
        Error::Config(_) => "配置未通过检查，请确认参数与配置文件",
        _ => "操作未完成，请检查服务状态后重试",
    }
}
impl From<Error> for CommandError {
    fn from(error: Error) -> Self {
        match error {
            Error::ProfileReload(_) | Error::SubscriptionReload(_) => Self::Saved(message(&error)),
            _ => Self::Failed(message(&error)),
        }
    }
}
fn state(core: Option<&CoreState>) -> State {
    match core {
        None => State::Offline,
        Some(CoreState::Running { .. }) => State::Running,
        Some(CoreState::Stopped) => State::Stopped,
        Some(CoreState::Validating { .. } | CoreState::Starting { .. }) => State::Starting,
        Some(CoreState::Stopping { .. }) => State::Stopping,
        Some(CoreState::Reloading { .. }) => State::Reloading,
        Some(CoreState::Backoff { .. }) => State::Retrying,
        Some(CoreState::Failed { reason }) => State::Failed(*reason),
    }
}

#[test]
fn a_scheduled_restart_is_distinct_from_a_terminal_failure() {
    use mihomo_backend::lifecycle::CoreFailure;
    let retry = CoreState::Backoff {
        attempt: std::num::NonZeroU32::MIN,
        retry_after_ms: 500,
    };
    let failure = CoreState::Failed {
        reason: CoreFailure::CrashLoop,
    };
    assert_eq!(state(Some(&retry)), State::Retrying);
    assert_eq!(state(Some(&failure)), State::Failed(CoreFailure::CrashLoop));
    assert_eq!(state(None), State::Offline);
}

struct Refresh {
    batch: mihomo_backend::SubscriptionBatch,
    started: u64,
    failed: bool,
}

struct Live<'a> {
    backend: &'a Backend,
    exits: mpsc::UnboundedSender<ExitReply>,
    samples: watch::Sender<super::Metrics>,
    shutdown: watch::Receiver<Phase>,
    generation: Option<(std::num::NonZeroU32, u64)>,
    dir: PathBuf,
    states: watch::Receiver<BackendState>,
    refresh: Option<Refresh>,
    apps: Option<Arc<Vec<Uwp>>>,
    rules: Arc<Vec<mihomo_backend::controller::Rule>>,
    catalog: super::catalog::Catalog,
    providers: super::providers::Providers,
    events: tokio::sync::mpsc::UnboundedSender<Event>,
}

fn exit_error(error: &Error) -> &'static str {
    match error {
        Error::CoreStopped => "请先启动内核",
        Error::Busy | Error::Service(ErrorCode::Busy) => "请稍候，上一项操作仍在进行",
        Error::ExitProxy => "代理通道不可用，请检查当前节点",
        Error::ExitUnavailable => "暂未获取到出口地址",
        Error::ExitTimeout => "出口检测超时",
        other => message(other),
    }
}

// Poll alongside the command worker. The lookup borrows the session backend
// and is dropped on either receiver cancellation or session shutdown.
async fn check_exits<F>(mut requests: mpsc::UnboundedReceiver<ExitReply>, lookup: impl Fn() -> F)
where
    F: Future<Output = mihomo_backend::Result<mihomo_backend::ExitIp>>,
{
    while let Some(mut reply) = requests.recv().await {
        tokio::select! {
            biased;
            () = reply.closed() => {}
            result = lookup() => {
                super::catalog::acknowledge(reply, result.map_err(|e| exit_error(&e)));
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn dropping_an_exit_receiver_cancels_the_probe_and_allows_a_fresh_check()
-> Result<(), Box<dyn std::error::Error>> {
    use tokio::sync::oneshot;
    let (requests, checks) = mpsc::unbounded_channel();
    let (started, mut probes) = mpsc::unbounded_channel();
    let worker = check_exits(checks, || async {
        let (tx, rx) = oneshot::channel();
        assert!(started.send(tx).is_ok());
        rx.await.map_err(|_| Error::ExitTimeout)
    });
    let client = async move {
        let (tx, rx) = oneshot::channel();
        requests.send(tx)?;
        let mut first = probes.recv().await.ok_or("missing first lookup")?;
        drop(rx);
        first.closed().await;

        let (tx, rx) = oneshot::channel();
        requests.send(tx)?;
        drop(probes.recv().await.ok_or("missing second lookup")?);
        assert_eq!(rx.await?, Err("出口检测超时"));
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let ((), result) = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        tokio::join!(worker, client)
    })
    .await?;
    result
}

async fn running(b: &Backend) -> Result<bool, &'static str> {
    b.core_running().await.map_err(|e| message(&e))
}

pub(super) async fn apply_saved(b: &Backend) -> CommandResult {
    match b
        .reload_if_running()
        .await
        .map_err(|e| reload_warning(&e))?
    {
        Some(_) => Ok("更改已保存并生效"),
        None => Ok("更改已保存，启动内核时生效"),
    }
}

fn reload_warning(error: &Error) -> CommandError {
    CommandError::Saved(match error {
        Error::Service(ErrorCode::InvalidConfig) => "已保存，配置检查未通过，请检查配置和覆写",
        Error::Busy | Error::Service(ErrorCode::Busy) => "更改已保存，内核正忙，请稍后应用更改",
        Error::CoreFailed => "更改已保存，请在「概览」查看内核异常并重试",
        _ => "更改已保存，未能确认生效，请在「概览」查看状态",
    })
}

#[test]
fn only_committed_edits_report_a_partial_save() {
    let invalid = Error::Service(ErrorCode::InvalidConfig);
    assert!(matches!(reload_warning(&invalid), CommandError::Saved(_)));
    assert!(matches!(
        CommandError::from(invalid),
        CommandError::Failed(_)
    ));
    for error in [
        Error::ProfileReload(Box::new(Error::CoreFailed)),
        Error::SubscriptionReload(Box::new(Error::CoreFailed)),
    ] {
        assert!(matches!(CommandError::from(error), CommandError::Saved(_)));
    }
}

async fn start_core(b: &Backend) -> Result<(), &'static str> {
    let profiles = b.list_profiles().map_err(|e| message(&e))?;
    let active = b.settings().map_err(|e| message(&e))?.active_profile;
    let p = profiles
        .iter()
        .find(|p| Some(&p.config) == active.as_ref())
        .or_else(|| profiles.first())
        .ok_or("请先导入配置，再启动内核")?;
    b.activate_profile(&p.config)
        .await
        .map_err(|e| message(&e))?;
    Ok(())
}
async fn enable_proxy(b: &Backend) -> Outcome {
    // Acknowledge an external edit without restoring over it before explicit takeover.
    if b.system_proxy_status().map_err(|e| message(&e))?.ownership
        == ProxyOwnership::ExternallyChanged
    {
        b.recover_system_proxy().map_err(|e| message(&e))?;
    }
    b.enable_system_proxy().await.map_err(|e| message(&e))?;
    Ok("操作已完成")
}

impl Live<'_> {
    async fn list(&mut self) -> mihomo_backend::Result<()> {
        self.apps = None;
        let entries = self.backend.list_uwp_loopback().await?;
        self.apps = Some(Arc::new(
            entries
                .into_iter()
                .map(|e| Uwp {
                    id: AppId::Live(e.id),
                    name: e.status.display_name,
                    exempt: e.status.exempt,
                })
                .collect(),
        ));
        Ok(())
    }
    async fn edit(&mut self, patch: Edit) -> CommandResult {
        let b = self.backend;
        let before = b.settings()?;
        let after = b.update_settings(|r, l| patch.apply(r, l))?;
        if before.runtime != after.runtime {
            return apply_saved(b).await;
        }
        if before.system_proxy_bypass != after.system_proxy_bypass {
            let proxy = b
                .system_proxy_status()
                .map_err(|_| CommandError::Saved("列表已保存，无法确认系统代理状态"))?;
            if proxy.ownership == ProxyOwnership::Owned {
                b.enable_system_proxy()
                    .await
                    .map_err(|_| CommandError::Saved("列表已保存，请确认系统代理状态"))?;
            }
        }
        Ok("设置已保存")
    }
    async fn set_rules(
        &mut self,
        source: &Arc<Vec<mihomo_backend::controller::Rule>>,
        changes: Vec<mihomo_backend::controller::RuleChange>,
    ) -> Outcome {
        let revised = super::revised_rules(&self.rules, source, &changes)?;
        self.backend
            .set_rules_disabled(changes)
            .await
            .map_err(|error| message(&error))?;
        self.rules = revised;
        Ok("规则已更新")
    }
    async fn set_loopback(&mut self, id: AppId, on: bool) -> Outcome {
        let b = self.backend;

        let AppId::Live(key) = id else {
            return Err("应用列表已失效");
        };
        if let Err(error) = b.set_uwp_loopback(key, on).await {
            let _ = self.list().await;
            return Err(message(&error));
        }
        if let Some(app) = self
            .apps
            .as_mut()
            .and_then(|v| Arc::make_mut(v).iter_mut().find(|v| v.id == id))
        {
            app.exempt = on;
        }
        Ok("操作已完成")
    }
}
impl Service for Live<'_> {
    async fn execute(&mut self, c: Command) -> CommandResult {
        let b = self.backend;
        match c {
            Command::Collect => {
                b.run_core_gc().await?;
                return Ok(super::RELEASED);
            }
            Command::SaveProbe(probe) => {
                b.update_settings_with_probe(|_, _, stored| *stored = probe)?;
                return Ok("测速设置已保存");
            }
            Command::LoadProviders(kind) => {
                if !running(b).await? {
                    return Err("请先启动内核".into());
                }
                return self.providers.load(b, kind).await.map_err(Into::into);
            }
            Command::Maintain(job, source) => {
                return self.maintain(job, &source).await.map_err(Into::into);
            }
            Command::Inspect(request) => request.live(b, &self.exits).await,
            Command::LoadRules | Command::RefreshRules => {
                return self.load_rules().await.map_err(Into::into);
            }
            Command::RefreshDue => return self.refresh_due().await.map_err(Into::into),
            Command::SetRulesDisabled { source, changes } => {
                return self.set_rules(&source, changes).await.map_err(Into::into);
            }
            Command::CloseConnection(id) => return self.disconnect(Some(id)).await,
            Command::CloseAllConnections => return self.disconnect(None).await,
            Command::CloseConnections(ids) => return self.close_matching(ids).await,
            Command::Nodes(op) => return self.catalog.probe(b, op).await.map_err(Into::into),
            Command::Profile(op) => return self.catalog.profile(b, *op).await,
            Command::Observe | Command::Refresh => {
                if b.service_status().await?.core.is_none() {
                    return Err(Error::Disconnected.into());
                }
                return Ok("状态已刷新");
            }
            Command::StartCore => start_core(b).await?,
            Command::StopCore => {
                if !matches!(b.stop_core().await?.core, Some(CoreState::Stopped)) {
                    return Err("未能确认内核停止，请刷新状态后重试".into());
                }
            }
            Command::RestartCore => {
                b.restart_core().await?;
            }
            Command::ReloadCore => {
                b.reload_active().await?;
                return Ok("已应用保存的配置");
            }
            Command::SetRoutingMode(mode) => {
                if !b.set_routing_preference(mode).await? {
                    return Ok("已保存，下次启动时生效");
                }
            }
            Command::Update(edit) => return self.edit(edit).await,
            Command::SetSystemProxy(true) => return enable_proxy(b).await.map_err(Into::into),
            Command::SetSystemProxy(false) => {
                b.disable_system_proxy()?;
            }
            Command::RecoverSystemProxy => {
                b.recover_system_proxy()?;
            }
            Command::SetAutostart(on) => {
                if b.set_autostart(on)?.approval == StartupApproval::Disabled && on {
                    return Ok("Windows 已禁用此启动项，请在任务管理器中启用");
                }
            }
            Command::ApplyFirewall => {
                b.apply_firewall().await?;
            }
            Command::RemoveFirewall => {
                b.remove_firewall().await?;
            }
            Command::ListUwpLoopback => self.list().await?,
            Command::SetUwpLoopback(id, on) => {
                return self.set_loopback(id, on).await.map_err(Into::into);
            }
            Command::FlushDnsCache => b.flush_dns_cache().await?,
            Command::FlushFakeipCache => b.flush_fakeip_cache().await?,
            Command::RefreshUpdateStatus => {
                self.progress().await?;
                return Ok("进度已刷新");
            }
            Command::TriggerUpdate(asset) => {
                b.trigger_update(asset).await?;
                return Ok("已提交更新");
            }
            Command::Save(p) => return save(p, &self.dir).map_err(Into::into),
        }
        Ok("操作已完成")
    }
    fn catalogues(&self) -> Option<super::Catalogues> {
        Some(super::Catalogues {
            providers: self.providers.clone(),
            nodes: self.catalog.nodes.clone(),
            rules: self.rules.clone(),
        })
    }
    fn next_due(&self) -> Option<u64> {
        self.catalog.schedule.next
    }
    async fn progress(&mut self) -> super::worker::Progress {
        self.backend.update_status().await.map_err(|e| message(&e))
    }
    fn refreshing(&self) -> bool {
        self.refresh.is_some()
    }
    async fn changed(&mut self) -> Command {
        tokio::select! {
            Ok(()) = self.states.changed() => Command::Observe,
            () = async {
                if let Some(job) = &mut self.refresh {
                    job.batch.ready().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => Command::RefreshDue,
        }
    }
    async fn snapshot(&mut self) -> Snapshot {
        let b = self.backend;
        let core = b.service_status().await.ok().and_then(|r| r.core);
        let mut s = Snapshot::empty(state(core.as_ref()));
        let settings = b.settings();
        let readable = settings.is_ok();
        s.settings_readable = readable;
        s.settings = settings.unwrap_or_default();
        if let Some(CoreState::Running {
            pid,
            generation,
            config,
            applied,
        }) = core
        {
            let current = (pid, generation);
            if self.generation.is_some_and(|(previous, _)| previous != pid) {
                self.samples.send_modify(|data| {
                    // A new child can be observed without an intermediate stopped state.
                    let stream = data.stream;
                    *data = super::Metrics::default();
                    data.stream = stream;
                });
            }
            if self.generation != Some(current) {
                self.refresh_catalog().await;
            }
            self.generation = Some(current);
            s.generation = self.generation;
            s.version = b.core_version().await.ok().map(|v| v.version);
            if !readable {
                // Never suggest a difference between the core and invented defaults.
                s.settings.runtime.mode = applied.runtime.mode;
                s.settings.runtime.tun.enable = applied.runtime.tun_enabled;
                s.settings.runtime.mixed_port = applied.runtime.mixed_port;
            }
            s.settings.active_profile = Some(config);
            s.port = Some(applied.runtime.mixed_port.get());
            s.applied = Some(applied);
            s.sync = super::ConfigSync::Unknown;
        } else {
            self.generation = None;
            self.providers = super::providers::Providers::default();
            self.catalog.nodes = Arc::default();
            self.rules = Arc::default();
        }
        s.providers = self.providers.clone();
        s.rules = self.rules.clone();
        let digest = s.applied.filter(|_| readable).map(|a| a.digest);
        self.catalog.project(b, &mut s, digest);
        s.startup = b.autostart_status().ok();
        s.proxy = b.system_proxy_status().ok();
        if s.state == State::Offline {
            self.apps = None;
        } else {
            s.capabilities = b.capabilities().await.ok().map(Arc::new);
            if s.capabilities
                .as_ref()
                .is_some_and(|caps| caps.allow_firewall)
            {
                s.firewall = b.firewall_status().await.ok();
            }
            if !s
                .capabilities
                .as_ref()
                .is_some_and(|caps| caps.allow_uwp_loopback)
            {
                self.apps = None;
            }
            if s.has_catalog()
                && let Ok(update) = b.update_status().await
            {
                s.update_known = true;
                s.update = update;
            }
            s.apps = self.apps.clone();
        }
        s
    }
}
fn save(p: Appearance, dir: &Path) -> Outcome {
    p.save(dir)
        .map(|()| "外观已保存")
        .map_err(|_| "外观已应用，无法保存到数据目录")
}
async fn open(o: &Options) -> mihomo_backend::Result<(Backend, PathBuf)> {
    let config = config(o)?;
    let dir = config.data_dir.clone();
    let mut b = Backend::open(config).await?;
    b.start_monitor_with_external_schedule()?;
    Ok((b, dir))
}
pub(super) async fn run(
    session: &mut Session,
    feed: Feed,
    o: Options,
    register: tokio::sync::oneshot::Sender<super::Recovery>,
    shutdown: watch::Receiver<Phase>,
) -> mihomo_backend::Result<()> {
    let mut loaded = false;
    loop {
        if !loaded && let Ok(c) = config(&o) {
            loaded = true;
            match Appearance::load(&c.data_dir) {
                Ok(v) => session.send(Event::Initial(v)),
                Err(_) => session.send(Event::Warning("无法读取外观偏好，暂用默认值")),
            }
        }
        match open(&o).await {
            Ok((b, dir)) => {
                let _ = register.send(Box::new(b.session_end_handler()));
                let (exits, checks) = mpsc::unbounded_channel();
                let mut live = Live {
                    backend: &b,
                    exits,
                    shutdown,
                    samples: session.samples.clone(),
                    generation: None,
                    dir,
                    states: b.backend_state(),
                    refresh: None,
                    apps: None,
                    rules: Arc::default(),
                    events: session.events.clone(),
                    providers: super::providers::Providers::default(),
                    catalog: super::catalog::Catalog::default(),
                };
                tokio::select! {
                    () = super::serve(&mut live, session) => {},
                    () = feed.run(Some(&b)) => {},
                    () = check_exits(checks, || b.check_current_exit()) => {},
                }
                return b.shutdown(false).await;
            }
            Err(e) => {
                session.publish(Snapshot::empty(State::Offline));
                session.send(Event::Warning(message(&e)));
                loop {
                    match session.requests.recv().await {
                        Some(Request::Run(Command::Observe | Command::Inspect(_))) => {}
                        Some(Request::Run(Command::Refresh)) => {
                            session.send(Event::Done(Ok("正在重新连接")));
                            break;
                        }
                        Some(Request::Run(Command::Save(p))) => session.send(Event::Saved(
                            config(&o)
                                .map_err(|e| message(&e))
                                .and_then(|c| save(p, &c.data_dir)),
                        )),
                        Some(Request::Run(_)) => {
                            session.send(Event::Done(Err("服务未连接，请先重新连接".into())));
                        }
                        Some(Request::StopAndExit) => {
                            session.send(Event::StopReply(Err(
                                "服务未连接，无法确认内核停止，请重新连接",
                            )));
                        }
                        Some(Request::Exit) | None => return Ok(()),
                    }
                }
            }
        }
    }
}
