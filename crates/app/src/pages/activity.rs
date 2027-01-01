use crate::{
    bridge::State,
    components::{ActionButton, Card, InfoBar, PageHeader, SegmentedControl, Ui, column, row},
    format::{bytes, timestamp, timestamp_zone},
    model::{Action, AppModel, Page},
    monitor::{Control, Tab},
    typography::{body_strong, caption, mono, number},
    workspace::{Confirm, Strip},
};
use gpui::{Div, div, prelude::*, px};
use mihomo_backend::controller::{Connection, LogEntry, LogSeverity, Network};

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
    const BREAKS: [char; 5] = ['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'];
    let mut route = match (flow.rule.trim(), flow.rule_payload.trim()) {
        ("", payload) => payload.to_owned(),
        (rule, "") => rule.to_owned(),
        (rule, payload) => format!("{rule}({payload})"),
    };
    let mut has_chain = false;
    for name in flow.chains.iter().rev().map(|name| name.trim()) {
        if name.is_empty() {
            continue;
        }
        if has_chain {
            route.push_str("  →  ");
        } else if !route.is_empty() {
            route.push_str("   ·   ");
        }
        route.push_str(name);
        has_chain = true;
    }
    if route.contains(BREAKS) {
        return route.replace("\r\n", " ").replace(BREAKS, " ");
    }
    route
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
                .child(body_strong(address(flow)).min_w_0().truncate())
                .child(crate::components::badge(ui, protocol).px(px(6.)))
                .child(
                    div()
                        .truncate()
                        .max_w(px(if ui.wide { 145. } else { 84. }))
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(ui.colors.secondary)
                        .child(process.to_owned()),
                ),
        )
        .child(
            div()
                .truncate()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(ui.colors.secondary)
                .child(route(flow)),
        );
    let volume = column()
        .flex_none()
        .w(px(98.))
        .items_end()
        .gap(px(2.))
        .child(
            number(format!("↑ {}", bytes(flow.upload_bytes)), 12.).text_color(ui.colors.secondary),
        )
        .child(number(format!("↓ {}", bytes(flow.download_bytes)), 12.));
    let scope = usize::from_le_bytes(std::array::from_fn(|i| flow.id.as_bytes()[i]));
    let close = crate::components::close_button(
        ui,
        "disconnect",
        scope,
        "断开此连接",
        Action::Monitor(Control::Close(flow.id)),
    )
    .aria_description(address(flow))
    .size(px(28.));
    row()
        .gap(px(13.))
        .border_b_1()
        .border_color(ui.colors.divider)
        .child(main)
        .child(volume)
        .child(close)
}

fn log_entry(model: &AppModel, position: usize) -> Option<&LogEntry> {
    let index = *model.desk.monitor.logs.get(position)?;
    model.metrics.logs.get(index).map(AsRef::as_ref)
}
fn log_row(ui: &Ui<'_, '_>, position: usize) -> Div {
    let Some(entry) = log_entry(ui.model, position) else {
        return div();
    };
    let (tag, color) = match entry.severity {
        LogSeverity::Debug => ("DBG", ui.colors.secondary),
        LogSeverity::Info => ("INFO", ui.colors.accent),
        LogSeverity::Warning => ("WARN", ui.colors.caution),
        LogSeverity::Error | LogSeverity::Fatal => ("ERR", ui.colors.critical),
    };
    row()
        .gap(px(if ui.wide { 17. } else { 10. }))
        .border_b_1()
        .border_color(ui.colors.divider)
        .child(
            number(timestamp(entry.received_at_unix_ms), 12.)
                .font(mono())
                .w(px(60.))
                .flex_none()
                .text_color(ui.colors.secondary),
        )
        .child(
            row()
                .gap(px(7.))
                .w(px(56.))
                .flex_none()
                .child(div().size(px(6.)).rounded_full().bg(color))
                .child(caption(tag).font(mono()).text_color(color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font(mono())
                .text_size(px(13.))
                .child(gpui::StyledText::new(entry.payload.clone()).with_runs(
                    crate::typography::code_runs(&entry.payload, ui.colors.primary.into()),
                )),
        )
}
fn summary(model: &AppModel) -> String {
    let monitor = &model.desk.monitor;
    let metrics = &model.metrics;
    if metrics.failed {
        "读取中断，请暂停后继续".into()
    } else if monitor.tab == Tab::Logs {
        let shown = monitor.logs.len();
        let total = metrics.logs.len();
        match log_entry(model, 0).and_then(|entry| timestamp_zone(entry.received_at_unix_ms)) {
            Some(zone) => format!("{shown} / {total}  ·  {zone}"),
            None => format!("{shown} / {total}"),
        }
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
    }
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
    let button =
        |style: ActionButton, title, control| style.render(ui, title, Action::Monitor(control));
    tools = tools.child(button(
        ActionButton::Secondary,
        if desk.monitor.paused() {
            "继续"
        } else {
            "暂停"
        },
        Control::Pause,
    ));
    let mut toolbar = column().flex_none().gap(px(12.));
    if logs {
        tools = tools.child(button(ActionButton::Ghost, "清空", Control::Clear).mr(px(-10.)));
    } else if desk.confirm == Confirm::CloseAll {
        let actions = row()
            .gap(px(4.))
            .child(button(
                ActionButton::Destructive,
                "确认断开",
                Control::CloseAll,
            ))
            .child(button(ActionButton::Secondary, "取消", Control::Cancel));
        toolbar = toolbar.child(InfoBar::Caution.with_actions(
            ui,
            "断开全部连接？正在传输的请求会中断。",
            actions,
        ));
    } else {
        tools = tools
            .child(button(ActionButton::Destructive, "全部断开", Control::AskClose).mr(px(-10.)));
    }
    toolbar.child(tools)
}
pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let monitor = &ui.model.desk.monitor;
    if ui.model.snapshot.state != State::Running {
        return column()
            .child(PageHeader::render(
                ui,
                Page::Activity,
                "查看实时网络请求与内核运行记录。",
            ))
            .child(super::stopped(ui));
    }
    let page = column().child(PageHeader::with_actions(
        ui,
        Page::Activity,
        number(summary(ui.model), 12.)
            .text_color(ui.colors.secondary)
            .truncate(),
        SegmentedControl::strip(ui, Strip::Activity),
    ));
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
    page.child(tools(ui).mb(ui.fit(16., 12.))).child(
        Card::panel(ui)
            .min_h_0()
            .flex_1()
            .px(px(if ui.wide { 20. } else { 12. }))
            .py(px(7.))
            .child(table),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Metrics, samples};

    #[test]
    fn matched_rule_and_chain_have_no_empty_delimiters() {
        let mut flow = samples::connections().connections.remove(0);
        for (rule, payload, expected) in [
            ("RuleSet", "google", "RuleSet(google)"),
            (
                "DomainSuffix",
                "googleapis.com",
                "DomainSuffix(googleapis.com)",
            ),
            ("GeoIP", "cn", "GeoIP(cn)"),
            ("Match", "", "Match"),
            ("Final", "  ", "Final"),
            ("", "google", "google"),
            (" ", "", ""),
            ("DomainRegex", r"^(a|b)\.cn$", r"DomainRegex(^(a|b)\.cn$)"),
            ("Rule\nSet", "中\r\n文\u{2028}组", "Rule Set(中 文 组)"),
        ] {
            flow.rule = rule.into();
            flow.rule_payload = payload.into();
            flow.chains.clear();
            assert_eq!(route(&flow), expected);
            let separator = if expected.is_empty() { "" } else { "   ·   " };
            flow.chains = vec!["DIRECT".into()];
            assert_eq!(route(&flow), format!("{expected}{separator}DIRECT"));
            flow.chains = vec![
                "香港\r一".into(),
                String::new(),
                "自动选择".into(),
                "  ".into(),
            ];
            assert_eq!(
                route(&flow),
                format!("{expected}{separator}自动选择  →  香港 一")
            );
        }
        flow.rule = "RuleSet".into();
        flow.rule_payload = "很长的名称".repeat(200);
        assert!(route(&flow).ends_with(")   ·   自动选择  →  香港 一"));
    }

    #[test]
    fn log_summary_uses_the_newest_matching_timestamp() -> Result<(), &'static str> {
        let mut model = AppModel::new(true, false);
        model.strip(Strip::Activity, 1);
        assert_eq!(summary(&model), "0 / 0");

        let mut data = Metrics::default();
        data.push_log(samples::log(1));
        data.push_log(samples::log(2));
        data.push_log(samples::log(6)); // Debug is filtered out at Info.
        model.samples(data);
        let newest = samples::log(2);
        assert_eq!(log_entry(&model, 0), Some(&newest));
        let zone = timestamp_zone(newest.received_at_unix_ms).ok_or("invalid fixture timestamp")?;
        assert_eq!(summary(&model), format!("2 / 3  ·  {zone}"));
        Ok(())
    }
}
