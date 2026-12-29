use super::overview::bytes;
use crate::{
    bridge::State,
    components::{ActionButton, CatalogHeader, GlassCard, SegmentedControl, Ui, column, row},
    model::{Action, Page},
    monitor::{Control, Tab},
    theme::{COBALT, GRAPHITE, INK, LINE, MUTED, RED, mix},
    typography::{catalog, number},
    workspace::{Confirm, Strip},
};
use gpui::{Div, div, prelude::*, px, rgb, rgba};
use mihomo_backend::controller::{Connection, LogSeverity, Network};

fn address(flow: &Connection) -> String {
    if let Some(host) = &flow.host
        && !host.is_empty()
    {
        return host.clone();
    }
    flow.destination_ip.map_or_else(
        || format!("—:{}", flow.destination_port),
        |ip| std::net::SocketAddr::new(ip, flow.destination_port).to_string(),
    )
}
fn route(flow: &Connection) -> String {
    let chain = flow
        .chains
        .iter()
        .rev()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("  →  ");
    if flow.rule.is_empty() {
        chain
    } else {
        format!("{}   ·   {chain}", flow.rule)
    }
}

fn connection_row(ui: &Ui<'_, '_>, position: usize) -> Div {
    let model = ui.model;
    let Some(flow) = model
        .desk
        .monitor
        .connections
        .get(position)
        .and_then(|i| model.metrics.flows.as_ref()?.connections.get(*i))
    else {
        return div();
    };
    let protocol = match flow.network {
        Network::Tcp => "TCP",
        Network::Udp => "UDP",
    };
    let process = flow
        .process
        .as_deref()
        .and_then(|name| name.rsplit(['\\', '/']).next())
        .unwrap_or("—");
    let main = column()
        .flex_1()
        .min_w_0()
        .gap(px(3.))
        .child(
            row()
                .gap(px(8.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(INK))
                        .child(address(flow)),
                )
                .child(
                    catalog(protocol)
                        .flex_none()
                        .text_color(rgb(GRAPHITE))
                        .px(px(6.))
                        .rounded(px(5.))
                        .bg(rgb(MUTED).alpha(0.09)),
                )
                .child(
                    div()
                        .truncate()
                        .max_w(px(if ui.wide { 145. } else { 84. }))
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(process.to_owned()),
                ),
        )
        .child(
            div()
                .truncate()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(rgb(MUTED))
                .child(route(flow)),
        );
    let volume = column()
        .flex_none()
        .items_end()
        .gap(px(2.))
        .child(number(format!("↑ {}", bytes(flow.upload_bytes)), 12.).text_color(rgb(MUTED)))
        .child(number(format!("↓ {}", bytes(flow.download_bytes)), 12.).text_color(rgb(GRAPHITE)));
    let scope = usize::try_from(flow.id.as_u128() & usize::MAX as u128).unwrap_or_default();
    let highlight = ui.highlight_in("disconnect", scope);
    let close = ui
        .button_in(
            "disconnect",
            scope,
            "断开此连接",
            Action::Monitor(Control::Close(flow.id)),
        )
        .aria_description(address(flow))
        .size(px(30.))
        .flex_none()
        .rounded_full()
        .text_size(px(18.))
        .text_color(mix(MUTED, RED, (2. * highlight).min(1.)))
        .bg(rgb(RED).alpha(0.14 * highlight))
        .child("×");
    row()
        .gap(px(13.))
        .border_b_1()
        .border_color(rgba(LINE))
        .child(main)
        .child(volume)
        .child(close)
}

fn timestamp(ms: u64) -> String {
    let seconds = ms / 1000;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}
fn log_row(ui: &Ui<'_, '_>, position: usize) -> Div {
    let model = ui.model;
    let Some(entry) = model
        .desk
        .monitor
        .logs
        .get(position)
        .and_then(|i| model.metrics.logs.get(*i))
    else {
        return div();
    };
    let (tag, color) = match entry.severity {
        LogSeverity::Debug => ("DBG", MUTED),
        LogSeverity::Info => ("INFO", COBALT),
        LogSeverity::Warning => ("WARN", 0x9a_630f),
        LogSeverity::Error | LogSeverity::Fatal => ("ERR", RED),
    };
    row()
        .gap(px(if ui.wide { 17. } else { 10. }))
        .border_b_1()
        .border_color(rgba(LINE))
        .child(
            number(timestamp(entry.received_at_unix_ms), 12.)
                .flex_none()
                .text_color(rgb(MUTED)),
        )
        .child(
            row()
                .gap(px(7.))
                .w(px(56.))
                .flex_none()
                .child(div().size(px(6.)).rounded_full().bg(rgb(color)))
                .child(catalog(tag).text_color(rgb(color))),
        )
        .child(
            number(entry.payload.clone(), 13.)
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(GRAPHITE)),
        )
}
fn summary(ui: &Ui<'_, '_>) -> Div {
    let monitor = &ui.model.desk.monitor;
    let metrics = &ui.model.metrics;
    let text = if metrics.failed {
        "读取中断，请暂停后继续".into()
    } else if monitor.tab == Tab::Logs {
        format!("{} / {}  ·  UTC", monitor.logs.len(), metrics.logs.len())
    } else {
        metrics.flows.as_ref().map_or_else(
            || "等待连接数据".into(),
            |data| {
                format!(
                    "活跃 {}  ·  ↑ {}  ↓ {}",
                    data.connections.len(),
                    bytes(data.upload_total_bytes),
                    bytes(data.download_total_bytes)
                )
            },
        )
    };
    number(text, 12.).text_color(rgb(MUTED)).truncate()
}
fn tools(ui: &Ui<'_, '_>) -> Div {
    let desk = &ui.model.desk;
    let logs = desk.monitor.tab == Tab::Logs;
    let field = if logs {
        &ui.fields.logs
    } else {
        &ui.fields.connections
    };
    let mut tools = row()
        .flex_none()
        .gap(px(9.))
        .child(super::search(ui, field));
    if logs {
        tools = tools.child(SegmentedControl::strip(ui, Strip::Level));
    }
    let button = |style: ActionButton, title, control| {
        style
            .render(ui, title, Action::Monitor(control))
            .px(px(12.))
            .min_w(px(60.))
    };
    tools = tools.child(button(
        ActionButton::Secondary,
        if desk.monitor.paused() {
            "继续"
        } else {
            "暂停"
        },
        Control::Pause,
    ));
    if logs {
        tools.child(button(ActionButton::Ghost, "清空", Control::Clear))
    } else if desk.confirm == Confirm::CloseAll {
        tools
            .child(button(
                ActionButton::Destructive,
                "确认断开",
                Control::CloseAll,
            ))
            .child(button(ActionButton::Ghost, "取消", Control::Cancel))
    } else {
        tools.child(button(
            ActionButton::Destructive,
            "全部断开",
            Control::AskClose,
        ))
    }
}
pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let monitor = &ui.model.desk.monitor;
    let page = column().child(CatalogHeader::render(
        ui,
        Page::Activity,
        "查看实时网络请求与内核运行记录。",
    ));
    if ui.model.snapshot.state != State::Running {
        return page.child(super::stopped(ui));
    }
    let table = match monitor.tab {
        Tab::Connections => super::table(
            ui,
            &ui.scroll.connections,
            format!("flows-{}", monitor.connection_query),
            monitor.connections.len(),
            62.,
            "暂无匹配的连接",
            connection_row,
        ),
        Tab::Logs => super::table(
            ui,
            &ui.scroll.logs,
            format!("logs-{:?}-{}", monitor.level, monitor.log_query),
            monitor.logs.len(),
            36.,
            "暂无匹配的日志",
            log_row,
        ),
    };
    page.child(
        row()
            .justify_between()
            .flex_none()
            .gap(px(12.))
            .child(SegmentedControl::strip(ui, Strip::Activity))
            .child(summary(ui)),
    )
    .child(tools(ui).my(ui.fit(17., 11.)))
    .child(
        GlassCard::panel()
            .min_h_0()
            .flex_1()
            .px(px(if ui.wide { 21. } else { 14. }))
            .py(px(7.))
            .child(table),
    )
}
