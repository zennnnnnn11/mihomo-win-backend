use crate::{
    components::{StatusPill, Ui, caption_label, column, progress, row},
    icons,
    model::{Action, Key, Page},
    surface::CONTROL,
    theme::{CLOSE, mix},
    typography::{body_strong, label, number, subtitle},
};
use gpui::{Bounds, Div, WindowControlArea, canvas, div, fill, point, prelude::*, px, rgb, size};

pub(crate) const TITLE_HEIGHT: f32 = 48.;
const ITEM_HEIGHT: f32 = 36.;
const PITCH: f32 = 40.;

fn brand(ui: &Ui<'_, '_>) -> Div {
    let hover = ui.model.value(Key::Hover("brand", usize::MAX));
    row()
        .h(px(TITLE_HEIGHT))
        .flex_none()
        .gap(px(4.))
        .child(
            ui.button("brand", "Meridian", Action::Pulse)
                .size(px(36.))
                .child(ui.model.mark.logo(hover)),
        )
        .child(
            body_strong("Meridian")
                .flex_1()
                .window_control_area(WindowControlArea::Drag),
        )
}

fn count(ui: &Ui<'_, '_>, page: Page) -> Option<Div> {
    let s = &ui.model.snapshot;
    let n = match page {
        Page::Proxies if !s.nodes.entries.is_empty() => s.nodes.entries.len(),
        Page::Rules if !s.rules.is_empty() => s.rules.len(),
        Page::Profiles => s.profiles?,
        _ => return None,
    };
    Some(number(n.to_string(), 12.).text_color(ui.colors.secondary))
}

fn item(ui: &Ui<'_, '_>, page: Page) -> impl IntoElement {
    let p = ui.colors;
    let active = ui.model.page == page;
    let id = page.title();
    let hover = ui.model.value(Key::Hover(id, usize::MAX));
    let press = ui.model.value(Key::Press(id, usize::MAX));
    let plate = if active {
        p.subtle_hover
    } else {
        p.subtle_hover.opacity(hover)
    };
    ui.button(id, id, Action::Navigate(page))
        .aria_selected(active)
        .justify_start()
        .gap(px(12.))
        .px(px(12.))
        .flex_none()
        .h(px(ITEM_HEIGHT))
        .rounded(px(CONTROL))
        .bg(mix(plate, p.subtle_pressed, press))
        .text_color(mix(p.primary, p.secondary, press))
        .child(icons::nav(page))
        .child(label(id).min_w_0().flex_1())
        .children(count(ui, page))
}

fn navigation(ui: &Ui<'_, '_>) -> Div {
    let position = ui.model.value(Key::Navigation);
    let accent = ui.colors.accent;
    column()
        .relative()
        .flex_1()
        .min_h_0()
        .gap(px(PITCH - ITEM_HEIGHT))
        .children(
            Page::ALL
                .into_iter()
                .filter(|&page| page != Page::Preferences)
                .map(|page| item(ui, page)),
        )
        .child(div().flex_1().window_control_area(WindowControlArea::Drag))
        .child(item(ui, Page::Preferences))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    // The final interval spans the flexible space before Settings.
                    let last = f32::from(Page::Preferences as u8);
                    let extra = bounds.size.height - px(ITEM_HEIGHT + PITCH * last);
                    let y = px(position * PITCH + (ITEM_HEIGHT - 16.) / 2.)
                        + extra * (position - last + 1.).max(0.);
                    let pill = Bounds::new(bounds.origin + point(px(0.), y), size(px(3.), px(16.)));
                    window.paint_quad(fill(pill, accent).corner_radii(px(1.5)));
                },
            )
            .absolute()
            .inset_0(),
        )
}

fn footer(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let version = s.version.as_deref().unwrap_or("—");
    column()
        .flex_none()
        .h(px(112.))
        .mt(px(8.))
        .px(px(12.))
        .pt(px(12.))
        .gap(px(4.))
        .border_t_1()
        .border_color(ui.colors.divider)
        .child(caption_label(ui, "流量用量"))
        .map(|el| {
            let Some(u) = s.usage else {
                return el.child(label("暂无用量数据").text_color(ui.colors.secondary));
            };
            let (used, total) = crate::format::quota(u.upload.saturating_add(u.download), u.total);
            el.child(
                row()
                    .items_baseline()
                    .gap(px(4.))
                    .child(subtitle(used))
                    .child(
                        number(format!("/ {total}"), 12.)
                            .min_w_0()
                            .truncate()
                            .text_color(ui.colors.secondary),
                    ),
            )
            .when(u.total > 0, |el| {
                el.child(progress(ui, ui.model.value(Key::Quota)))
            })
        })
        .child(div().flex_1())
        .child(
            row()
                .justify_between()
                .gap(px(4.))
                .text_color(ui.colors.secondary)
                .child(number(format!("内核 {version}"), 12.).min_w_0().truncate())
                .when(ui.model.preview, |el| {
                    el.child(caption_label(ui, "预览模式"))
                }),
        )
}

pub(super) fn sidebar(ui: &Ui<'_, '_>, small: bool) -> Div {
    column()
        .h_full()
        .flex_none()
        .w(px(if small { 202. } else { 224. }))
        .px(px(8.))
        .pb(px(16.))
        .child(brand(ui))
        .child(navigation(ui).mt(px(8.)))
        .child(footer(ui))
}

pub(super) fn titlebar(ui: &Ui<'_, '_>, window: &gpui::Window) -> Div {
    use WindowControlArea::{Close, Drag, Max, Min};
    let maximized = window.is_maximized();
    let p = ui.colors;
    row()
        .h(px(TITLE_HEIGHT))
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
                // Keep only drag regions non-client (G-028).
                row()
                    .id(id)
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .w(px(46.))
                    .flex_none()
                    .h_full()
                    .justify_center()
                    .text_color(if window.is_window_active() {
                        p.primary
                    } else {
                        p.secondary
                    })
                    .when(window.is_window_hovered(), |button| {
                        if area == Close {
                            button
                                .hover(|s| s.bg(rgb(CLOSE)).text_color(rgb(0xff_ffff)))
                                .active(|s| s.bg(rgb(CLOSE).alpha(0.9)).text_color(rgb(0xff_ffff)))
                        } else {
                            button
                                .hover(|s| s.bg(p.subtle_hover).text_color(p.primary))
                                .active(|s| s.bg(p.subtle_pressed).text_color(p.secondary))
                        }
                    })
                    .child(icons::caption(area, maximized))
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
