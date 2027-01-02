//! Cartesian contract for the projections used by the window and notification icon.
use super::{core_action, profiles, proxy_label, recovery, secondary_action};
use crate::{
    bridge::{Command, CommandError, ConfigSync, Edit, Event, Snapshot, State, catalog::Profile},
    desktop,
    kinetic::Symbol,
    model::{Action, AppModel, DraftChange, Form, Group, Setting},
    workspace::Task,
};
use mihomo_backend::{
    ProfileMode,
    config::RoutingMode,
    lifecycle::{AppliedConfig, CoreFailure, LiveRuntime},
    update::Sha256Digest,
    windows::{ProxyOwnership, ProxySettings, SystemProxyStatus},
};

const STATES: [State; 14] = [
    State::Connecting,
    State::Offline,
    State::Stopped,
    State::Running,
    State::Starting,
    State::Retrying,
    State::Reloading,
    State::Stopping,
    State::Failed(CoreFailure::InvalidConfig),
    State::Failed(CoreFailure::IntegrityCheck),
    State::Failed(CoreFailure::Spawn),
    State::Failed(CoreFailure::HealthCheck),
    State::Failed(CoreFailure::CrashLoop),
    State::Failed(CoreFailure::StopTimeout),
];
const MODES: [RoutingMode; 3] = [RoutingMode::Rule, RoutingMode::Global, RoutingMode::Direct];
const BOOLS: [bool; 2] = [false, true];

fn pairs<T: Copy, const N: usize>(values: [T; N]) -> impl Iterator<Item = (T, Option<T>)> {
    values.into_iter().flat_map(move |saved| {
        std::iter::once(None)
            .chain(values.map(Some))
            .map(move |live| (saved, live))
    })
}

#[test]
fn desktop_projection_truth_table() {
    use ProxyOwnership::{ExternallyChanged, Owned, Pending, RestorePending, Unowned};
    let mut model = AppModel::new(true, false);
    let mut rows = 0;
    let mut paired = 0;
    for state in STATES {
        model.snapshot.state = state;
        for sync in [
            ConfigSync::Current,
            ConfigSync::Pending,
            ConfigSync::Unknown,
        ] {
            model.snapshot.sync = sync;
            for ownership in [
                None,
                Some(Unowned),
                Some(Pending),
                Some(Owned),
                Some(RestorePending),
                Some(ExternallyChanged),
            ] {
                model.snapshot.proxy = ownership.map(|ownership| SystemProxyStatus {
                    connection: None,
                    current: ProxySettings {
                        flags: 3,
                        server: None,
                        bypass: None,
                        auto_config_url: None,
                    },
                    ownership,
                });
                for (mode, live_mode) in pairs(MODES) {
                    model.snapshot.settings.runtime.mode = mode;
                    for (tun, live_tun) in pairs(BOOLS) {
                        model.snapshot.settings.runtime.tun.enable = tun;
                        let n = check_library(&mut model, ownership, live_mode, live_tun);
                        rows += n;
                        if live_mode.is_some() == live_tun.is_some() {
                            paired += n;
                        }
                    }
                }
            }
        }
    }
    println!("{rows} desktop projection combinations ({paired} with paired runtime availability)");
    assert_eq!((rows, paired), (2_612_736, 1_524_096));
}

fn check_proxy(model: &AppModel, ownership: Option<ProxyOwnership>) {
    let (label, action) = match ownership {
        None => ("状态未知", None),
        Some(ProxyOwnership::Unowned) => ("未接管", None),
        Some(ProxyOwnership::Owned) => ("已接管", None),
        Some(ProxyOwnership::Pending | ProxyOwnership::RestorePending) => {
            ("待恢复", Some(("恢复", Action::Recover)))
        }
        Some(ProxyOwnership::ExternallyChanged) => (
            "外部已更改",
            Some(("重新接管", Action::Toggle(Setting::Proxy))),
        ),
    };
    assert_eq!(proxy_label(&model.snapshot), label);
    assert_eq!(recovery(&model.snapshot), action);
    assert_eq!(
        model.enabled(Setting::Proxy),
        ownership == Some(ProxyOwnership::Owned)
    );
}

fn route(mode: RoutingMode) -> (&'static str, Symbol) {
    match mode {
        RoutingMode::Rule => ("规则", Symbol::Rule),
        RoutingMode::Global => ("全局", Symbol::Global),
        RoutingMode::Direct => ("直连", Symbol::Direct),
    }
}

fn check_runtime(model: &mut AppModel, live: Option<(RoutingMode, bool)>) {
    let s = &mut model.snapshot;
    s.applied = live.map(|(mode, tun_enabled)| AppliedConfig {
        digest: Sha256Digest([1; 32]),
        runtime: LiveRuntime {
            mode,
            tun_enabled,
            mixed_port: 7890.try_into().unwrap(),
        },
    });
    s.port = live.map(|_| 7890);
    let tun = s.settings.runtime.tun.enable;
    let mode = s.settings.runtime.mode;
    let tray = desktop::summary(s);
    assert_eq!(tray.mode, mode);
    assert_eq!(Group::Route.label(s), route(mode).0);
    assert_eq!(tray.tun.checked, tun);
    assert_eq!(tray.tun.pending, live.is_some_and(|(_, on)| on != tun));
    assert_eq!(tray.pending, s.sync == ConfigSync::Pending);
    assert_eq!(tray.proxy, s.ownership() == Some(ProxyOwnership::Owned));

    let suffix = match s.sync {
        ConfigSync::Current => "",
        ConfigSync::Pending => " · 有更改待应用",
        ConfigSync::Unknown => " · 配置状态待确认",
    };
    let title = s.state.title();
    let tooltip = match live {
        None => format!("Meridian · {title}{suffix}"),
        Some((mode, on)) => {
            let mode = route(mode).0;
            let tun = if on { "开启" } else { "关闭" };
            format!("Meridian · {title} (127.0.0.1:7890) · {mode}模式 · TUN 已{tun}{suffix}")
        }
    };
    assert_eq!(tray.tooltip, tooltip);
    let runtime_mode = live.map_or(mode, |(m, _)| m);
    assert_eq!(s.mode(), runtime_mode);
    let symbol = match s.state {
        State::Running => route(runtime_mode).1,
        State::Connecting | State::Starting | State::Reloading | State::Stopping => Symbol::Working,
        State::Retrying => Symbol::Retrying,
        State::Stopped => Symbol::Stopped,
        State::Offline => Symbol::Offline,
        State::Failed(_) => Symbol::Error,
    };
    assert_eq!(Symbol::for_model(model), symbol);
    assert_eq!(model.enabled(Setting::Tun), tun);
    for command in [
        model.command(Action::Toggle(Setting::Tun)),
        desktop::tray_command(tray.tun.action()),
    ] {
        assert!(matches!(command, Some(Command::Update(Edit::Tun(value))) if value != tun));
    }
}

fn check_library(
    model: &mut AppModel,
    ownership: Option<ProxyOwnership>,
    live_mode: Option<RoutingMode>,
    live_tun: Option<bool>,
) -> usize {
    // AppliedConfig confirms both fields together. For mixed presence, test each
    // projection with the other field held at its saved value.
    let saved = &model.snapshot.settings.runtime;
    let for_mode = live_mode.map(|m| (m, live_tun.unwrap_or(saved.tun.enable)));
    let for_tun = live_tun.map(|t| (live_mode.unwrap_or(saved.mode), t));
    let mut rows = 0;
    model.snapshot.library.clear();
    for count in 0..=2 {
        if count > 0 {
            model.snapshot.library.push(Profile {
                has_override: false,
                revision: None,
                name: format!("p{count}.yaml").parse().unwrap(),
                display: format!("Profile {count}"),
                mode: ProfileMode::Preserve,
                remote: None,
            });
        }
        model.snapshot.profiles = Some(count);
        for active in BOOLS {
            model.snapshot.settings.active_profile = model
                .snapshot
                .library
                .first()
                .filter(|_| active)
                .map(|p| p.name.clone());
            for configured in BOOLS {
                model.snapshot.settings.override_yaml = configured.then(|| "dns: {}".into());
                if for_mode != for_tun {
                    check_runtime(model, for_mode);
                }
                check_runtime(model, for_tun);
                check_proxy(model, ownership);
                for edited in BOOLS {
                    let s = &model.snapshot;
                    check_actions(s, active);
                    let status = super::pipeline::global_projection(s, edited).status;
                    assert_eq!(
                        status == "已生效",
                        !edited
                            && configured
                            && s.sync == ConfigSync::Current
                            && s.state == State::Running
                    );
                    assert_eq!(status == "未保存", edited);
                    rows += check_replies(model);
                }
            }
        }
    }
    rows
}

fn check_actions(s: &Snapshot, active: bool) {
    let primary = core_action(s);
    let secondary = secondary_action(s);
    let (status, sync) = match s.sync {
        ConfigSync::Current => ("当前使用", None),
        ConfigSync::Pending => ("使用中 · 更改待应用", Some(("应用更改", Action::Reload))),
        ConfigSync::Unknown => ("使用中 · 配置待确认", Some(("刷新状态", Action::Refresh))),
    };
    let start_label = match s.state {
        State::Failed(CoreFailure::StopTimeout) => {
            assert_eq!(primary, ("重试停止", Action::Stop));
            None
        }
        State::Running => {
            assert_eq!(primary, ("停止内核", Action::Stop));
            assert_eq!(secondary, sync.or(Some(("重载配置", Action::Reload))));
            assert_eq!(profiles::profile_status(s), status);
            None
        }
        State::Starting | State::Reloading | State::Stopping => {
            assert_eq!(primary, ("刷新状态", Action::Refresh));
            None
        }
        State::Offline | State::Connecting => {
            assert_eq!(primary, ("重新连接", Action::Refresh));
            None
        }
        State::Retrying => {
            assert_eq!(secondary, Some(("取消重试", Action::Stop)));
            Some("立即启动")
        }
        State::Stopped => Some("启动内核"),
        State::Failed(
            CoreFailure::InvalidConfig
            | CoreFailure::IntegrityCheck
            | CoreFailure::Spawn
            | CoreFailure::HealthCheck
            | CoreFailure::CrashLoop,
        ) => Some("重新启动"),
    };
    if !matches!(s.state, State::Running | State::Retrying) {
        assert_eq!(secondary, None);
    }
    assert_eq!(s.state.can_start(), start_label.is_some());
    if let Some(label) = start_label {
        if s.library.is_empty() {
            assert_eq!(primary, ("导入配置", Action::ChooseProfile));
        } else {
            assert_eq!(primary, (label, Action::Start));
        }
    }
    // Also exercise the card projection in isolation for an empty library.
    for i in 0..s.library.len().max(1) {
        let current = active && i == 0;
        let card = profiles::profile_action(s, current, i);
        if current && s.state == State::Running {
            assert_eq!(card, sync);
        } else if start_label.is_some() || s.state == State::Running {
            assert_eq!(card, Some(("启用", Action::Desk(Task::Activate(i)))));
        } else {
            assert_eq!(card, None);
        }
    }
}

fn check_replies(model: &mut AppModel) -> usize {
    let mut rows = 0;
    for (result, message, committed) in [
        (Ok("ok"), "ok", true),
        (Err(CommandError::Saved("saved")), "saved", true),
        (Err(CommandError::Failed("failed")), "failed", false),
    ] {
        // Window. The shell executes the returned draft change on the GPUI fields.
        model.pending = Some(Action::Desk(Task::Submit));
        model.desk.error = None;
        assert_eq!(
            model.complete(result),
            committed.then_some(DraftChange::CloseProfile)
        );
        assert_eq!(model.notice, Some(message));
        assert_eq!(model.desk.error, (!committed).then_some(message));
        model.notice = None;
        model.pending = Some(Action::Save(Form::Listener));
        assert_eq!(
            model.complete(result),
            committed.then_some(DraftChange::Accept(Form::Listener))
        );
        assert_eq!(model.notice, Some(message));
        assert_eq!(model.pending, None);
        rows += 1;

        // Headless. Success must not erase a warning waiting for the next window.
        let event = Event::Done(result);
        let warning = result.is_err().then_some(message);
        assert_eq!(desktop::retained_warning(None, &event), warning);
        assert_eq!(
            desktop::retained_warning(Some("prior"), &event),
            warning.or(Some("prior"))
        );
        rows += 1;
    }
    rows
}

#[test]
fn pipeline_projection_truth_table() {
    use crate::pipeline::Load;
    let mut rows = 0;
    for state in STATES {
        for sync in [
            ConfigSync::Current,
            ConfigSync::Pending,
            ConfigSync::Unknown,
        ] {
            for active in BOOLS {
                for configured in BOOLS {
                    for dirty in BOOLS {
                        for load in [
                            Load::Empty,
                            Load::Loading,
                            Load::Ready,
                            Load::Stale,
                            Load::Missing,
                            Load::Failed,
                        ] {
                            let p = super::pipeline::project(
                                state, sync, active, configured, dirty, load,
                            );
                            let running = state == State::Running && active;
                            let current = running && sync == ConfigSync::Current;
                            let ready = load == Load::Ready;
                            assert_eq!(p.clear, ready && (configured || dirty));
                            assert_eq!(p.save.is_some(), ready);
                            assert_eq!(p.save == Some("保存并应用"), ready && running);
                            assert_eq!(p.save == Some("保存覆写"), ready && !running);
                            let present = !matches!(load, Load::Missing | Load::Empty);
                            assert_eq!(p.view.is_some(), present);
                            assert_eq!(
                                p.view == Some("查看生效配置"),
                                present && !dirty && current
                            );
                            assert_eq!(
                                p.view == Some("查看编译配置"),
                                present && !dirty && !running
                            );
                            assert_eq!(
                                p.view == Some("查看已保存配置"),
                                present && (dirty || running && !current)
                            );
                            let settled =
                                !dirty && ready && (!active || sync == ConfigSync::Current);
                            assert_eq!(p.status == "未保存", dirty);
                            assert_eq!(p.status == "已生效", settled && configured && current);
                            assert_eq!(p.status == "未配置", settled && !configured);
                            assert_eq!(p.status == "已保存", settled && configured && !current);
                            assert_eq!(
                                p.status == "待应用",
                                !dirty && ready && active && sync == ConfigSync::Pending
                            );
                            assert_eq!(
                                p.status == "状态待确认",
                                !dirty && ready && active && sync == ConfigSync::Unknown
                            );
                            for (phase, label) in [
                                (Load::Empty, "暂无配置"),
                                (Load::Loading, "读取中"),
                                (Load::Failed, "读取失败"),
                                (Load::Stale, "配置已更新"),
                                (Load::Missing, "配置已删除"),
                            ] {
                                assert_eq!(p.status == label, !dirty && load == phase);
                            }
                            rows += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(rows, 2016);
}

#[test]
fn pipeline_mode_admission_truth_table() {
    use crate::pipeline::{Load, ModeGate};
    use ProfileMode::{ExtractNodes, Preserve};
    let mut rows = 0;
    let mut admitted = 0;
    for state in STATES {
        for load in [
            Load::Empty,
            Load::Loading,
            Load::Ready,
            Load::Stale,
            Load::Missing,
            Load::Failed,
        ] {
            for current in [None, Some(Preserve), Some(ExtractNodes)] {
                for next in [Preserve, ExtractNodes] {
                    for mask in 0..32 {
                        let gate = ModeGate {
                            current,
                            state,
                            load,
                            bound: mask & 1 == 0,
                            drafts: [mask & 2 != 0, mask & 4 != 0],
                            busy: mask & 8 != 0,
                            confirming: mask & 16 != 0,
                        };
                        let expected = mask == 0
                            && load == Load::Ready
                            && matches!(
                                state,
                                State::Offline | State::Stopped | State::Running | State::Failed(_)
                            )
                            && matches!(
                                (current, next),
                                (Some(Preserve), ExtractNodes) | (Some(ExtractNodes), Preserve)
                            );
                        assert_eq!(gate.allows(next), expected);
                        rows += 1;
                        admitted += usize::from(expected);
                    }
                }
            }
        }
    }
    assert_eq!((rows, admitted), (16_128, 18));
}
