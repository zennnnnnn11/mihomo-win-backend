use crate::{
    bridge::{ConfigSync, Metrics, State},
    components::{
        ActionButton, GlassCard, SegmentedControl, ToggleSwitch, Ui, column, field, row, section,
    },
    format::bytes,
    model::{Action, Group, Key, Setting, index},
    theme::{GRAPHITE, INK, MUTED},
    typography::{display, label, number},
};
use gpui::{
    Div, PathBuilder, canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, rgb,
};

fn hero(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let state = match ui.model.pending {
        Some(Action::Reload | Action::Restart) => State::Reloading,
        Some(Action::Start) => State::Starting,
        Some(Action::Stop) => State::Stopping,
        _ => s.state,
    };
    let mode = Group::Route.label(s);
    let detail = match state {
        State::Offline => "请检查 Windows 服务，再尝试连接".to_owned(),
        State::Connecting => "正在检查本机服务".into(),
        State::Failed => "请检查配置，或先停止内核再切换配置".into(),
        State::Retrying => "服务将使用上次生效的配置重新启动内核".into(),
        State::Running if s.sync == ConfigSync::Pending => {
            format!("当前为{mode}模式 · 已保存的更改待重载")
        }
        State::Running if s.sync == ConfigSync::Unknown => {
            "内核运行中 · 请检查本地配置与服务状态".into()
        }
        _ if s.profiles == Some(0) => "请前往「配置订阅」导入配置".into(),
        _ => format!(
            "{}  ·  {mode}模式",
            s.profile.as_deref().unwrap_or("默认使用首个配置")
        ),
    };
    let (action, title) = match s.state {
        State::Running => (Action::Stop, "停止内核"),
        State::Retrying => (Action::Stop, "取消重试"),
        State::Starting | State::Reloading | State::Stopping => (Action::Refresh, "刷新状态"),
        State::Offline | State::Connecting => (Action::Refresh, "重新连接"),
        _ if s.profiles == Some(0) => (Action::Navigate(crate::model::Page::Profiles), "导入配置"),
        _ => (Action::Start, "启动内核"),
    };
    GlassCard::panel().child(
        row()
            .px(px(25.))
            .py(ui.fit(14., 10.))
            .justify_between()
            .child(
                column()
                    .min_w_0()
                    .flex_1()
                    .gap(px(4.))
                    .child(
                        row()
                            .gap(px(10.))
                            .child(display(state.title(), if ui.short { 26. } else { 28. }))
                            .when(state == State::Running, |el| {
                                el.child(
                                    div()
                                        .size(px(7.))
                                        .rounded_full()
                                        .bg(rgb(crate::theme::GREEN)),
                                )
                            }),
                    )
                    .child(div().text_color(rgb(GRAPHITE)).truncate().child(detail))
                    .child(
                        row()
                            .mt(px(9.))
                            .gap(px(8.))
                            .child(ActionButton::Primary.render(ui, title, action))
                            .when(s.state == State::Failed, |el| {
                                el.child(ActionButton::Ghost.render(ui, "停止内核", Action::Stop))
                            })
                            .when(s.state == State::Running, |el| {
                                let label = if s.sync == ConfigSync::Pending {
                                    "应用更改"
                                } else {
                                    "重载"
                                };
                                el.child(ActionButton::Ghost.render(ui, label, Action::Reload))
                            }),
                    ),
            )
            .child(
                ui.button("hero", "刷新运行状态", Action::Hero)
                    .size(ui.fit(142., 114.))
                    .flex_none()
                    .child(ui.model.mark.hero(
                        ui.model.value(Key::Hover("hero", usize::MAX)),
                        if ui.short { 108. } else { 122. },
                    )),
            ),
    )
}
fn spark(data: &Metrics) -> impl IntoElement {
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
                                linear_color_stop(rgb(INK).alpha(0.14), 0.),
                                linear_color_stop(rgb(INK).alpha(0.01), 1.),
                            ),
                        );
                    }
                }
                if let Ok(path) = stroke.build() {
                    w.paint_path(path, rgb(INK).alpha(if upload { 0.37 } else { 0.96 }));
                }
            }
        },
    )
    .w_full()
    .h(px(41.))
}
fn speeds(ui: &Ui<'_, '_>) -> Div {
    let data = &ui.model.metrics;
    let rate = data.rates.back();
    let value = |name, v: Option<u64>| {
        column().gap(px(3.)).child(section(name)).child(number(
            v.map_or_else(|| "—".into(), |v| format!("{}/s", bytes(v))),
            17.,
        ))
    };
    GlassCard::panel()
        .px(px(22.))
        .py(ui.fit(14., 10.))
        .gap(px(11.))
        .child(label("实时速率"))
        .child(
            row()
                .justify_between()
                .child(value("↓  下载", rate.map(|v| v.down)).text_color(rgb(INK)))
                .child(value("↑  上传", rate.map(|v| v.up)).text_color(rgb(GRAPHITE))),
        )
        .child(spark(data))
}
fn status(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let metric = |name, value| {
        row()
            .justify_between()
            .child(div().text_color(rgb(MUTED)).child(name))
            .child(number(value, 13.))
    };
    let usage = s.usage.map_or_else(
        || "—".into(),
        |v| {
            let (used, total) = crate::format::quota(v.download.saturating_add(v.upload), v.total);
            format!("{used} / {total}")
        },
    );
    GlassCard::panel()
        .px(px(22.))
        .py(ui.fit(14., 10.))
        .gap(px(8.))
        .text_size(px(13.))
        .child(
            row()
                .justify_between()
                .child(label("运行状态"))
                .child(crate::components::badge(format!(
                    "代理 · {}",
                    super::proxy_label(s)
                ))),
        )
        .child(
            row()
                .justify_between()
                .child(div().text_color(rgb(MUTED)).child("内存占用"))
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
                                    .h(px(22.))
                                    .min_w(px(38.))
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
        .when_some(super::recovery(s), |el, (title, a)| {
            el.child(
                row()
                    .justify_end()
                    .child(ActionButton::Ghost.render(ui, title, a)),
            )
        })
}
pub(super) fn render(ui: &Ui<'_, '_>, small: bool) -> Div {
    let s = &ui.model.snapshot;
    let controls = GlassCard::group(
        [
            field(
                ui,
                "路由模式",
                "选择流量的转发方式",
                SegmentedControl::render(ui, Group::Route),
            ),
            super::proxy(ui),
            ToggleSwitch::render(
                ui,
                Setting::Tun,
                "TUN 虚拟网卡模式",
                format!("{}  ·  接管系统网络流量", Group::Stack.label(s)),
            ),
        ]
        .map(|row| row.min_h(ui.fit(72., 60.))),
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
        .gap(ui.fit(14., 11.))
        .child(hero(ui))
        .child(strip.gap(px(16.)))
        .child(controls)
}
