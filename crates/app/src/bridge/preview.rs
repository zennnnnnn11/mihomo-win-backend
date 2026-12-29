//! Pure in-memory backend. Does not discover paths, open IPC, or touch `WinINet`.
use super::{
    AppId, Command, Outcome, Service, Session, Snapshot, State, Uwp, bypass, telemetry::Feed,
};
use mihomo_backend::{
    SubscriptionUsage,
    config::TunStack,
    update::{UpdateProgress, UpdateStage},
    windows::{
        AutostartStatus, FirewallRuleState, FirewallStatus, ProxyOwnership, ProxySettings,
        StartupApproval, SystemProxyStatus,
    },
};
use std::sync::Arc;

struct Preview(Snapshot);
impl Preview {
    fn new() -> Self {
        let mut s = Snapshot::empty(State::Running);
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
        super::fixtures::seed(&mut s);
        s.startup = Some(AutostartStatus {
            run_entry_matches: false,
            approval: StartupApproval::Unset,
        });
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
        Self(s)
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
    fn execute(&mut self, c: Command) -> impl Future<Output = Outcome> {
        std::future::ready(self.apply(c))
    }
    async fn changed(&mut self) {
        std::future::pending::<()>().await;
    }
}
impl Preview {
    fn current(&mut self) -> Snapshot {
        let s = &mut self.0;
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
        s.clone()
    }
    fn apply(&mut self, c: Command) -> Outcome {
        let s = &mut self.0;
        match c {
            Command::SetRuleDisabled(change) => {
                let rule = Arc::make_mut(&mut s.rules)
                    .iter_mut()
                    .find(|r| r.index == change.index)
                    .ok_or("规则已变化，请刷新")?;
                rule.disabled = change.disabled;
            }
            Command::Nodes(op) => return Arc::make_mut(&mut s.nodes).preview(op),
            Command::Profile(op) => return super::fixtures::apply(s, *op),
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
                    stage: UpdateStage::Complete,
                });
            }
            Command::SetSystemProxy(true)
            | Command::ReloadCore
            | Command::RestartCore
            | Command::FlushDnsCache
            | Command::FlushFakeipCache
                if s.state != State::Running =>
            {
                return Err("请先启动内核");
            }
            Command::SetSystemProxy(on) => s.settings.system_proxy_enabled = on,
            _ => {}
        }
        Ok("预览已更新")
    }
}
pub(super) async fn run(session: &mut Session, feed: Feed) {
    let mut preview = Preview::new();
    tokio::select! {
        () = super::serve(&mut preview, session) => {},
        () = feed.run(None) => {},
    }
}
