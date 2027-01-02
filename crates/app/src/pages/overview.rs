mod exit;
mod shapes;
mod spark;
mod tiles;

use super::CoreButtons;
use crate::{
    bridge::{ConfigSync, Metrics, State},
    components::{ActionButton, Card, InfoBar, Ui, column, row},
    format::bytes,
    model::{Action, Group, Key, route_label},
    surface::CONTROL,
    theme::{EffectiveMaterial, Palette, mix},
    typography::{body_strong, caption, label, number, semibold, subtitle},
};
use gpui::{Div, Rgba, Role, div, linear_color_stop, linear_gradient, prelude::*, px, rgb};
use shapes::{Anchor, Shape, Stamp, Tint, unit};

const GAP: f32 = 16.;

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
            s.profile.as_deref().map_or("默认使用首个配置", |name| name)
        ),
    }
}

fn hero_heading(ui: &Ui<'_, '_>, state: State) -> Div {
    row()
        .gap(px(8.))
        .child(subtitle(state.title()).debug_selector(|| "hero-title".into()))
        .when(state == State::Running, |el| {
            let success = ui.colors.success;
            el.child(
                row()
                    .debug_selector(|| "running-halo".into())
                    .flex_none()
                    .size(px(16.))
                    .justify_center()
                    .rounded_full()
                    .bg(success.alpha(if ui.colors.dark { 0.16 } else { 0.12 }))
                    .child(
                        div()
                            .debug_selector(|| "running-dot".into())
                            .size(px(8.))
                            .rounded_full()
                            .bg(success),
                    ),
            )
        })
}

fn hero_stamps(p: &Palette, t: f32, small: bool) -> [Stamp; 2] {
    let cookie = mix(Tint::Slate.wash(p), Tint::Blue.wash(p), t);
    let star = if p.dark {
        rgb(0x7d_bbff).alpha(0.14)
    } else {
        rgb(0x5c_a2ef).alpha(0.42)
    };
    // Set the sparkle in a valley between lobes. The compact action row starts at y=96.
    let sparkle = if small { (-107., 16.) } else { (-143., 22.) };
    [
        Shape::Cookie9
            .stamp(cookie, 212., 16., (-54., 32.))
            .scaled(if small { 0.72 } else { 1. }),
        Shape::Sparkle.stamp(star.opacity(t), 22., 0., sparkle),
    ]
}

fn hero(ui: &Ui<'_, '_>, small: bool) -> (Div, Option<Div>) {
    let s = &ui.model.snapshot;
    let state = ui.model.hero_state();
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
        State::Failed(_) | State::Retrying => super::core_buttons(ui, CoreButtons::HeroRecovery),
        State::Running if s.sync != ConfigSync::Current => row().child(
            ActionButton::Primary
                .render(ui, text, action)
                .debug_selector(|| format!("core-{text}")),
        ),
        State::Running
        | State::Offline
        | State::Connecting
        | State::Stopped
        | State::Starting
        | State::Reloading
        | State::Stopping => super::core_buttons(ui, CoreButtons::Hero),
    };
    let hover = ui.model.value(Key::Hover("hero", usize::MAX));
    let p = ui.colors;
    let emblem = ui
        .button("hero", "刷新运行状态", Action::Hero)
        .debug_selector(|| "overview-emblem".into())
        .size(px(56.))
        .flex_none()
        .rounded(px(crate::surface::OVERLAY))
        .when(p.material != EffectiveMaterial::Contrast, |el| {
            let lift = 0.08 * ui.highlight("hero");
            let tile = ui.model.mark.tile(p);
            el.bg(linear_gradient(
                135.,
                linear_color_stop(tile.alpha(0.13 + lift), 0.),
                linear_color_stop(Tint::Lavender.wash(p).opacity(0.64 + lift), 1.),
            ))
        })
        .child(ui.model.mark.hero(hover, 48.));
    let card = Card::panel(ui)
        .debug_selector(|| "overview-hero".into())
        .children(Anchor::TopRight.layer(p, hero_stamps(p, unit(ui.model.hero_running), small)))
        .h_full()
        .child(
            column()
                .size_full()
                .px(px(Card::ROW_INSET))
                .py(px(if small { 16. } else { 20. }))
                .justify_between()
                .child(
                    row().flex_1().min_h_0().gap(px(16.)).child(emblem).child(
                        column()
                            .min_w_0()
                            .flex_1()
                            .gap(px(4.))
                            .child(hero_heading(ui, state))
                            .child(
                                div()
                                    .truncate()
                                    .text_color(ui.colors.secondary)
                                    .child(hero_detail(s, state)),
                            ),
                    ),
                )
                .child(
                    row()
                        .flex_none()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(if state == State::Running {
                            exit::controls(ui)
                        } else {
                            div()
                        })
                        .child(actions.flex_none()),
                ),
        );
    (card, banner)
}

fn version_label(value: Option<&str>) -> String {
    match value.map(str::trim) {
        None | Some("" | "—") => "—".into(),
        Some(v) if v.starts_with(['v', 'V']) => v.to_owned(),
        Some(v) => format!("v{v}"),
    }
}

fn memory_stamp(p: &Palette) -> Stamp {
    // Keep the top lobes below the collection action and the bottom above the divider.
    Shape::Clover4.stamp(Tint::Lavender.wash(p), 96., 10., (-31., -5.))
}

fn memory(ui: &Ui<'_, '_>, small: bool) -> Div {
    let s = &ui.model.snapshot;
    let value = ui.model.metrics.memory.map_or_else(|| "—".into(), bytes);
    Card::panel(ui)
        .debug_selector(|| "overview-status".into())
        .children(Anchor::RightCenter.layer(ui.colors, [memory_stamp(ui.colors)]))
        .h_full()
        .p(px(Card::ROW_INSET))
        .justify_between()
        .child(
            row()
                .h(px(24.))
                .justify_between()
                .child(
                    div()
                        .font(semibold())
                        .child(gpui::text!(id = "内存占用", "内存占用")),
                )
                .when(s.state == State::Running, |el| {
                    el.child(
                        ActionButton::Ghost
                            .render(ui, "释放", Action::Collect)
                            .h(px(24.))
                            .map(ActionButton::trailing)
                            .debug_selector(|| "overview-collect".into()),
                    )
                }),
        )
        .child(
            number(value, if small || ui.wide { 28. } else { 24. })
                .debug_selector(|| "overview-memory".into())
                .font(semibold())
                .line_height(px(36.))
                .truncate(),
        )
        .child(
            column()
                .gap(px(12.))
                .child(div().h(px(1.)).bg(ui.colors.divider))
                .child(
                    row()
                        .justify_between()
                        .gap(px(4.))
                        .child(
                            div()
                                .child(gpui::text!(id = "内核版本", "内核版本"))
                                .flex_none()
                                .text_color(ui.colors.secondary),
                        )
                        .child(
                            number(version_label(s.version.as_deref()), 13.)
                                .min_w_0()
                                .truncate()
                                .debug_selector(|| "overview-version".into()),
                        ),
                ),
        )
}

fn speeds(ui: &Ui<'_, '_>, small: bool) -> Div {
    let metrics = &ui.model.metrics;
    let period = if metrics.failed {
        "数据已中断".to_owned()
    } else if metrics.rates.is_empty() {
        "暂无数据".to_owned()
    } else {
        format!("过去 {} 秒", Metrics::RATE_SECONDS)
    };
    Card::panel(ui)
        .debug_selector(|| "overview-speeds".into())
        .h_full()
        .px(px(Card::ROW_INSET))
        .pt(px(if small { 12. } else { 16. }))
        .pb(px(8.))
        .child(
            row()
                .justify_between()
                .mb(px(4.))
                .child(body_strong("实时速率"))
                .child(caption(&period).text_color(ui.colors.secondary)),
        )
        .child(spark::lane(ui, spark::Direction::Download, small))
        .child(div().h(px(1.)).flex_none().bg(ui.colors.divider))
        .child(spark::lane(ui, spark::Direction::Upload, small))
}

#[derive(Clone, Copy)]
struct RouteStyle {
    shape: Shape,
    wash: Rgba,
    bg: Rgba,
    dot: Rgba,
    turn: f32,
    weight: f32,
}

fn route_styles(p: &Palette, position: f32) -> [RouteStyle; 3] {
    let [rule, global, direct] = shapes::mode_weights(position);
    let style = |shape, tint: Tint, turn, weight, light: (u32, u32), dark: (u32, u32)| {
        let (bg, dot) = if p.dark {
            (rgb(dark.0).alpha(0.18), rgb(dark.1))
        } else {
            (rgb(light.0), rgb(light.1))
        };
        RouteStyle {
            shape,
            wash: tint.wash(p),
            bg,
            dot,
            turn,
            weight,
        }
    };
    [
        style(
            Shape::Cookie4,
            Tint::Blue,
            12.,
            rule,
            (0xdb_eafe, 0x1d_74d8),
            (0x4c_a2ff, 0x69_b1ff),
        ),
        style(
            Shape::SoftBurst,
            Tint::Purple,
            6.,
            global,
            (0xed_e9fe, 0x7c_3aed),
            (0xb0_92f8, 0xc4_b0ff),
        ),
        style(
            Shape::Circle,
            Tint::Mint,
            0.,
            direct,
            (0xdc_fce7, 0x16_a34a),
            (0x42_c96d, 0x64_dc8a),
        ),
    ]
}

fn routing_stamps(styles: [RouteStyle; 3], show_live: bool, small: bool) -> [Stamp; 3] {
    // Keep the top-right motif cleanly in the header band above the first radio row.
    let (side, center) = if show_live {
        (86., (-19., 6.))
    } else {
        (94., (-22., 9.))
    };
    let layout_scale = if small && !show_live { 0.90 } else { 1. };
    styles.map(|style| {
        let t = style.weight;
        let turn = -24. + (style.turn + 24.) * t;
        style
            .shape
            .stamp(style.wash.opacity(t), side, turn, center)
            .scaled(layout_scale * (0.55 + 0.45 * t))
    })
}

fn routing_list(ui: &Ui<'_, '_>, height: f32, position: f32, styles: [RouteStyle; 3]) -> Div {
    let selected = Group::Route.index(&ui.model.snapshot);
    let p = ui.colors;
    let pastel = p.material != EffectiveMaterial::Contrast;
    let indicator = if pastel {
        let [rule, global, direct] = styles;
        mix(
            mix(rule.dot, global.dot, 1. - rule.weight),
            direct.dot,
            direct.weight,
        )
    } else {
        p.accent
    };
    let options = Group::Route
        .labels()
        .iter()
        .zip(["按规则分流", "全部走代理", "全部直连"]);
    column()
        .relative()
        .gap(px(4.))
        .children(options.enumerate().map(|(i, (&name, detail))| {
            let active = selected == i;
            let style = styles[i];
            let fill = if pastel && active {
                let alpha = if p.dark { 0.12 } else { 0.075 };
                style.dot.alpha(alpha + 0.05 * ui.highlight(name))
            } else {
                ui.selection_fill(name, active)
            };
            ui.button(name, name, Action::Select(Group::Route, i))
                .debug_selector(|| format!("route-{i}"))
                .role(Role::RadioButton)
                .aria_toggled(active.into())
                .aria_description(detail)
                .justify_start()
                .px(px(12.))
                .h(px(height))
                .flex_none()
                .rounded(px(CONTROL))
                .bg(fill)
                .when(pastel, |el| {
                    el.gap(px(10.)).child(shapes::badge(
                        style.shape,
                        style.bg,
                        style.dot,
                        10. * style.weight,
                        22.,
                    ))
                })
                .child(
                    column()
                        .child(label(name))
                        .child(caption(detail).text_color(p.secondary)),
                )
        }))
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(position * (height + 4.) + (height - 16.) / 2.))
                .w(px(3.))
                .h(px(16.))
                .rounded_full()
                .bg(indicator)
                .debug_selector(|| "route-pill".into()),
        )
}

fn routing(ui: &Ui<'_, '_>, small: bool) -> Div {
    let s = &ui.model.snapshot;
    let p = ui.colors;
    let show_live = s.mode() != s.settings.runtime.mode;
    let position = ui.model.value(Key::Segment(Group::Route));
    let styles = route_styles(p, position);
    let height = if small { 44. } else { 56. };
    Card::panel(ui)
        .debug_selector(|| "overview-routing".into())
        .children(Anchor::TopRight.layer(p, routing_stamps(styles, show_live, small)))
        .h_full()
        .px(px(8.))
        .py(px(if small { 12. } else { 16. }))
        .justify_between()
        .child(
            row()
                .px(px(12.))
                .justify_between()
                .child(body_strong("路由模式"))
                .when(show_live, |el| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(p.secondary)
                            .child(gpui::text!(
                                id = "route-live",
                                format!("当前：{}", route_label(s.mode()))
                            )),
                    )
                }),
        )
        .child(routing_list(ui, height, position, styles))
}

fn cell(content: Div) -> Div {
    column().min_w_0().flex_1().h_full().child(content)
}

// A double span includes one gutter in its basis. Taffy rounds cumulative
// edges, so its right edge matches column two even at fractional scales.
fn pair(left: Div, right: Div, height: f32, double: bool) -> Div {
    row()
        .gap(px(GAP))
        .h(px(height))
        .flex_none()
        .child(cell(left).when(double, |el| el.flex_basis(px(GAP)).flex_grow(2.)))
        .child(cell(right))
}

pub(super) fn render(ui: &Ui<'_, '_>, small: bool) -> Div {
    let (hero, banner) = hero(ui, small);
    let fit = !small && banner.is_none();
    let tiles = row()
        .gap(px(GAP))
        .when_else(
            fit,
            |el| el.flex_1().min_h_0(),
            |el| el.flex_none().h(px(if small { 128. } else { 150. })),
        )
        .child(cell(tiles::outbound(ui)))
        .child(cell(tiles::proxy(ui)))
        .child(cell(tiles::tun(ui)));
    let page = column()
        .gap(px(GAP))
        // The final row absorbs device-pixel rounding of borders, padding and gaps.
        // Banners and short windows grow the scroll extent instead of squeezing controls.
        .when(fit, |el| el.h_full().min_h(px(610.)).max_h(px(614.)));
    let banner = banner.map(|bar| bar.debug_selector(|| "overview-banner".into()));
    if small {
        page.child(column().h(px(144.)).flex_none().child(hero))
            .children(banner)
            .child(column().h(px(184.)).flex_none().child(speeds(ui, true)))
            .child(pair(memory(ui, true), routing(ui, true), 204., false))
    } else {
        page.child(pair(hero, memory(ui, false), 184., true))
            .children(banner)
            .child(pair(speeds(ui, false), routing(ui, false), 248., true))
    }
    .child(tiles)
}

#[cfg(test)]
mod tests {
    #[test]
    fn core_version_has_one_prefix_and_preserves_missing_values() {
        for input in [None, Some(""), Some("—")] {
            assert_eq!(super::version_label(input), "—");
        }
        for input in ["1.19.36", "v1.19.36", " v1.19.36 "] {
            assert_eq!(super::version_label(Some(input)), "v1.19.36");
        }
    }
}
