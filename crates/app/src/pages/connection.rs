use crate::{
    components::{ActionButton, Card, Ui, column, row},
    format::{bytes, date_time, duration, rate},
    model::Action,
    monitor::{ConnectionDetail, Control},
    typography::{body_strong, number},
};
use gpui::{Div, div, prelude::*, px};
use mihomo_backend::controller::{Connection, Network};

pub(super) fn destination(flow: &Connection) -> String {
    flow.destination_ip.map_or_else(
        || format!("—:{}", flow.destination_port),
        |ip| std::net::SocketAddr::new(ip, flow.destination_port).to_string(),
    )
}
pub(super) fn protocol(network: Network) -> &'static str {
    match network {
        Network::Tcp => "TCP",
        Network::Udp => "UDP",
    }
}

pub(super) fn rule(flow: &Connection) -> String {
    match (flow.rule.trim(), flow.rule_payload.trim()) {
        ("", payload) => payload.to_owned(),
        (rule, "") => rule.to_owned(),
        (rule, payload) => format!("{rule}({payload})"),
    }
}
pub(super) fn chain(flow: &Connection) -> String {
    flow.chains
        .iter()
        .rev()
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join("  →  ")
}

type Section = (&'static str, Vec<(&'static str, String)>);
fn sections(detail: &ConnectionDetail) -> [Section; 4] {
    let f = &detail.flow;
    let active = detail.closed_at.is_none();
    let text = |v: &str| {
        if v.trim().is_empty() {
            "—".to_owned()
        } else {
            v.to_owned()
        }
    };
    let mut basic = vec![
        ("状态", if active { "活跃" } else { "已关闭" }.into()),
        ("协议", protocol(f.network).into()),
        ("建立时间", date_time(f.started_at_unix_ms)),
    ];
    if let Some(end) = detail.closed_at {
        basic.push(("关闭时间", date_time(end)));
    }
    basic.extend([
        (
            if active { "持续时长" } else { "总时长" },
            duration(
                f.started_at_unix_ms,
                detail.closed_at.unwrap_or(detail.observed_at),
            ),
        ),
        ("进程", text(f.process.as_deref().unwrap_or(""))),
        ("连接 ID", f.id.to_string()),
    ]);
    let endpoints = vec![
        ("目标域名", text(f.host.as_deref().unwrap_or(""))),
        ("目标地址", destination(f)),
        (
            "来源地址",
            f.source.map_or_else(|| "—".into(), |s| s.to_string()),
        ),
    ];
    let mut traffic = vec![
        ("累计上传", bytes(f.upload_bytes)),
        ("累计下载", bytes(f.download_bytes)),
        (
            "总计",
            bytes(f.download_bytes.saturating_add(f.upload_bytes)),
        ),
    ];
    if active {
        traffic.extend([
            (
                "上传速率",
                detail
                    .rate
                    .map_or_else(|| "—".into(), |v| rate(v.upload_rate)),
            ),
            (
                "下载速率",
                detail
                    .rate
                    .map_or_else(|| "—".into(), |v| rate(v.download_rate)),
            ),
        ]);
    } else if let Some(speed) = detail.rate {
        traffic.extend([
            ("末次上传速率", rate(speed.upload_rate)),
            ("末次下载速率", rate(speed.download_rate)),
        ]);
    }
    [
        ("基本信息", basic),
        ("来源与目标", endpoints),
        ("流量统计", traffic),
        (
            "路由链路",
            vec![("命中规则", text(&rule(f))), ("代理链路", text(&chain(f)))],
        ),
    ]
}

pub(crate) fn report(detail: &ConnectionDetail) -> String {
    sections(detail)
        .into_iter()
        .map(|(title, fields)| {
            let mut lines = vec![format!("【{title}】")];
            lines.extend(
                fields
                    .into_iter()
                    .map(|(label, value)| format!("{label}　{value}")),
            );
            lines.join("\r\n")
        })
        .collect::<Vec<_>>()
        .join("\r\n\r\n")
}

fn card(ui: &Ui<'_, '_>, (title, fields): Section) -> Div {
    Card::panel(ui)
        .debug_selector(|| format!("section-{title}"))
        .px(px(16.))
        .py(px(8.))
        .gap(px(4.))
        .child(body_strong(title))
        .children(fields.into_iter().map(|(label, value)| {
            row()
                .items_start()
                .gap(px(12.))
                .child(
                    div()
                        .flex_none()
                        .debug_selector(|| format!("label-{label}"))
                        .w(px(88.))
                        .whitespace_nowrap()
                        .line_height(px(20.))
                        .text_size(px(13.))
                        .text_color(ui.colors.secondary)
                        .child(label),
                )
                .child(
                    number(value, 13.)
                        .debug_selector(|| format!("value-{label}"))
                        .line_height(px(20.))
                        .flex_1()
                        .min_w_0(),
                )
        }))
}

pub(super) fn drawer(ui: &Ui<'_, '_>, detail: &ConnectionDetail) -> Div {
    let body = column()
        .id("connection-detail")
        .debug_selector(|| "connection-viewport".into())
        .min_h_0()
        .flex_1()
        .map(|el| ui.scroll.form.panel(ui, el, crate::scroll::Axis::Vertical))
        .gap(px(8.))
        .children(
            sections(detail)
                .into_iter()
                .map(|section| card(ui, section)),
        );
    let footer = super::footer(ui)
        .justify_end()
        .child(
            ActionButton::Secondary
                .render(ui, "复制详情", Action::Monitor(Control::CopyDetails))
                .debug_selector(|| "copy-details".into()),
        )
        .when(detail.closed_at.is_none(), |el| {
            el.child(
                ActionButton::Destructive
                    .enabled(
                        ui,
                        "断开连接",
                        Action::Monitor(Control::Close(detail.flow.id)),
                        ui.model.pending.is_none(),
                    )
                    .debug_selector(|| "detail-close".into()),
            )
        });
    super::panel(ui)
        .track_focus(&ui.fields.viewer_focus)
        .child(body)
        .child(footer)
}
