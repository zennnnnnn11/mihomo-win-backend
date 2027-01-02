//! Pure in-memory backend. Does not discover paths, open IPC, or touch `WinINet`.
use super::{
    AppId, Command, Outcome, Service, Session, Snapshot, State, Uwp, bypass, telemetry::Feed,
};
use mihomo_backend::{
    SubscriptionUsage,
    config::TunStack,
    update::{Asset, UpdateProgress, UpdateStage},
    windows::{
        AutostartStatus, FirewallRuleState, FirewallStatus, ProxyOwnership, ProxySettings,
        StartupApproval, SystemProxyStatus,
    },
};
use std::sync::Arc;

pub(super) fn current_exit(state: State) -> Result<mihomo_backend::ExitIp, &'static str> {
    if state != State::Running {
        return Err("请先启动内核");
    }
    Ok(mihomo_backend::ExitIp {
        ip: [203, 0, 113, 42].into(),
        country: Some("CH".into()),
        source: "Cloudflare Trace",
        elapsed_ms: 86,
    })
}

pub(super) struct Preview {
    state: Snapshot,
    sources: super::fixtures::Sources,
    presentation: Option<Presentation>,
}

struct Presentation {
    scope: tokio::sync::watch::Receiver<super::TelemetryScope>,
    events: tokio::sync::mpsc::UnboundedSender<super::Event>,
}
impl Presentation {
    async fn simulate(&self, command: &Command, providers: &super::providers::Providers) {
        use super::{catalog::Probe, providers::Kind};
        let rows = match command {
            Command::Maintain(job, _) if job.index().is_none() => match job.kind() {
                Kind::Rules => providers.rules.items().len(),
                Kind::Proxies => providers.proxies.items().len(),
            },
            Command::Maintain(..)
            | Command::Nodes(Probe::Single(_) | Probe::Group { .. })
            | Command::Collect
            | Command::Update(super::Edit::Sniffer(..)) => 1,
            _ => return,
        };
        for index in 0..rows {
            let scope = *self.scope.borrow();
            if !scope.visible || !scope.animate {
                break;
            }
            if rows > 1 {
                let _ = self.events.send(super::Event::ProviderRow(index));
            }
            tokio::time::sleep(std::time::Duration::from_millis(950)).await;
        }
    }
}
impl Preview {
    pub(super) fn new() -> Self {
        let mut s = Snapshot::empty(State::Running);
        s.settings_readable = true;
        s.settings.runtime.tun.stack = TunStack::System;
        s.settings.runtime.tun.auto_route = true;
        s.settings.system_proxy_enabled = true;
        s.version = Some("1.19.36".into());
        s.profile = Some("Zürich · Alpine".into());
        s.profiles = Some(3);
        s.usage = Some(SubscriptionUsage {
            upload: 4_000_000_000,
            download: 64_400_000_000,
            total: 200_000_000_000,
            expire: 0,
        });
        s.rules = Arc::new(super::samples::rules());
        let sources = super::fixtures::seed(&mut s);
        s.providers = super::providers::Providers::fixture(&s.nodes);
        s.startup = Some(AutostartStatus {
            run_entry_matches: false,
            approval: StartupApproval::Unset,
        });
        let mut assets = vec![
            Asset::Core,
            Asset::GeoIp,
            Asset::GeoSite,
            Asset::CountryMmdb,
            Asset::AsnMmdb,
        ];
        assets.extend(
            ["geosite-cn", "geo_CN-4"]
                .into_iter()
                .filter_map(|name| name.parse().ok().map(|key| Asset::Mrs { key })),
        );
        s.capabilities = Some(Arc::new(mihomo_backend::Capabilities {
            assets,
            allow_firewall: true,
            allow_uwp_loopback: true,
        }));
        s.firewall = Some(firewall(false));
        s.apps = Some(Arc::new(
            [
                "Microsoft Store",
                "Windows 时钟",
                "邮件与日历",
                "Microsoft To Do",
                "照片",
                "天气",
                "Microsoft Teams",
                "Xbox",
                "计算器",
                "录音机",
                "反馈中心",
                "家庭",
                "电影和电视",
                "画图",
                "相机",
                "媒体播放器",
            ]
            .into_iter()
            .enumerate()
            .map(|(i, name)| Uwp {
                id: AppId::Preview(i),
                name: name.into(),
                exempt: matches!(i, 0 | 3 | 6),
            })
            .collect(),
        ));
        s.update_known = true;
        Self {
            state: s,
            sources,
            presentation: None,
        }
    }
}
fn firewall(enabled: bool) -> FirewallStatus {
    let rule = if enabled {
        FirewallRuleState::Enabled
    } else {
        FirewallRuleState::Missing
    };
    FirewallStatus {
        inbound_tcp: rule,
        inbound_udp: rule,
    }
}
impl Service for Preview {
    fn snapshot(&mut self) -> impl Future<Output = Snapshot> {
        std::future::ready(self.current())
    }
    async fn execute(&mut self, c: Command) -> super::CommandResult {
        if let Some(presentation) = &self.presentation {
            presentation.simulate(&c, &self.state.providers).await;
        }
        self.apply(c).map_err(Into::into)
    }
    fn progress(&mut self) -> impl Future<Output = super::worker::Progress> {
        if let Some(update) = &mut self.state.update {
            update.stage = match update.stage {
                UpdateStage::Downloading {
                    received_bytes,
                    total_bytes,
                } if received_bytes < total_bytes.get() => UpdateStage::Downloading {
                    received_bytes: (received_bytes + 25).min(total_bytes.get()),
                    total_bytes,
                },
                UpdateStage::Downloading { .. } => UpdateStage::Verifying,
                UpdateStage::Verifying => UpdateStage::Installing,
                UpdateStage::Installing => UpdateStage::Complete,
                stage => stage,
            };
        }
        std::future::ready(Ok(self.state.update.clone()))
    }
}
impl Preview {
    fn current(&mut self) -> Snapshot {
        let s = &mut self.state;
        self.sources.project(s);
        s.sync_profile();
        s.port = (s.state == State::Running).then_some(s.settings.runtime.mixed_port.get());
        let owned = s.port.is_some() && s.settings.system_proxy_enabled;
        s.proxy = Some(SystemProxyStatus {
            connection: None,
            ownership: if owned {
                ProxyOwnership::Owned
            } else {
                ProxyOwnership::Unowned
            },
            current: ProxySettings {
                flags: if owned { 3 } else { 1 },
                server: s.endpoint().filter(|_| owned),
                bypass: owned.then(|| s.settings.system_proxy_bypass.clone()),
                auto_config_url: None,
            },
        });
        let mut snapshot = s.clone();
        if s.state != State::Running {
            snapshot.providers = super::providers::Providers::default();
        }
        snapshot
    }
    fn apply(&mut self, c: Command) -> Outcome {
        let s = &mut self.state;
        match c {
            Command::Collect
            | Command::CloseConnection(_)
            | Command::CloseConnections(_)
            | Command::CloseAllConnections
            | Command::LoadProviders(_)
            | Command::Maintain(..)
            | Command::SetSystemProxy(true)
            | Command::ReloadCore
            | Command::RestartCore
            | Command::FlushDnsCache
            | Command::FlushFakeipCache
                if s.state != State::Running =>
            {
                return Err("请先启动内核");
            }
            Command::Collect => {
                return if s.settings.runtime.log_level == mihomo_backend::config::LogLevel::Debug {
                    Ok(super::RELEASED)
                } else {
                    Err(super::DEBUG_REQUIRED)
                };
            }
            Command::CloseConnections(ids) if ids.is_empty() => return Err("暂无匹配的连接"),
            Command::CloseConnections(_)
            | Command::CloseConnection(_)
            | Command::CloseAllConnections => return Ok("已断开连接"),
            Command::Maintain(job, source) => return super::providers::preview(s, &source, job),
            Command::SaveProbe(probe) => {
                if !probe.is_valid() {
                    return Err("请检查测速地址与超时");
                }
                s.settings.delay_probe = probe;
                return Ok("测速设置已保存");
            }
            Command::Inspect(request) => request.preview(s, &self.sources),
            Command::SetRulesDisabled { source, changes } => {
                s.rules = super::revised_rules(&s.rules, &source, &changes)?;
            }
            Command::Nodes(op) => return Arc::make_mut(&mut s.nodes).preview(op),
            Command::Profile(op) => return super::fixtures::apply(s, &mut self.sources, *op),
            Command::StartCore => s.state = State::Running,
            Command::StopCore => s.state = State::Stopped,
            Command::SetRoutingMode(mode) => s.settings.runtime.mode = mode,

            Command::RecoverSystemProxy => s.settings.system_proxy_enabled = false,
            Command::Update(edit) => {
                let mut next = s.settings.clone();
                edit.apply(&mut next.runtime, &mut next.system_proxy_bypass);
                next.system_proxy_bypass = bypass(&next.system_proxy_bypass)?;
                s.settings = next;
            }
            Command::SetAutostart(enabled) => {
                s.startup = Some(AutostartStatus {
                    run_entry_matches: enabled,
                    approval: StartupApproval::Enabled,
                });
            }
            Command::ApplyFirewall => s.firewall = Some(firewall(true)),
            Command::RemoveFirewall => s.firewall = Some(firewall(false)),
            Command::SetUwpLoopback(id, value) => {
                let app = s
                    .apps
                    .as_mut()
                    .and_then(|v| Arc::make_mut(v).iter_mut().find(|app| app.id == id))
                    .ok_or("请刷新应用列表")?;
                app.exempt = value;
            }
            Command::TriggerUpdate(asset) => {
                s.update = Some(UpdateProgress {
                    asset,
                    stage: UpdateStage::Downloading {
                        received_bytes: 0,
                        total_bytes: std::num::NonZeroU64::new(100).ok_or("预览大小无效")?,
                    },
                });
            }
            Command::SetSystemProxy(on) => s.settings.system_proxy_enabled = on,
            _ => {}
        }
        Ok("预览已更新")
    }
}
pub(super) async fn run(session: &mut Session, feed: Feed) {
    let mut preview = Preview::new();
    preview.presentation = Some(Presentation {
        scope: feed.visible.clone(),
        events: session.events.clone(),
    });
    tokio::select! {
        () = super::serve(&mut preview, session) => {},
        () = feed.run(None) => {},
    }
}
