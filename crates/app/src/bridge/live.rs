mod catalogues;
use super::{
    AppId, Appearance, Command, Edit, Event, INVALID_BYPASS, Outcome, Service, Session, Snapshot,
    State, Uwp, telemetry::Feed,
};
use crate::Options;
use mihomo_backend::{
    Backend, BackendConfig, Error,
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
        Error::NoListener => "请先启动内核并确认混合端口可用",
        Error::Busy => "另一项操作正在进行，请稍后再试",
        Error::StaleAppContainer => "应用列表已失效，请重新打开列表",
        Error::Ambiguous(_) => "操作结果未确认，请刷新状态后再试",
        Error::Disconnected | Error::Io(_) => "连接或读写失败，请检查服务与目录权限",
        Error::Service(mihomo_backend::ErrorCode::CoreGcUnavailable) => super::DEBUG_REQUIRED,
        Error::Service(_) => "服务未接受此操作，请检查运行状态和权限",
        Error::Platform(_) => "Windows 设置已更改或不可用，请刷新后确认",
        Error::ProfileReload(_) => "配置模式已保存，重载未完成，请检查内核状态",
        Error::Config(mihomo_backend::ConfigError::NoProxies)
        | Error::Subscription(mihomo_backend::SubscriptionError::EmptyNodes) => {
            "没有可提取的代理节点，请检查 proxies 列表或保留原配置"
        }
        Error::SubscriptionReload(_) => "订阅已保存，重载未完成",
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
        Some(CoreState::Failed { .. } | CoreState::Backoff { .. }) => State::Failed,
    }
}
struct Live<'a> {
    backend: &'a Backend,
    dir: PathBuf,
    states: watch::Receiver<BackendState>,
    apps: Option<Arc<Vec<Uwp>>>,
    rules: Arc<Vec<mihomo_backend::controller::Rule>>,
    catalog: super::catalog::Catalog,
    providers: super::providers::Providers,
    events: tokio::sync::mpsc::UnboundedSender<Event>,
}
impl Live<'_> {
    async fn status(&self) -> State {
        self.backend
            .service_status()
            .await
            .map_or(State::Offline, |s| state(s.core.as_ref()))
    }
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
        if self.status().await != State::Running {
            return Ok("已保存，内核启动时生效");
        }
        if before.runtime != after.runtime {
            b.reload_active()
                .await
                .map_err(|_| "设置已保存，重载未完成，请检查配置后重试")?;
            self.refresh_catalog().await;
        } else if before.system_proxy_bypass != after.system_proxy_bypass
            && b.system_proxy_status()
                .is_ok_and(|s| s.ownership == ProxyOwnership::Owned)
        {
            b.enable_system_proxy()
                .await
                .map_err(|_| "列表已保存，请确认系统代理状态")?;
        }
        Ok("设置已保存")
    }
    async fn start_core(&self) -> Result<(), &'static str> {
        let b = self.backend;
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
    async fn disconnect(&self, id: Option<mihomo_backend::controller::ConnectionId>) -> Outcome {
        match id {
            Some(id) => self.backend.close_connection(id).await,
            None => self.backend.close_all_connections().await,
        }
        .map(|()| "已断开连接")
        .map_err(|error| message(&error))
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
    async fn enable_proxy(&self) -> Outcome {
        let b = self.backend;

        // Acknowledge an external edit without restoring over it before explicit takeover.
        if b.system_proxy_status().map_err(|e| message(&e))?.ownership
            == ProxyOwnership::ExternallyChanged
        {
            b.recover_system_proxy().map_err(|e| message(&e))?;
        }
        b.enable_system_proxy().await.map_err(|e| message(&e))?;
        Ok("操作已完成")
    }
    async fn perform(&mut self, c: Command) -> Outcome {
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
                if self.status().await != State::Running {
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
            Command::CloseConnection(id) => return self.disconnect(Some(id)).await,
            Command::CloseAllConnections => return self.disconnect(None).await,
            Command::Nodes(op) => return self.catalog.probe(b, op).await,
            Command::Profile(op) => return self.catalog.profile(b, *op).await,
            Command::Observe | Command::Refresh => {
                return if self.status().await == State::Offline {
                    Err("服务未连接，请检查 Windows 服务")
                } else {
                    Ok("状态已刷新")
                };
            }
            Command::StartCore => self.start_core().await?,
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
                if self.status().await == State::Running {
                    b.set_routing_mode(mode).await.map_err(|e| message(&e))?;
                    b.update_settings(|r, _| r.mode = mode)
                        .map_err(|_| "实时路由已切换，但设置未能保存")?;
                } else {
                    b.update_settings(|r, _| r.mode = mode)
                        .map_err(|e| message(&e))?;
                    return Ok("已保存，下次启动时生效");
                }
            }
            Command::Update(edit) => return self.edit(edit).await,
            Command::SetSystemProxy(true) => {
                return self.enable_proxy().await;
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
}
impl Service for Live<'_> {
    async fn execute(&mut self, c: Command) -> Outcome {
        use super::catalog::ProfileOp;
        let reload = match &c {
            Command::StartCore | Command::RestartCore | Command::ReloadCore => true,
            Command::Profile(operation) => match operation.as_ref() {
                ProfileOp::Refresh(name)
                | ProfileOp::Edit {
                    name,
                    mode: Some(_),
                    ..
                } => self
                    .backend
                    .settings()
                    .is_ok_and(|settings| settings.active_profile.as_ref() == Some(name)),
                ProfileOp::Activate(_) | ProfileOp::Override(_) | ProfileOp::RefreshAll => true,
                _ => false,
            },
            _ => false,
        };
        let result = self.perform(c).await;
        if reload && self.status().await == State::Running {
            self.refresh_catalog().await;
        }
        result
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
    async fn changed(&mut self) {
        if self.states.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
    async fn snapshot(&mut self) -> Snapshot {
        let b = self.backend;
        let mut s = Snapshot::empty(self.status().await);
        if let Ok(settings) = b.settings() {
            s.settings = settings;
        }
        if s.state != State::Running {
            self.providers = super::providers::Providers::default();
            self.catalog.nodes = Arc::default();
            self.rules = Arc::default();
        }
        s.providers = self.providers.clone();
        s.rules = self.rules.clone();
        self.catalog.project(b, &mut s);
        s.startup = b.autostart_status().ok();
        s.proxy = b.system_proxy_status().ok();
        if s.state == State::Running {
            s.port = s.settings.active_port.map(std::num::NonZeroU16::get);
        }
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
                    dir,
                    states: b.backend_state(),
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
