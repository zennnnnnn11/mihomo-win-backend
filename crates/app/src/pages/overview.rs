mod spark;
mod tiles;

use super::CoreButtons;
use crate::{
    bridge::{ConfigSync, State},
    components::{ActionButton, Card, InfoBar, Ui, column, row},
    format::{bytes, rate},
    model::{Action, Group, Key, route_label},
    surface::CONTROL,
    typography::{body_strong, caption, label, number, semibold, subtitle},
};
use gpui::{Div, Role, div, linear_color_stop, linear_gradient, prelude::*, px};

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

fn hero(ui: &Ui<'_, '_>, small: bool) -> (Div, Option<Div>) {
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
        State::Failed(_) | State::Retrying => super::core_buttons(ui, CoreButtons::HeroRecovery),
        State::Running if s.sync != ConfigSync::Current => {
            row().child(ActionButton::Primary.render(ui, text, action))
        }
        State::Running
        | State::Offline
        | State::Connecting
        | State::Stopped
        | State::Starting
        | State::Reloading
        | State::Stopping => super::core_buttons(ui, CoreButtons::Hero),
    };
    let hover = ui.model.value(Key::Hover("hero", usize::MAX));
    let tile = ui.model.mark.tile(ui.colors);
    let emblem = ui
        .button("hero", "刷新运行状态", Action::Hero)
        .debug_selector(|| "overview-emblem".into())
        .size(px(56.))
        .flex_none()
        .rounded(px(crate::surface::OVERLAY))
        .bg(tile.alpha(0.07 + 0.06 * ui.highlight("hero")))
        .child(ui.model.mark.hero(hover, 48.));
    let card = Card::panel(ui)
        .debug_selector(|| "overview-hero".into())
        .h_full()
        .when_some(ui.colors.hero_wash(state), |el, wash| {
            el.child(
                div()
                    .absolute()
                    .left(px(1.))
                    .top(px(1.))
                    .bottom(px(1.))
                    .w(px(92.))
                    .debug_selector(|| "hero-wash".into())
                    .rounded_l(px(crate::surface::OVERLAY - 1.))
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(wash, 0.),
                        linear_color_stop(wash.alpha(0.), 1.),
                    )),
            )
        })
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
                .child(actions.flex_none().justify_end()),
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

fn memory(ui: &Ui<'_, '_>, small: bool) -> Div {
    let s = &ui.model.snapshot;
    let value = ui.model.metrics.memory.map_or_else(|| "—".into(), bytes);
    Card::panel(ui)
        .debug_selector(|| "overview-status".into())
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

fn speeds(ui: &Ui<'_, '_>) -> Div {
    let data = &ui.model.metrics;
    let latest = data.rates.back();
    let reading = |name, value: Option<u64>, color| {
        row()
            .gap(px(4.))
            .text_color(color)
            .child(caption(name))
            .child(number(value.map_or_else(|| "—".into(), rate), 13.).whitespace_nowrap())
    };
    Card::panel(ui)
        .debug_selector(|| "overview-speeds".into())
        .h_full()
        .p(px(Card::ROW_INSET))
        .gap(px(16.))
        .child(
            row()
                .justify_between()
                .child(body_strong("实时速率"))
                .child(
                    row()
                        .gap(px(16.))
                        .child(reading("↓ 下载", latest.map(|v| v.down), ui.colors.accent))
                        .child(reading("↑ 上传", latest.map(|v| v.up), ui.colors.secondary)),
                ),
        )
        .child(spark::chart(ui.colors, data))
}

fn routing(ui: &Ui<'_, '_>, small: bool) -> Div {
    let s = &ui.model.snapshot;
    let selected = Group::Route.index(s);
    let position = ui.model.value(Key::Segment(Group::Route));
    let p = ui.colors;
    let height = if small { 44. } else { 56. };
    let options = Group::Route
        .labels()
        .iter()
        .zip(["按规则分流", "全部走代理", "全部直连"]);
    let list = column()
        .relative()
        .gap(px(4.))
        .children(options.enumerate().map(|(i, (&name, detail))| {
            let active = selected == i;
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
                .bg(ui.selection_fill(name, active))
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
                .bg(p.accent)
                .debug_selector(|| "route-pill".into()),
        );
    Card::panel(ui)
        .debug_selector(|| "overview-routing".into())
        .h_full()
        .px(px(8.))
        .py(px(if small { 12. } else { 16. }))
        .justify_between()
        .child(
            row()
                .px(px(12.))
                .justify_between()
                .child(body_strong("路由模式"))
                .when(s.mode() != s.settings.runtime.mode, |el| {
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
        .child(list)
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
            .child(column().h(px(184.)).flex_none().child(speeds(ui)))
            .child(pair(memory(ui, true), routing(ui, true), 204., false))
    } else {
        page.child(pair(hero, memory(ui, false), 184., true))
            .children(banner)
            .child(pair(speeds(ui), routing(ui, false), 248., true))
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
