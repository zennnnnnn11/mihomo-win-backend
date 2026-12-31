use crate::{
    bridge::{ConfigSync, Metrics, State},
    components::{
        ActionButton, Card, InfoBar, SegmentedControl, SettingsCard, ToggleSwitch, Ui,
        caption_label, column, field, row,
    },
    format::bytes,
    model::{Action, Group, Key, Setting, index},
    typography::{body_strong, number, subtitle},
};
use gpui::{
    Div, PathBuilder, canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px,
};

fn hero_detail(s: &crate::bridge::Snapshot, state: State) -> String {
    let runtime = s.applied.map_or_else(
        || format!("{}模式", Group::Route.label(s)),
        |a| crate::model::runtime_label(a.runtime),
    );
    match state {
        State::Stopped if s.profiles == Some(0) => "导入配置后即可启动内核".into(),
        State::Offline | State::Connecting => super::core_hint(state).into(),
        State::Running
        | State::Stopped
        | State::Starting
        | State::Reloading
        | State::Stopping
        | State::Retrying
        | State::Failed(_) => format!(
            "{}  ·  {runtime}",
            s.profile.as_deref().unwrap_or("默认使用首个配置")
        ),
    }
}

fn hero(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let state = match ui.model.pending {
        Some(Action::Reload | Action::Restart) => State::Reloading,
        Some(Action::Start) => State::Starting,
        Some(Action::Stop) => State::Stopping,
        _ => s.state,
    };
    let (text, action) = super::core_action(s);
    let recovery = |kind: InfoBar| {
        kind.with_actions(
            ui,
            super::core_hint(state),
            ActionButton::Secondary.render(ui, text, action),
        )
    };
    let banner = match state {
        State::Running => super::sync_banner(ui),
        State::Retrying => Some(recovery(InfoBar::Caution)),
        State::Failed(_) => Some(recovery(InfoBar::Critical)),
        State::Offline
        | State::Connecting
        | State::Stopped
        | State::Starting
        | State::Reloading
        | State::Stopping => None,
    };
    let actions = match state {
        State::Failed(_) | State::Retrying => row()
            .when(action == Action::Start && s.library.len() > 1, |el| {
                el.child(ActionButton::Ghost.render(ui, "切换配置", Action::ChooseProfile))
            })
            .when_some(super::secondary_action(s), |el, (title, a)| {
                el.child(ActionButton::Ghost.render(ui, title, a))
            }),
        State::Running if s.sync != ConfigSync::Current => {
            row().child(ActionButton::Primary.render(ui, text, action))
        }
        State::Running
        | State::Offline
        | State::Connecting
        | State::Stopped
        | State::Starting
        | State::Reloading
        | State::Stopping => super::core_buttons(ui),
    };
    let hover = ui.model.value(Key::Hover("hero", usize::MAX));
    let emblem = ui
        .button("hero", "刷新运行状态", Action::Hero)
        .size(px(56.))
        .flex_none()
        .rounded(px(crate::surface::OVERLAY))
        .bg(ui.colors.accent.alpha(0.07 + 0.06 * ui.highlight("hero")))
        .child(ui.model.mark.hero(hover, 48.));
    let heading = row()
        .gap(px(10.))
        .child(subtitle(state.title()))
        .when(state == State::Running, |el| {
            el.child(div().size(px(7.)).rounded_full().bg(ui.colors.success))
        });
    column()
        .flex_none()
        .gap(px(8.))
        .child(
            Card::panel(ui).child(
                row()
                    .px(px(20.))
                    .py(ui.fit(20., 14.))
                    .gap(px(16.))
                    .child(emblem)
                    .child(
                        column()
                            .min_w_0()
                            .flex_1()
                            .gap(px(4.))
                            .child(heading)
                            .child(
                                div()
                                    .truncate()
                                    .text_color(ui.colors.secondary)
                                    .child(hero_detail(s, state)),
                            ),
                    )
                    .child(actions.flex_none()),
            ),
        )
        .children(banner)
}

fn spark(p: &'static crate::theme::Palette, data: &Metrics) -> impl IntoElement {
    let peak = data
        .rates
        .iter()
        .map(|r| r.down.max(r.up))
        .max()
        .unwrap_or(1)
        .max(1);
    let height = |v| {
        f32::from(u16::try_from(u128::from(v) * 1000 / u128::from(peak)).unwrap_or_default())
            / 1000.
    };
    let samples = data
        .rates
        .iter()
        .map(|r| (height(r.down), height(r.up)))
        .collect::<Vec<_>>();
    canvas(
        |_, _, _| (),
        move |bounds, (), w, _| {
            if samples.len() < 2 {
                return;
            }
            for upload in [false, true] {
                let mut stroke = PathBuilder::stroke(px(if upload { 1. } else { 1.45 }));
                let mut fill = (!upload).then(|| {
                    let mut path = PathBuilder::fill();
                    path.move_to(bounds.bottom_left());
                    path
                });
                for (i, &(down, up)) in samples.iter().enumerate() {
                    let p = point(
                        bounds.left() + bounds.size.width * (index(i) / index(samples.len() - 1)),
                        bounds.bottom() - bounds.size.height * if upload { up } else { down },
                    );
                    if i == 0 {
                        stroke.move_to(p);
                    } else {
                        stroke.line_to(p);
                    }
                    if let Some(path) = &mut fill {
                        path.line_to(p);
                    }
                }
                if let Some(mut path) = fill {
                    path.line_to(bounds.bottom_right());
                    path.close();
                    if let Ok(path) = path.build() {
                        w.paint_path(
                            path,
                            linear_gradient(
                                180.,
                                linear_color_stop(p.accent.alpha(0.14), 0.),
                                linear_color_stop(p.accent.alpha(0.01), 1.),
                            ),
                        );
                    }
                }
                if let Ok(path) = stroke.build() {
                    w.paint_path(path, if upload { p.secondary } else { p.accent });
                }
            }
        },
    )
    .w_full()
    .h(px(44.))
}
fn speeds(ui: &Ui<'_, '_>) -> Div {
    let data = &ui.model.metrics;
    let rate = data.rates.back();
    let value = |name, v: Option<u64>| {
        column()
            .gap(px(3.))
            .child(caption_label(ui, name))
            .child(number(
                v.map_or_else(|| "—".into(), |v| format!("{}/s", bytes(v))),
                18.,
            ))
    };
    Card::panel(ui)
        .px(px(20.))
        .py(ui.fit(14., 10.))
        .gap(px(10.))
        .child(body_strong("实时速率"))
        .child(
            row()
                .justify_between()
                .child(value("↓  下载", rate.map(|v| v.down)).text_color(ui.colors.accent))
                .child(value("↑  上传", rate.map(|v| v.up)).text_color(ui.colors.secondary)),
        )
        .child(spark(ui.colors, data))
}
fn status(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let metric = |name, value| {
        row()
            .justify_between()
            .child(div().text_color(ui.colors.secondary).child(name))
            .child(number(value, 13.))
    };
    let usage = s.usage.map_or_else(
        || "—".into(),
        |v| {
            let (used, total) = crate::format::quota(v.download.saturating_add(v.upload), v.total);
            format!("{used} / {total}")
        },
    );
    Card::panel(ui)
        .px(px(20.))
        .py(ui.fit(14., 10.))
        .gap(px(8.))
        .text_size(px(13.))
        .child(
            row()
                .justify_between()
                .child(body_strong("运行状态"))
                .child(crate::components::badge(
                    ui,
                    format!("代理 · {}", super::proxy_label(s)),
                )),
        )
        .child(
            row()
                .justify_between()
                .child(div().text_color(ui.colors.secondary).child("内存占用"))
                .child(
                    row()
                        .gap(px(8.))
                        .child(number(
                            ui.model.metrics.memory.map_or_else(|| "—".into(), bytes),
                            13.,
                        ))
                        .when(s.state == State::Running, |el| {
                            el.child(
                                ActionButton::Ghost
                                    .render(ui, "释放", Action::Collect)
                                    .h(px(24.))
                                    .px(px(6.)),
                            )
                        }),
                ),
        )
        .child(metric(
            "内核版本",
            s.version.clone().unwrap_or_else(|| "—".into()),
        ))
        .child(metric("订阅用量", usage))
}
pub(super) fn render(ui: &Ui<'_, '_>, small: bool) -> Div {
    let s = &ui.model.snapshot;
    let controls = SettingsCard::stack(
        ui,
        [
            field(
                ui,
                "路由模式",
                if s.mode() == s.settings.runtime.mode {
                    "选择流量的转发方式".to_owned()
                } else {
                    format!(
                        "当前为{}模式 · 选中项为已保存的设置",
                        crate::model::route_label(s.mode())
                    )
                },
                SegmentedControl::render(ui, Group::Route),
            ),
            super::proxy(ui),
            ToggleSwitch::render(
                ui,
                Setting::Tun,
                "TUN 虚拟网卡模式",
                s.tun_difference().map_or_else(
                    || format!("{}  ·  接管系统网络流量", Group::Stack.label(s)),
                    str::to_owned,
                ),
            ),
        ]
        .map(|row| row.min_h(ui.fit(68., 60.))),
    );
    let strip = if small {
        column().child(speeds(ui)).child(status(ui))
    } else {
        div()
            .flex()
            .child(column().min_w_0().flex_1().child(speeds(ui).h_full()))
            .child(column().min_w_0().flex_1().child(status(ui).h_full()))
    };
    column()
        .gap(ui.fit(16., 12.))
        .child(hero(ui))
        .child(strip.gap(px(16.)))
        .child(SettingsCard::section("快捷设置", controls))
}
