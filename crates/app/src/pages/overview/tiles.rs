use crate::{
    bridge::{Snapshot, State},
    components::{ActionButton, Card, ToggleSwitch, Ui, column, row},
    icons,
    model::{Action, Group, Outbound, Setting},
    pages::{proxies::latency, proxy_label, recovery},
    surface::OVERLAY,
    typography::{body_strong, number},
    workspace::delay,
};
use gpui::{Div, div, prelude::*, px};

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
    let mut status = row().gap(px(6.)).text_color(ui.colors.secondary);
    if let Some(p) = proxy {
        status = status
            .child(div().size(px(6.)).rounded_full().bg(latency(ui.colors, p)))
            .child(number(delay(p), 12.));
    } else {
        status = status.child(number("—", 12.));
    }
    let top = row()
        .child(icons::outbound())
        .child(status.when(target.is_some(), |el| el.child(icons::forward())));
    let body = content(ui, top, title, member);
    let card = Card::panel(ui)
        .h_full()
        .debug_selector(|| "overview-outbound".into());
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
    if s.state == State::Running
        && let Some(port) = s.port
    {
        format!("{label} · :{port}")
    } else {
        label.to_owned()
    }
}

pub(super) fn proxy(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let detail = proxy_detail(s);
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
        .child(content(
            ui,
            row().child(icons::system_proxy()).child(control),
            "系统代理",
            &detail,
        ))
}

pub(super) fn tun(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let detail = s.tun_difference().map_or_else(
        || format!("{} · 接管系统流量", Group::Stack.label(s)),
        str::to_owned,
    );
    let control = ToggleSwitch::control(ui, Setting::Tun, "TUN 虚拟网卡", detail.clone())
        .debug_selector(|| "tun-switch".into());
    Card::panel(ui)
        .h_full()
        .debug_selector(|| "overview-tun".into())
        .child(content(
            ui,
            row().child(icons::network_adapter()).child(control),
            "TUN 虚拟网卡",
            &detail,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_port_is_never_reported_as_a_live_listener() {
        let mut s = Snapshot::empty(State::Running);
        assert_eq!(proxy_detail(&s), "状态未知");
        s.port = Some(7890);
        assert_eq!(proxy_detail(&s), "状态未知 · :7890");
        s.state = State::Stopped;
        assert_eq!(proxy_detail(&s), "状态未知");
    }
}
