use super::shapes::{Anchor, Shape, Stamp, Tint, unit};
use crate::{
    bridge::{Snapshot, State},
    components::{ActionButton, Card, ToggleSwitch, Ui, column, row},
    icons,
    model::{Action, Group, Outbound, Setting},
    pages::{proxies::latency, proxy_label, recovery},
    surface::OVERLAY,
    theme::{EffectiveMaterial, Palette, mix},
    typography::{body_strong, number},
    workspace::delay,
};
use gpui::{Div, Rgba, div, prelude::*, px, rgb};
use mihomo_backend::windows::ProxyOwnership;

fn quick_icon(p: &Palette, icon: impl IntoElement, ink: Rgba, t: f32) -> Div {
    row()
        .flex_none()
        .size(px(30.))
        .justify_center()
        .when(p.material != EffectiveMaterial::Contrast, |el| {
            let bg = ink.alpha(if p.dark { 0.15 } else { 0.11 });
            el.rounded(px(9.))
                .bg(mix(p.subtle_hover, bg, t))
                .text_color(mix(p.secondary, ink, t))
        })
        .child(icon)
}

fn toggle_progress(ui: &Ui<'_, '_>, setting: Setting) -> f32 {
    unit(ui.model.switch_value(setting, ui.model.enabled(setting)))
}

// Keep the artwork to the right of the titles on the narrowest (160 px) tiles.
fn tile_scale(wide: bool) -> f32 {
    if wide { 1. } else { 0.70 }
}

pub(super) fn outbound_stamp(p: &Palette, t: f32, wide: bool) -> Stamp {
    Shape::SoftBurst
        .stamp(Tint::Mint.wash(p), 120., -8. + 20. * t, (-28., -24.))
        .scaled(tile_scale(wide) * (1. + 0.06 * t))
}

pub(super) fn proxy_stamps(p: &Palette, t: f32, wide: bool) -> [Stamp; 2] {
    let center = (-29., -23.);
    let scale = tile_scale(wide);
    [
        Shape::Circle
            .stamp(Tint::Slate.wash(p).opacity(1. - t), 120., 0., center)
            .scaled(scale * (0.95 - 0.30 * t)),
        Shape::Gem
            .stamp(Tint::Blue.wash(p).opacity(t), 120., -20. * (1. - t), center)
            .scaled(scale * (0.6 + 0.4 * t)),
    ]
}

pub(super) fn tun_stamp(p: &Palette, t: f32, wide: bool) -> Stamp {
    let tint = mix(Tint::Slate.wash(p), Tint::Sky.wash(p), t);
    Shape::Clover8
        .stamp(tint, 120., -20. * (1. - t), (-26., -22.))
        .scaled(tile_scale(wide) * (0.84 + 0.16 * t))
}

fn content(ui: &Ui<'_, '_>, top: Div, title: &str, detail: &str) -> Div {
    column()
        .size_full()
        .p(px(16.))
        .justify_between()
        .child(top.h(px(32.)).flex_none().gap(px(8.)).justify_between())
        .child(
            column()
                .gap(px(4.))
                .child(body_strong(title.to_owned()).truncate())
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(ui.colors.secondary)
                        .line_clamp(2)
                        .child(detail.to_owned()),
                ),
        )
}

pub(super) fn outbound(ui: &Ui<'_, '_>) -> Div {
    let (target, title, member, proxy) = match ui.model.outbound() {
        Outbound::Direct => (None, "直连模式", "DIRECT", None),
        Outbound::Unavailable(reason) => (None, "当前出站", reason, None),
        Outbound::Group {
            target,
            name,
            member,
            proxy,
        } => (Some(target), name, member, proxy),
    };
    let colors = ui.colors;
    let mut status = row().min_w_0().gap(px(4.)).text_color(colors.secondary);
    if let Some(p) = proxy {
        let ink = latency(colors, p);
        status = status
            .when(colors.material != EffectiveMaterial::Contrast, |el| {
                el.h(px(24.))
                    .px(px(7.))
                    .rounded_full()
                    .bg(ink.alpha(if colors.dark { 0.15 } else { 0.10 }))
            })
            .child(div().size(px(6.)).flex_none().rounded_full().bg(ink))
            .child(number(delay(p), 12.).min_w_0().truncate());
    } else {
        status = status.child(number("—", 12.));
    }
    let mint = rgb(if colors.dark { 0x64_dc8a } else { 0x10_8051 });
    let top = row()
        .child(quick_icon(colors, icons::outbound(), mint, 1.))
        .child(status.when(target.is_some(), |el| el.child(icons::forward())));
    let body = content(ui, top, title, member);
    let t = unit(ui.highlight("outbound"));
    let burst = outbound_stamp(colors, t, ui.wide);
    let card = Card::panel(ui)
        .h_full()
        .debug_selector(|| "overview-outbound".into())
        .children(Anchor::BottomRight.layer(colors, [burst]));
    if let Some(target) = target {
        let button = ui
            .button_in(
                "outbound",
                usize::MAX,
                format!("查看策略组 {title}，{member}"),
                Action::OpenGroup(target),
            )
            .size_full()
            .rounded(px(OVERLAY))
            .bg(ui.selection_fill("outbound", false))
            .child(body);
        card.child(button)
    } else {
        card.child(body)
    }
}

fn proxy_detail(s: &Snapshot) -> String {
    let label = proxy_label(s);
    // Only the live snapshot confirms a listening port. Saved settings can be pending.
    match s.state {
        State::Running => s
            .port
            .map_or_else(|| label.to_owned(), |port| format!("{label} · :{port}")),
        State::Offline
        | State::Connecting
        | State::Stopped
        | State::Starting
        | State::Reloading
        | State::Stopping
        | State::Retrying
        | State::Failed(_) => {
            let auto_resume = s.ownership() == Some(ProxyOwnership::Unowned)
                && s.settings.system_proxy_enabled
                && !s.settings.system_proxy_overridden;
            if auto_resume {
                format!("{label} · 启动后恢复")
            } else {
                label.to_owned()
            }
        }
    }
}

fn tun_detail(s: &Snapshot) -> String {
    if let Some(diff) = s.tun_difference() {
        return diff.to_owned();
    }
    let stack = Group::Stack.label(s);
    let enabled = s.settings.runtime.tun.enable;
    let status = match s.state {
        State::Running if enabled => "接管系统流量",
        State::Offline
        | State::Connecting
        | State::Stopped
        | State::Starting
        | State::Reloading
        | State::Stopping
        | State::Retrying
        | State::Failed(_)
            if enabled =>
        {
            "启动后接管"
        }
        State::Running
        | State::Offline
        | State::Connecting
        | State::Stopped
        | State::Starting
        | State::Reloading
        | State::Stopping
        | State::Retrying
        | State::Failed(_) => "未启用",
    };
    format!("{stack} · {status}")
}

fn tun_active(s: &Snapshot, hero_running: f32, switch: f32) -> f32 {
    let running = unit(hero_running);
    if s.tun_difference().is_some()
        && let Some(applied) = s.applied
    {
        return if applied.runtime.tun_enabled {
            running
        } else {
            0.
        };
    }
    running * unit(switch)
}

pub(super) fn proxy(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let detail = proxy_detail(s);
    let p = ui.colors;
    let t = toggle_progress(ui, Setting::Proxy);
    let icon = quick_icon(p, icons::system_proxy(), p.accent, t);
    let control = if let Some((text, action)) = recovery(s) {
        ActionButton::Secondary
            .render(ui, text, action)
            .w(px(88.))
            .whitespace_nowrap()
            .debug_selector(|| "proxy-recovery".into())
    } else {
        ToggleSwitch::control(ui, Setting::Proxy, "系统代理", detail.clone())
            .debug_selector(|| "proxy-switch".into())
    };
    Card::panel(ui)
        .h_full()
        .debug_selector(|| "overview-proxy".into())
        .children(Anchor::BottomRight.layer(p, proxy_stamps(p, t, ui.wide)))
        .child(content(
            ui,
            row().child(icon).child(control),
            "系统代理",
            &detail,
        ))
}

pub(super) fn tun(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let p = ui.colors;
    let t = tun_active(s, ui.model.hero_running, toggle_progress(ui, Setting::Tun));
    let sky = rgb(if p.dark { 0x62_cfff } else { 0x02_77b0 });
    let icon = quick_icon(p, icons::network_adapter(), sky, t);
    let detail = tun_detail(s);
    let control = ToggleSwitch::control(ui, Setting::Tun, "TUN 虚拟网卡", detail.clone())
        .debug_selector(|| "tun-switch".into());
    Card::panel(ui)
        .h_full()
        .debug_selector(|| "overview-tun".into())
        .children(Anchor::BottomRight.layer(p, [tun_stamp(p, t, ui.wide)]))
        .child(content(
            ui,
            row().child(icon).child(control),
            "TUN 虚拟网卡",
            &detail,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mihomo_backend::{
        config::RoutingMode,
        lifecycle::{AppliedConfig, LiveRuntime},
        update::Sha256Digest,
        windows::{ProxySettings, SystemProxyStatus},
    };
    use std::num::NonZeroU16;

    fn status(ownership: ProxyOwnership) -> SystemProxyStatus {
        SystemProxyStatus {
            connection: None,
            ownership,
            current: ProxySettings {
                flags: 1,
                server: None,
                bypass: None,
                auto_config_url: None,
            },
        }
    }

    fn applied(tun_enabled: bool) -> AppliedConfig {
        AppliedConfig {
            runtime: LiveRuntime {
                mode: RoutingMode::Rule,
                mixed_port: NonZeroU16::MIN,
                tun_enabled,
            },
            digest: Sha256Digest([0; 32]),
        }
    }

    #[test]
    fn saved_port_is_never_reported_as_a_live_listener() {
        let mut s = Snapshot::empty(State::Running);
        assert_eq!(proxy_detail(&s), "状态未知");
        s.port = Some(7890);
        assert_eq!(proxy_detail(&s), "状态未知 · :7890");
        s.state = State::Stopped;
        assert_eq!(proxy_detail(&s), "状态未知");
    }

    #[test]
    fn stopped_proxy_surfaces_auto_resume_only_when_unowned_and_not_overridden() {
        let mut s = Snapshot::empty(State::Stopped);
        s.proxy = Some(status(ProxyOwnership::Unowned));
        s.settings.system_proxy_enabled = false;
        assert_eq!(proxy_detail(&s), "未接管");

        s.settings.system_proxy_enabled = true;
        assert_eq!(proxy_detail(&s), "未接管 · 启动后恢复");

        s.settings.system_proxy_overridden = true;
        assert_eq!(proxy_detail(&s), "外部已更改");

        s.settings.system_proxy_overridden = false;
        s.proxy = Some(status(ProxyOwnership::RestorePending));
        assert_eq!(proxy_detail(&s), "待恢复");
    }

    #[test]
    fn tun_copy_and_glow_distinguish_live_takeover_from_saved_intent() {
        let mut s = Snapshot::empty(State::Stopped);
        let stack = Group::Stack.label(&s);
        s.settings.runtime.tun.enable = false;
        assert_eq!(tun_detail(&s), format!("{stack} · 未启用"));
        assert!((tun_active(&s, 0., 0.) - 0.).abs() < f32::EPSILON);

        s.settings.runtime.tun.enable = true;
        assert_eq!(tun_detail(&s), format!("{stack} · 启动后接管"));
        assert!((tun_active(&s, 0., 1.) - 0.).abs() < f32::EPSILON);

        s.state = State::Running;
        s.applied = Some(applied(true));
        assert_eq!(tun_detail(&s), format!("{stack} · 接管系统流量"));
        assert!((tun_active(&s, 1., 1.) - 1.).abs() < f32::EPSILON);

        s.settings.runtime.tun.enable = false;
        assert_eq!(tun_detail(&s), "当前已开启 · 关闭尚未生效");
        assert!((tun_active(&s, 1., 0.) - 1.).abs() < f32::EPSILON);

        s.applied = Some(applied(false));
        assert_eq!(tun_detail(&s), format!("{stack} · 未启用"));
        assert!((tun_active(&s, 1., 0.) - 0.).abs() < f32::EPSILON);

        s.settings.runtime.tun.enable = true;
        assert_eq!(tun_detail(&s), "当前已关闭 · 开启尚未生效");
        assert!((tun_active(&s, 1., 1.) - 0.).abs() < f32::EPSILON);
    }
}
