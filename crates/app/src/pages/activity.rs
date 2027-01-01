use super::connection::{chain, destination, protocol, rule};
use crate::{
    bridge::{FlowRate, State},
    components::{ActionButton, Card, InfoBar, PageHeader, SegmentedControl, Ui, column, row},
    format::{bytes, duration, rate, timestamp, timestamp_zone},
    model::{Action, AppModel, Page, RowTarget},
    monitor::{ConnectionSort, ConnectionView, Control, Tab},
    typography::{body_strong, caption, mono, number},
    workspace::{Confirm, Strip},
};
use gpui::{Div, div, prelude::*, px};
use mihomo_backend::controller::{Connection, LogEntry, LogSeverity};

fn address(flow: &Connection) -> String {
    flow.host
        .as_ref()
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| destination(flow))
}

fn route(flow: &Connection) -> String {
    const BREAKS: [char; 5] = ['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'];
    let text = [rule(flow), chain(flow)]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("   ·   ");
    text.replace("\r\n", " ").replace(BREAKS, " ")
}

fn row_divider(ui: &Ui<'_, '_>) -> Div {
    div()
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .mx(px(8.))
        .h(px(1.))
        .bg(ui.colors.divider)
}

fn main_column(ui: &Ui<'_, '_>, flow: &Connection) -> Div {
    let process = flow
        .process
        .as_deref()
        .and_then(|name| name.rsplit(['\\', '/']).next())
        .unwrap_or("—");
    column()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(
            row()
                .gap(px(8.))
                .child(body_strong(address(flow)).min_w_0().truncate())
                .child(crate::components::badge(ui, protocol(flow.network)))
                .when(ui.wide, |el| {
                    el.child(
                        div()
                            .truncate()
                            .max_w(px(120.))
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(ui.colors.secondary)
                            .child(process.to_owned()),
                    )
                }),
        )
        .child(
            div()
                .truncate()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(ui.colors.secondary)
                .child(route(flow)),
        )
}

fn amounts(ui: &Ui<'_, '_>, flow: &Connection, speed: Option<FlowRate>, end: Option<u64>) -> Div {
    let mut stats = row().flex_none().gap(px(8.));
    let pair = |first: String, second: String, width: f32| {
        column()
            .items_end()
            .w(px(width))
            .flex_none()
            .gap(px(4.))
            .child(number(first, 12.).text_color(ui.colors.secondary))
            .child(number(second, 12.))
    };
    let total = bytes(flow.upload_bytes.saturating_add(flow.download_bytes));
    if let Some(at) = end {
        stats = stats.child(pair(
            timestamp(at),
            duration(flow.started_at_unix_ms, at),
            100.,
        ));
        if ui.model.desk.monitor.sort == ConnectionSort::Speed {
            let last = speed.map_or_else(|| "—".into(), |v| rate(v.total()));
            return stats.child(pair(last, total, 96.));
        }
    } else if ui.wide {
        let live = |v: u64, arrow: &str| {
            if v == 0 {
                String::new()
            } else {
                format!("{arrow} {}", rate(v))
            }
        };
        stats = stats.child(pair(
            speed.map_or_else(String::new, |v| live(v.upload_rate, "↑")),
            speed.map_or_else(String::new, |v| live(v.download_rate, "↓")),
            104.,
        ));
    } else {
        let current = speed
            .filter(|v| v.total() > 0)
            .map_or_else(String::new, |v| rate(v.total()));
        return stats.child(pair(current, total, 100.));
    }
    stats.child(pair(
        format!("↑ {}", bytes(flow.upload_bytes)),
        format!("↓ {}", bytes(flow.download_bytes)),
        92.,
    ))
}

fn connection_row(ui: &Ui<'_, '_>, position: usize) -> Div {
    let monitor = &ui.model.desk.monitor;
    let data = &ui.model.metrics;
    let Some(&index) = monitor.connections.get(position) else {
        return div();
    };
    let (flow, speed, end) = match monitor.view {
        ConnectionView::Active => {
            let Some(flow) = data.active().get(index) else {
                return div();
            };
            (flow, data.flow_rates.get(&flow.id).copied(), None)
        }
        ConnectionView::Closed => {
            let Some(item) = data.closed.get(index) else {
                return div();
            };
            (&item.flow, item.last_rate, Some(item.closed_at_unix_ms))
        }
    };
    let id = flow.id;
    let details = RowTarget::Details(id);
    let body = ui
        .row_button(
            row().id((gpui::ElementId::from(id), "details")),
            details,
            format!("查看连接详情 {}", address(flow)),
            move |this, w, cx| this.activate(Action::Monitor(Control::OpenConnection(id)), w, cx),
        )
        .debug_selector(|| format!("connection-row-{position}"))
        .flex_1()
        .min_w_0()
        .h_full()
        .gap(px(8.))
        .child(main_column(ui, flow))
        .child(amounts(ui, flow, speed, end));
    // The fill spans the whole row, but details and disconnect are sibling hit targets.
    row()
        .debug_selector(|| format!("flow-plate-{position}"))
        .relative()
        .rounded(px(crate::surface::CONTROL))
        .bg(ui.row_fill(details))
        .px(px(8.))
        .gap(px(8.))
        .child(row_divider(ui).debug_selector(|| format!("flow-divider-{position}")))
        .child(body)
        .when(end.is_none(), |el| {
            let disconnect = RowTarget::Disconnect(id);
            el.child(
                ui.row_button(
                    row().id((gpui::ElementId::from(id), "disconnect")),
                    disconnect,
                    "断开此连接",
                    move |this, w, cx| {
                        cx.stop_propagation();
                        this.activate(Action::Monitor(Control::Close(id)), w, cx);
                    },
                )
                .debug_selector(|| format!("disconnect-{position}"))
                .aria_description(address(flow))
                .size(px(28.))
                .flex_none()
                .bg(ui.row_fill(disconnect))
                .justify_center()
                .text_color(ui.colors.secondary)
                .child(crate::icons::close()),
            )
        })
}

fn log_entry(model: &AppModel, position: usize) -> Option<&LogEntry> {
    let index = *model.desk.monitor.logs.get(position)?;
    model.metrics.logs.get(index).map(AsRef::as_ref)
}
fn log_row(ui: &Ui<'_, '_>, position: usize) -> Div {
    let Some(&index) = ui.model.desk.monitor.logs.get(position) else {
        return div();
    };
    let data = &ui.model.metrics;
    let Some(entry) = data.logs.get(index) else {
        return div();
    };
    let sequence = data
        .log_sequence
        .wrapping_sub((data.logs.len() - index) as u64);
    let (tag, color) = match entry.severity {
        LogSeverity::Debug => ("DBG", ui.colors.secondary),
        LogSeverity::Info => ("INFO", ui.colors.accent),
        LogSeverity::Warning => ("WARN", ui.colors.caution),
        LogSeverity::Error | LogSeverity::Fatal => ("ERR", ui.colors.critical),
    };
    let target = RowTarget::Log(sequence);
    let bound = entry.clone();
    let content = ui
        .row_button(
            row().id(("copy-log", sequence)),
            target,
            "复制日志",
            move |this, _, cx| this.copy_log(&bound, cx),
        )
        .debug_selector(|| format!("log-row-{position}"))
        .relative()
        .size_full()
        .px(px(8.))
        .bg(ui.row_fill(target))
        .gap(px(if ui.wide { 16. } else { 8. }))
        .child(row_divider(ui).debug_selector(|| format!("log-divider-{position}")))
        .child(
            number(timestamp(entry.received_at_unix_ms), 12.)
                .debug_selector(|| format!("log-time-{position}"))
                .font(mono())
                .w(px(60.))
                .flex_none()
                .text_color(ui.colors.secondary),
        )
        .child(
            row()
                .gap(px(8.))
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
        );
    div().child(content)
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
        if metrics.flows.is_none() {
            return "等待连接数据".into();
        }
        let count = |view, total: usize| {
            if monitor.view == view && !monitor.connection_query.trim().is_empty() {
                format!("{}/{total}", monitor.connections.len())
            } else {
                total.to_string()
            }
        };
        let active = count(ConnectionView::Active, metrics.active().len());
        let closed = count(ConnectionView::Closed, metrics.closed.len());
        let mut text = format!("活跃 {active}  ·  已关闭 {closed}");
        if monitor.view == ConnectionView::Closed && monitor.sort == ConnectionSort::Speed {
            text.push_str("  ·  末次速率");
        } else if monitor.view == ConnectionView::Active
            && let Some(data) = &metrics.flows
        {
            return format!(
                "{text}  ·  ↑ {}  ↓ {}",
                bytes(data.upload_total_bytes),
                bytes(data.download_total_bytes)
            );
        }
        text
    }
}

fn confirmation(ui: &Ui<'_, '_>) -> Option<Div> {
    let (message, control) = match &ui.model.desk.confirm {
        Confirm::CloseAll => (
            "断开全部连接？正在传输的请求会中断。".to_owned(),
            Control::CloseAll,
        ),
        Confirm::CloseFiltered(ids) => (
            format!("断开匹配的 {} 个连接？其他连接不受影响。", ids.len()),
            Control::CloseFiltered,
        ),
        Confirm::None | Confirm::Delete(_) | Confirm::ClearYaml => return None,
    };
    let actions = row()
        .flex_none()
        .gap(px(4.))
        .child(ActionButton::Destructive.render(ui, "确认断开", Action::Monitor(control)))
        .child(ActionButton::Secondary.render(ui, "取消", Action::Monitor(Control::Cancel)));
    Some(InfoBar::Caution.with_actions(ui, message, actions))
}

fn tools(ui: &Ui<'_, '_>) -> Div {
    let monitor = &ui.model.desk.monitor;
    let pause = ActionButton::Secondary
        .render(
            ui,
            if monitor.paused() { "继续" } else { "暂停" },
            Action::Monitor(Control::Pause),
        )
        .w(px(80.));
    let line = || row().flex_none().gap(px(8.));
    let mut toolbar = column().flex_none().gap(px(8.));
    if monitor.tab == Tab::Logs {
        return toolbar.child(
            line()
                .child(super::search(ui, &ui.fields.logs).debug_selector(|| "log-search".into()))
                .child(SegmentedControl::strip(ui, Strip::Level))
                .child(pause)
                .child(
                    ActionButton::Ghost
                        .enabled(
                            ui,
                            "清空",
                            Action::Monitor(Control::Clear),
                            !ui.model.metrics.logs.is_empty(),
                        )
                        .w(px(52.))
                        .map(ActionButton::trailing),
                ),
        );
    }
    let first = line()
        .child(SegmentedControl::strip(ui, Strip::ConnectionView))
        .child(super::search(ui, &ui.fields.connections).debug_selector(|| "flow-search".into()));
    let last = if ui.wide {
        first.child(SegmentedControl::strip(ui, Strip::ConnectionSort))
    } else {
        toolbar = toolbar.child(first);
        line()
            .child(SegmentedControl::strip(ui, Strip::ConnectionSort))
            .child(div().flex_1())
    };
    let (title, control, enabled) = monitor.connection_action(
        &ui.model.metrics,
        ui.model.pending.is_some(),
        ui.model.snapshot.state == State::Running,
    );
    let action = match monitor.view {
        ConnectionView::Closed => ActionButton::Ghost,
        ConnectionView::Active => ActionButton::Destructive,
    };
    let confirm = confirmation(ui);
    toolbar
        .child(
            last.child(pause).child(
                action
                    .enabled(
                        ui,
                        title,
                        Action::Monitor(control),
                        enabled && confirm.is_none(),
                    )
                    .w(px(84.))
                    .map(ActionButton::trailing)
                    .debug_selector(|| "flow-action".into()),
            ),
        )
        .when_some(confirm, gpui::ParentElement::child)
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
        row()
            .justify_between()
            .child(
                number(summary(ui.model), 12.)
                    .text_color(ui.colors.secondary)
                    .min_w_0()
                    .truncate(),
            )
            .when(monitor.tab == Tab::Logs, |el| {
                el.child(
                    ActionButton::Ghost
                        .enabled(
                            ui,
                            "复制全部",
                            Action::Monitor(Control::CopyLogs),
                            !monitor.logs.is_empty(),
                        )
                        .map(ActionButton::trailing)
                        .debug_selector(|| "copy-logs".into()),
                )
            }),
        SegmentedControl::strip(ui, Strip::Activity),
    ));
    let table = match monitor.tab {
        Tab::Connections => super::table(
            ui,
            &ui.scroll.connections,
            format!(
                "flows-{:?}-{:?}-{}",
                monitor.view, monitor.sort, monitor.connection_query
            ),
            monitor.connections.len(),
            64.,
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
            .debug_selector(|| "activity-card".into())
            .min_h_0()
            .flex_1()
            .px(px(if ui.wide { 12. } else { 4. }))
            .py(px(8.))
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
