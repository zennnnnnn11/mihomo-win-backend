use crate::{
    components::{StatusPill, Ui, column, row, section},
    icons,
    model::{Action, AppModel, Key, Page},
    squircle::Surface,
    theme::{COBALT, GRAPHITE, INK, LINE, MUTED, RED, mix},
    typography::{catalog, display, label, number},
};
use gpui::{Div, WindowControlArea, div, prelude::*, px, relative, rgb, rgba};
use mihomo_backend::config::RoutingMode;
fn brand() -> Div {
    row()
        .gap(px(12.))
        .pl(px(11.))
        .window_control_area(WindowControlArea::Drag)
        .child(
            row()
                .relative()
                .justify_center()
                .size(px(34.))
                .child(
                    Surface {
                        elevation: 1.,
                        light: 0.32,
                        edge: rgba(0xa419_1428),
                        ..Surface::flat(rgb(RED))
                    }
                    .layer(10.),
                )
                .child(icons::cross()),
        )
        .child(
            column().gap(px(2.)).child(display("Meridian", 23.)).child(
                row()
                    .gap(px(5.))
                    .text_color(rgb(MUTED))
                    .child(catalog("NO."))
                    .child(catalog("04").text_color(rgb(RED)))
                    .child(catalog("·  ZÜRICH")),
            ),
        )
}

fn badge(ui: &Ui<'_, '_>, page: Page) -> Option<Div> {
    let count = match page {
        Page::Proxies if !ui.model.snapshot.nodes.entries.is_empty() => {
            ui.model.snapshot.nodes.entries.len()
        }
        Page::Rules if !ui.model.snapshot.rules.is_empty() => ui.model.snapshot.rules.len(),
        Page::Profiles => ui.model.snapshot.profiles?,
        _ => return None,
    };
    Some(
        row()
            .relative()
            .justify_center()
            .min_w(px(24.))
            .h(px(20.))
            .px(px(4.))
            .child(Surface::flat(rgb(INK).alpha(0.038)).layer(6.))
            .child(number(count.to_string(), 12.).text_color(rgb(MUTED))),
    )
}

fn navigation(ui: &Ui<'_, '_>, short: bool) -> Div {
    let pitch = if short { 40. } else { 46. };
    let position = pitch * ui.model.value(Key::Navigation);
    column()
        .flex_none()
        .relative()
        .child(
            div()
                .absolute()
                .top(px(position))
                .left_0()
                .w_full()
                .h(px(pitch - 3.))
                .child(Surface::glass(0.84).layer(13.)),
        )
        .children(Page::ALL.map(|page| {
            let active = ui.model.page == page;
            let action = Action::Navigate(page);
            let hover = ui.highlight(page.catalog());
            ui.button(page.catalog(), page.title(), action)
                .relative()
                .aria_selected(active)
                .justify_start()
                .gap(px(13.))
                .px(px(13.))
                .h(px(pitch - 3.))
                .mb(px(3.))
                .child(Surface::flat(rgb(COBALT).alpha(hover * 0.075)).layer(13.))
                .child(icons::nav(
                    page,
                    if active {
                        rgb(COBALT)
                    } else {
                        mix(MUTED, COBALT, hover)
                    },
                ))
                .child(label(page.title()).flex_1().text_color(rgb(if active {
                    INK
                } else {
                    GRAPHITE
                })))
                .children(badge(ui, page))
        }))
}

fn quota_unit(maximum: u64) -> (u64, &'static str) {
    let mut divisor = 1;
    for unit in ["B", "KB", "MB", "GB", "TB", "PB"] {
        if maximum / divisor < 1000 {
            return (divisor, unit);
        }
        divisor *= 1000;
    }
    (divisor, "EB")
}

fn decimal(bytes: u64, divisor: u64, keep_zero: bool) -> String {
    let whole = bytes / divisor;
    let fraction = bytes % divisor * 10 / divisor;
    if whole == 0 && fraction == 0 && bytes > 0 {
        return "<0.1".to_owned();
    }
    if fraction == 0 && !keep_zero {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    }
}

fn quota(model: &AppModel) -> Div {
    let mut amount = row().items_baseline().gap(px(6.));
    if let Some(u) = model.snapshot.usage {
        let used = u.upload.saturating_add(u.download);
        let (divisor, unit) = quota_unit(used.max(u.total));
        let total = if u.total == 0 {
            "—".to_owned()
        } else {
            format!("{} {unit}", decimal(u.total, divisor, false))
        };
        let value = decimal(used, divisor, true);
        let large = value.len() + total.len() > 12;
        amount = amount
            .child(display(value, if large { 20. } else { 25. }))
            .child(
                number(format!("/ {total}"), if large { 11. } else { 12. }).text_color(rgb(MUTED)),
            );
    } else {
        amount = amount.child(
            div()
                .text_size(px(13.))
                .text_color(rgb(MUTED))
                .child("暂无用量数据"),
        );
    }
    column()
        .relative()
        .gap(px(8.))
        .flex_none()
        .p(px(16.))
        .child(Surface::glass(0.36).layer(16.))
        .child(
            row()
                .justify_between()
                .child(section("QUOTA"))
                .when(model.preview, |el| {
                    el.child(catalog("至 02.18").text_color(rgb(COBALT)))
                }),
        )
        .child(amount)
        .child(
            div()
                .mt(px(3.))
                .w_full()
                .h(px(4.))
                .bg(rgba(0x2729_3412))
                .rounded_full()
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(relative(model.value(Key::Quota)))
                        .bg(rgb(COBALT)),
                ),
        )
}

pub(super) fn sidebar(ui: &Ui<'_, '_>, short: bool, small: bool) -> Div {
    let model = ui.model;
    let version = model.snapshot.version.as_deref().unwrap_or("—");
    column()
        .h_full()
        .flex_none()
        .w(px(if small { 202. } else { 224. }))
        .px(px(if small { 12. } else { 16. }))
        .pt(px(if short { 16. } else { 26. }))
        .pb(px(15.))
        .bg(rgba(0xffff_ff5a))
        .border_r_1()
        .border_color(rgba(LINE))
        .child(brand())
        .child(
            div()
                .mt(px(if short { 15. } else { 29. }))
                .mb(px(12.))
                .ml(px(13.))
                .child(section("WORKSPACE")),
        )
        .child(navigation(ui, short))
        .child(div().flex_1().window_control_area(WindowControlArea::Drag))
        .child(quota(model))
        .child(
            row()
                .justify_between()
                .mt(px(14.))
                .px(px(8.))
                .text_color(rgb(MUTED))
                .child(number(format!("CORE {version}"), 11.).truncate())
                .child(number("WIN 11", 11.).flex_none()),
        )
}

pub(super) fn titlebar(ui: &Ui<'_, '_>, window: &gpui::Window, small: bool) -> Div {
    use WindowControlArea::{Close, Drag, Max, Min};
    let maximized = window.is_maximized();
    let model = ui.model;
    let context = match model.snapshot.settings.runtime.mode {
        RoutingMode::Rule => "RULE ROUTING",
        RoutingMode::Global => "GLOBAL",
        RoutingMode::Direct => "DIRECT",
    };
    row()
        .h(px(48.))
        .flex_none()
        .border_b_1()
        .border_color(rgba(LINE))
        .child(
            row()
                .h_full()
                .flex_1()
                .pl(px(if small { 23. } else { 38. }))
                .gap(px(11.))
                .window_control_area(Drag)
                .child(div().h(px(2.)).w(px(16.)).bg(rgb(RED)))
                .child(section(model.page.catalog()))
                .when(!small, |el| el.child(section("·")).child(section(context))),
        )
        .child(StatusPill::render(ui))
        .child(div().w(px(12.)).h_full().window_control_area(Drag))
        .children(
            [
                (Min, "caption-min", "最小化"),
                (
                    Max,
                    "caption-max",
                    if maximized { "还原" } else { "最大化" },
                ),
                (Close, "caption-close", "关闭"),
            ]
            .map(|(area, id, label)| {
                // Only the drag strip is non-client. Native caption buttons would
                // also get DefWindowProc hover, tooltips and mouse-up actions.
                let tint = if area == Close {
                    rgb(RED)
                } else {
                    rgb(GRAPHITE)
                };
                row()
                    .id(id)
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .w(px(42.))
                    .flex_none()
                    .h_full()
                    .justify_center()
                    .when(window.is_window_hovered(), |button| {
                        button
                            .hover(|s| s.bg(tint.alpha(if area == Close { 0.17 } else { 0.08 })))
                            .active(|s| s.bg(tint.alpha(if area == Close { 0.26 } else { 0.14 })))
                    })
                    .child(icons::caption(area, maximized, rgb(GRAPHITE)))
                    .on_click(move |_, window, _| match area {
                        Min => window.minimize_window(),
                        Max if window.is_maximized() => mihomo_platform::restore_window(window),
                        Max => window.zoom_window(),
                        Close => window.remove_window(),
                        Drag => {}
                    })
            }),
        )
}
