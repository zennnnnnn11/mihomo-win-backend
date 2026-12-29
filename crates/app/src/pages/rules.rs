use crate::{
    bridge::State,
    components::{
        ActionButton, GlassCard, PageHeader, SegmentedControl, ToggleSwitch, Ui, column, divider,
        row, section,
    },
    model::{Action, Key, Page},
    monitor::Control,
    theme::{GRAPHITE, INK, LINE, MUTED},
    typography::number,
    workspace::Strip,
};
use gpui::{Div, Role, div, prelude::*, px, rgb, rgba};

fn columns(ui: &Ui<'_, '_>, cells: [Div; 5]) -> Div {
    let widths = if ui.wide {
        [73., 154., 0., 128., 53.]
    } else {
        [52., 124., 0., 77., 49.]
    };
    row()
        .w_full()
        .gap(ui.fit(9., 6.))
        .children(cells.into_iter().zip(widths).map(|(cell, width)| {
            if width == 0. {
                cell.flex_1().min_w_0()
            } else {
                cell.w(px(width)).flex_none()
            }
        }))
}
fn header(ui: &Ui<'_, '_>) -> Div {
    columns(
        ui,
        [
            section("#"),
            section("类型"),
            section("匹配规则"),
            section("策略"),
            section("状态").text_center(),
        ],
    )
    .h(px(44.))
    .flex_none()
}
fn badge(text: &str, color: u32, tint: f32) -> Div {
    row().child(
        div()
            .min_w_0()
            .truncate()
            .rounded_full()
            .px(px(8.))
            .py(px(2.))
            .line_height(px(17.))
            .text_size(px(11.))
            .text_color(rgb(color))
            .bg(rgb(color).alpha(tint))
            .child(text.to_owned()),
    )
}
fn rule_row(ui: &Ui<'_, '_>, position: usize) -> Div {
    let model = ui.model;
    let monitor = &model.desk.monitor;
    let Some(rule) = monitor
        .rules
        .get(position)
        .and_then(|i| model.snapshot.rules.get(*i))
    else {
        return div();
    };
    let enabled = !rule.disabled;
    let value = if monitor.transition == Some(rule.index) {
        model.value(Key::Rule)
    } else {
        f32::from(enabled)
    };
    let scope = usize::try_from(rule.index).unwrap_or_default();
    let action = Action::Monitor(Control::Rule {
        index: rule.index,
        disabled: enabled,
    });
    let switch = ui
        .button_in("rule-switch", scope, "启用规则", action)
        .role(Role::Switch)
        .aria_toggled(enabled.into())
        .aria_description(format!("{} {}", rule.kind, rule.payload))
        .size_full()
        .child(ToggleSwitch::track(
            value,
            ui.highlight_in("rule-switch", scope),
        ));
    let payload = if rule.payload.is_empty() {
        "—".into()
    } else {
        rule.payload.clone()
    };
    columns(
        ui,
        [
            number(format!("#{:04}", rule.index), 12.)
                .text_color(rgb(MUTED))
                .truncate(),
            badge(&rule.kind.to_uppercase(), GRAPHITE, 0.06),
            div()
                .text_size(px(13.))
                .truncate()
                .text_color(rgb(if enabled { INK } else { MUTED }))
                .child(payload),
            badge(&rule.target, if enabled { GRAPHITE } else { MUTED }, 0.075),
            div().h(px(38.)).child(switch),
        ],
    )
    .border_b_1()
    .border_color(rgba(LINE))
}

pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let model = ui.model;
    let switch = SegmentedControl::strip(ui, Strip::RuleView);
    if model.desk.rule_view == 1 {
        return super::providers::rules(ui, switch);
    }
    let monitor = &model.desk.monitor;
    let mut actions = row().gap(px(4.));
    if model.snapshot.state == State::Running {
        for (title, disabled, count) in [
            ("全部启用", false, monitor.matched_disabled),
            (
                "全部禁用",
                true,
                monitor.rules.len() - monitor.matched_disabled,
            ),
        ] {
            let enabled = count > 0 && model.pending.is_none();
            let button = ActionButton::Ghost
                .render(
                    &Ui {
                        inert: ui.inert || !enabled,
                        ..*ui
                    },
                    title,
                    Action::Monitor(Control::Filtered { disabled }),
                )
                .min_w(px(76.))
                .px(px(10.))
                .when(!enabled, |el| el.opacity(0.35));
            actions = actions.child(button);
        }
    }
    let page = column().child(PageHeader::with_actions(
        ui,
        Page::Rules,
        "按顺序匹配流量，批量操作仅对当前筛选结果生效。",
        row().gap(px(10.)).child(actions).child(switch),
    ));
    if model.snapshot.state != State::Running {
        return page.child(super::stopped(ui));
    }
    let count = monitor.rules.len();
    let total = model.snapshot.rules.len();
    let id = format!("rules-{:?}-{}", monitor.status, monitor.query);
    let tools = row()
        .flex_none()
        .gap(px(12.))
        .mb(ui.fit(19., 12.))
        .child(super::search(ui, &ui.fields.rules))
        .child(SegmentedControl::strip(ui, Strip::Rules))
        .child(
            ActionButton::Ghost
                .render(ui, "刷新", Action::Monitor(Control::RefreshRules))
                .min_w(px(60.))
                .px(px(10.)),
        );
    let table = GlassCard::panel()
        .flex_1()
        .min_h_0()
        .px(px(if ui.wide { 21. } else { 14. }))
        .pb(px(6.))
        .child(header(ui))
        .child(divider())
        .child(super::table(
            ui,
            &ui.scroll.rules,
            id,
            count,
            48.,
            if total == 0 {
                "暂无规则，请刷新后重试"
            } else {
                "没有匹配的规则"
            },
            rule_row,
        ));
    page.child(tools).child(table).child(
        row()
            .justify_between()
            .flex_none()
            .mt(ui.fit(15., 10.))
            .text_color(rgb(MUTED))
            .child(number(format!("{count} / {total} 条规则"), 12.))
            .child(number(format!("已禁用  {}", monitor.disabled), 12.)),
    )
}
