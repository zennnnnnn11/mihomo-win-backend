mod catalogues;
use super::{
    AppId, Appearance, Command, Edit, Event, INVALID_BYPASS, Outcome, Service, Session, Snapshot,
    State, Uwp, telemetry::Feed,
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
use tokio::sync::watch;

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
        Error::CoreStopped => "内核已停止，请先启动内核",
        Error::CoreFailed => "内核运行异常，请检查配置和服务状态",
        Error::PublicationPending(_) => "配置已写入，关联记录尚未同步，请检查目录权限并刷新",
        Error::StaleSubscription | Error::StaleProfile => "配置已更改，请刷新后重试",
        Error::NoListener => "请先启动内核并确认混合端口可用",
        Error::Busy | Error::Service(ErrorCode::Busy) => "另一项操作正在进行，请稍后再试",
        Error::StaleAppContainer => "应用列表已失效，请重新打开列表",
        Error::Ambiguous(_) => "操作结果未确认，请刷新状态后再试",
        Error::Disconnected | Error::Io(_) => "连接或读写失败，请检查服务与目录权限",
        Error::RoutingModeSave(_) => "实时路由已切换，但设置未能保存",
        Error::Service(ErrorCode::CoreGcUnavailable) => super::DEBUG_REQUIRED,
        Error::Service(ErrorCode::VersionMismatch) => "版本不兼容，请同步更新桌面端和服务",
        Error::Service(ErrorCode::AccessDenied) => "当前账户无权执行此操作，请检查服务授权",
        Error::Service(ErrorCode::InvalidConfig) => "服务未通过配置预检，请检查配置和覆写",
        Error::Service(ErrorCode::IntegrityFailure) => "文件完整性检查失败，请核对内核和资源版本",
        Error::Service(ErrorCode::Timeout) => "服务响应超时，请刷新状态后再试",
        Error::Service(_) => "服务未接受此操作，请检查运行状态和权限",
        Error::Platform(_) => "Windows 设置已更改或不可用，请刷新后确认",
        Error::ProfileReload(_) => "配置修改已保存，尚未确认生效，请刷新状态",
        Error::Config(mihomo_backend::ConfigError::NoProxies)
        | Error::Subscription(mihomo_backend::SubscriptionError::EmptyNodes) => {
            "没有可提取的代理节点，请检查 proxies 列表或保留原配置"
        }
        Error::SubscriptionReload(_) => "订阅已保存，尚未确认生效，请刷新状态",
        Error::Subscription(_) => "订阅未能更新，请检查链接、证书和网络",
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
fn state(core: Option<&CoreState>) -> State {
    match core {
        None => State::Offline,
        Some(CoreState::Running { .. }) => State::Running,
        Some(CoreState::Stopped) => State::Stopped,
        Some(CoreState::Validating { .. } | CoreState::Starting { .. }) => State::Starting,
        Some(CoreState::Stopping { .. }) => State::Stopping,
        Some(CoreState::Reloading { .. }) => State::Reloading,
        Some(CoreState::Backoff { .. }) => State::Retrying,
        Some(CoreState::Failed { .. }) => State::Failed,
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
    assert_eq!(state(Some(&failure)), State::Failed);
    assert_eq!(state(None), State::Offline);
}

struct Refresh {
    batch: mihomo_backend::SubscriptionBatch,
    started: u64,
    failed: bool,
}

struct Live<'a> {
    backend: &'a Backend,
    generation: Option<(std::num::NonZeroU32, u64)>,
    sync: super::ConfigSync,
    dir: PathBuf,
    states: watch::Receiver<BackendState>,
    refresh: Option<Refresh>,
    apps: Option<Arc<Vec<Uwp>>>,
    rules: Arc<Vec<mihomo_backend::controller::Rule>>,
    catalog: super::catalog::Catalog,
    providers: super::providers::Providers,
    events: tokio::sync::mpsc::UnboundedSender<Event>,
}
async fn running(b: &Backend) -> Result<bool, &'static str> {
    b.core_running().await.map_err(|e| message(&e))
}

pub(super) async fn apply_saved(b: &Backend) -> Outcome {
    match b.reload_if_running().await {
        Ok(Some(_)) => Ok("更改已保存并生效"),
        Ok(None) => Ok("更改已保存，启动内核时生效"),
        Err(Error::Service(ErrorCode::InvalidConfig)) => {
            Err("更改已保存，预检未通过，请检查配置和覆写")
        }
        Err(Error::Busy | Error::Service(ErrorCode::Busy)) => {
            Err("更改已保存，内核正忙，请稍后应用更改")
        }
        Err(_) => Err("更改已保存，尚未确认生效，请刷新状态"),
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
    b.start_profile(&p.config).await.map_err(|e| message(&e))?;
    Ok(())
}
async fn disconnect(b: &Backend, id: Option<mihomo_backend::controller::ConnectionId>) -> Outcome {
    match id {
        Some(id) => b.close_connection(id).await,
        None => b.close_all_connections().await,
    }
    .map(|()| "已断开连接")
    .map_err(|error| message(&error))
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
    async fn edit(&mut self, patch: Edit) -> Outcome {
        let b = self.backend;
        let before = b.settings().map_err(|e| message(&e))?;
        let after = b
            .update_settings(|r, l| patch.apply(r, l))
            .map_err(|e| message(&e))?;
        let bypass_changed = before.system_proxy_bypass != after.system_proxy_bypass;
        if before.runtime != after.runtime
            || (!bypass_changed && self.sync != super::ConfigSync::Current)
        {
            return apply_saved(b).await;
        }
        if bypass_changed {
            let proxy = b
                .system_proxy_status()
                .map_err(|_| "列表已保存，无法确认系统代理状态")?;
            if proxy.ownership == ProxyOwnership::Owned {
                b.enable_system_proxy()
                    .await
                    .map_err(|_| "列表已保存，请确认系统代理状态")?;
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
    async fn execute(&mut self, c: Command) -> Outcome {
        let b = self.backend;
        match c {
            Command::Collect => {
                return b
                    .run_core_gc()
                    .await
                    .map(|()| super::RELEASED)
                    .map_err(|e| message(&e));
            }
            Command::SaveProbe(probe) => {
                return b
                    .update_settings_with_probe(|_, _, stored| *stored = probe)
                    .map(|_| "测速设置已保存")
                    .map_err(|e| message(&e));
            }
            Command::LoadProviders(kind) => {
                if !running(b).await? {
                    return Err("请先启动内核");
                }
                return self.providers.load(b, kind).await;
            }
            Command::Maintain(job, source) => return self.maintain(job, &source).await,
            Command::Inspect(request) => request.live(b).await,
            Command::LoadRules | Command::RefreshRules => return self.load_rules().await,
            Command::RefreshDue => return self.refresh_due().await,
            Command::SetRulesDisabled { source, changes } => {
                return self.set_rules(&source, changes).await;
            }
            Command::CloseConnection(id) => return disconnect(b, Some(id)).await,
            Command::CloseAllConnections => return disconnect(b, None).await,
            Command::Nodes(op) => return self.catalog.probe(b, op).await,
            Command::Profile(op) => return self.catalog.profile(b, *op).await,
            Command::Observe | Command::Refresh => {
                return match b.service_status().await {
                    Ok(status) if status.core.is_some() => Ok("状态已刷新"),
                    Ok(_) | Err(Error::Disconnected) => Err("服务未连接，请检查 Windows 服务"),
                    Err(e) => Err(message(&e)),
                };
            }
            Command::StartCore => start_core(b).await?,
            Command::StopCore => {
                b.stop_core().await.map_err(|e| message(&e))?;
            }
            Command::RestartCore => {
                b.restart_core().await.map_err(|e| message(&e))?;
            }
            Command::ReloadCore => {
                b.reload_active().await.map_err(|e| message(&e))?;
            }
            Command::SetRoutingMode(mode) => {
                if !b
                    .set_routing_preference(mode)
                    .await
                    .map_err(|e| message(&e))?
                {
                    return Ok("已保存，下次启动时生效");
                }
            }
            Command::Update(edit) => return self.edit(edit).await,
            Command::SetSystemProxy(true) => {
                return enable_proxy(b).await;
            }
            Command::SetSystemProxy(false) => {
                b.disable_system_proxy().map_err(|e| message(&e))?;
            }
            Command::RecoverSystemProxy => {
                b.recover_system_proxy().map_err(|e| message(&e))?;
            }
            Command::SetAutostart(on) => {
                if b.set_autostart(on).map_err(|e| message(&e))?.approval
                    == StartupApproval::Disabled
                    && on
                {
                    return Ok("Windows 已禁用此启动项，请在任务管理器中启用");
                }
            }
            Command::ApplyFirewall => {
                b.apply_firewall().await.map_err(|e| message(&e))?;
            }
            Command::RemoveFirewall => {
                b.remove_firewall().await.map_err(|e| message(&e))?;
            }
            Command::ListUwpLoopback => self.list().await.map_err(|e| message(&e))?,
            Command::SetUwpLoopback(id, on) => {
                return self.set_loopback(id, on).await;
            }
            Command::FlushDnsCache => b.flush_dns_cache().await.map_err(|e| message(&e))?,
            Command::FlushFakeipCache => b.flush_fakeip_cache().await.map_err(|e| message(&e))?,
            Command::RefreshUpdateStatus => return self.progress().await.map(|_| "进度已刷新"),
            Command::TriggerUpdate(asset) => {
                b.trigger_update(asset).await.map_err(|e| message(&e))?;
                return Ok("已提交更新");
            }
            Command::Save(p) => return save(p, &self.dir),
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
        s.settings = settings.unwrap_or_default();
        if let Some(CoreState::Running {
            pid,
            generation,
            config,
            applied,
        }) = core
        {
            let current = (pid, generation);
            if self.generation != Some(current) {
                self.refresh_catalog().await;
            }
            self.generation = Some(current);
            s.settings.active_profile = Some(config);
            s.port = Some(applied.runtime.mixed_port.get());
            s.applied = Some(applied);
            s.sync = super::ConfigSync::Unknown;
        }
        if s.state != State::Running {
            self.generation = None;
            self.providers = super::providers::Providers::default();
            self.catalog.nodes = Arc::default();
            self.rules = Arc::default();
        }
        s.providers = self.providers.clone();
        s.rules = self.rules.clone();
        self.catalog.project(b, &mut s);
        s.startup = b.autostart_status().ok();
        s.proxy = b.system_proxy_status().ok();
        if !readable && s.applied.is_some() {
            s.sync = super::ConfigSync::Unknown;
        }
        self.sync = s.sync;
        if s.state == State::Offline {
            self.apps = None;
        } else {
            s.version = b.core_version().await.ok().map(|v| v.version);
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
                let mut live = Live {
                    backend: &b,
                    generation: None,
                    sync: super::ConfigSync::Unknown,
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
                }
                return b.shutdown(false).await;
            }
            Err(e) => {
                session.publish(Snapshot::empty(State::Offline));
                session.send(Event::Warning(message(&e)));
                loop {
                    match session.requests.recv().await {
                        Some(Some(Command::Observe | Command::Inspect(_))) => {}
                        Some(Some(Command::Refresh)) => {
                            session.send(Event::Done(Ok("正在重新连接")));
                            break;
                        }
                        Some(Some(Command::Save(p))) => session.send(Event::Saved(
                            config(&o)
                                .map_err(|e| message(&e))
                                .and_then(|c| save(p, &c.data_dir)),
                        )),
                        Some(Some(_)) => session.send(Event::Done(Err("服务未连接，请先重新连接"))),
                        _ => return Ok(()),
                    }
                }
            }
        }
    }
}
