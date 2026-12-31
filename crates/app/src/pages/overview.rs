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
    let runtime = s.applied.map_or_else(
        || format!("{}模式", Group::Route.label(s)),
        |a| crate::model::runtime_label(a.runtime),
    );
    let profile = || {
        format!(
            "{}  ·  {runtime}",
            s.profile.as_deref().unwrap_or("默认使用首个配置")
        )
    };
    let detail = match state {
        State::Running => match s.sync {
            ConfigSync::Current => profile(),
            ConfigSync::Pending => format!("{runtime} · 有更改待应用"),
            ConfigSync::Unknown => format!("{runtime} · 无法核对配置，请刷新"),
        },
        State::Stopped if s.profiles == Some(0) => "请前往「配置订阅」导入配置".into(),
        State::Stopped | State::Starting | State::Reloading | State::Stopping => profile(),
        State::Retrying | State::Offline | State::Connecting | State::Failed(_) => {
            super::core_hint(state).into()
        }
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
                    .child(super::core_buttons(ui).mt(px(9.))),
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
