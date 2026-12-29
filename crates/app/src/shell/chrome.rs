use crate::{
    components::{StatusPill, Ui, column, row, section},
    icons,
    model::{Action, AppModel, Key, Page},
    squircle::Surface,
    theme::{GRAPHITE, INK, LINE, MUTED, RED, mix},
    typography::{display, label, number},
};
use gpui::{Div, WindowControlArea, div, prelude::*, px, relative, rgb, rgba};
fn brand(ui: &Ui<'_, '_>) -> Div {
    row()
        .gap(px(8.))
        .pl(px(5.))
        .child(
            ui.button("brand", "Meridian", Action::Pulse)
                .size(px(38.))
                .child(
                    ui.model
                        .mark
                        .logo(ui.model.value(Key::Hover("brand", usize::MAX))),
                ),
        )
        .child(
            display("Meridian", 22.)
                .flex_1()
                .window_control_area(WindowControlArea::Drag),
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
            let hover = ui.highlight(page.title());
            ui.button(page.title(), page.title(), action)
                .relative()
                .aria_selected(active)
                .justify_start()
                .gap(px(13.))
                .px(px(13.))
                .h(px(pitch - 3.))
                .mb(px(3.))
                .child(Surface::flat(rgb(INK).alpha(hover * 0.075)).layer(13.))
                .child(icons::nav(
                    page,
                    if active {
                        rgb(INK)
                    } else {
                        mix(MUTED, INK, hover)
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
        .child(section("流量用量"))
        .child(amount)
        .child(
            div()
                .mt(px(3.))
                .w_full()
                .h(px(4.))
                .bg(rgba(LINE))
                .rounded_full()
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(relative(model.value(Key::Quota)))
                        .bg(rgb(INK)),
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
        .bg(rgba(0x0000_0006))
        .border_r_1()
        .border_color(rgba(LINE))
        .child(brand(ui))
        .child(navigation(ui, short).mt(ui.fit(31., 19.)))
        .child(div().flex_1().window_control_area(WindowControlArea::Drag))
        .child(quota(model))
        .child(
            row()
                .justify_between()
                .mt(px(14.))
                .px(px(8.))
                .text_color(rgb(MUTED))
                .child(number(format!("内核 {version}"), 12.).truncate())
                .when(model.preview, |el| el.child(section("预览模式"))),
        )
}

pub(super) fn titlebar(ui: &Ui<'_, '_>, window: &gpui::Window) -> Div {
    use WindowControlArea::{Close, Drag, Max, Min};
    let maximized = window.is_maximized();
    row()
        .h(px(48.))
        .flex_none()
        .child(div().h_full().flex_1().window_control_area(Drag))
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
