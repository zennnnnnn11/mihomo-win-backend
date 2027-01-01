use crate::{
    bridge::State,
    components::{
        ActionButton, Card, PageHeader, SegmentedControl, ToggleSwitch, Ui, column, divider, row,
    },
    model::{Action, Key, Page},
    monitor::Control,
    typography::{body_strong, number},
    workspace::Strip,
};
use gpui::{Div, Role, div, prelude::*, px};

fn columns(ui: &Ui<'_, '_>, cells: [Div; 5]) -> Div {
    let widths = if ui.wide {
        [72., 156., 0., 128., 52.]
    } else {
        [52., 140., 0., 76., 48.]
    };
    row()
        .w_full()
        .px(px(if ui.wide { 20. } else { 12. }))
        .gap(ui.fit(8., 4.))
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
            body_strong("#"),
            body_strong("类型"),
            body_strong("匹配规则"),
            body_strong("策略"),
            body_strong("状态").text_center(),
        ],
    )
    .h(px(40.))
    .rounded_t(px(crate::surface::OVERLAY))
    .bg(ui.colors.subtle_hover)
    .flex_none()
}
fn badge(ui: &Ui<'_, '_>, text: &str, enabled: bool, policy: bool) -> Div {
    let p = ui.colors;
    let tag = crate::components::badge(ui, text.to_owned())
        .px(px(8.))
        .flex_initial()
        .min_w_0()
        .truncate();
    row().child(match (enabled, policy, text) {
        (false, _, _) => tag.text_color(p.disabled),
        (true, true, "DIRECT") => tag.bg(p.success_bg).text_color(p.success),
        (true, true, "REJECT" | "REJECT-DROP") => tag.bg(p.critical_bg).text_color(p.critical),
        _ => tag,
    })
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
        .child(ToggleSwitch::track(ui, value, "rule-switch", scope));
    let payload = if rule.payload.is_empty() {
        "—".into()
    } else {
        rule.payload.clone()
    };
    columns(
        ui,
        [
            number(format!("#{:04}", rule.index), 12.)
                .text_color(ui.colors.secondary)
                .truncate(),
            badge(ui, &rule.kind.to_uppercase(), enabled, false),
            div()
                .text_size(px(13.))
                .truncate()
                .text_color(if enabled {
                    ui.colors.primary
                } else {
                    ui.colors.disabled
                })
                .child(payload),
            badge(ui, &rule.target, enabled, true),
            div().h(px(36.)).child(switch),
        ],
    )
    .border_b_1()
    .border_color(ui.colors.divider)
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
            let button = ActionButton::Ghost.enabled(
                ui,
                title,
                Action::Monitor(Control::Filtered { disabled }),
                enabled,
            );
            actions = actions.child(button);
        }
    }
    let page = column().child(PageHeader::with_actions(
        ui,
        Page::Rules,
        "按顺序匹配流量，批量操作仅对当前筛选结果生效。",
        row().gap(px(8.)).child(actions).child(switch),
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
        .mb(ui.fit(20., 12.))
        .child(super::search(ui, &ui.fields.rules))
        .child(SegmentedControl::strip(ui, Strip::Rules))
        .child(
            ActionButton::Ghost
                .render(ui, "刷新", Action::Monitor(Control::RefreshRules))
                .map(ActionButton::trailing),
        );
    let table = Card::panel(ui)
        .flex_1()
        .min_h_0()
        .pb(px(8.))
        .child(header(ui))
        .child(divider(ui))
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
            .mt(ui.fit(16., 8.))
            .text_color(ui.colors.secondary)
            .child(number(format!("{count} / {total} 条规则"), 12.))
            .child(number(format!("已禁用  {}", monitor.disabled), 12.)),
    )
}
