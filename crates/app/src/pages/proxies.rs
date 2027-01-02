use crate::{
    bridge::State,
    components::{ActionButton, PageHeader, SegmentedControl, Ui, column, row},
    model::{Action, Key, Page, RowTarget},
    surface::{self, CONTROL, OVERLAY},
    theme::Palette,
    typography::{body_strong, caption, number},
    workspace::{Sort, Strip, Task, delay},
};
use gpui::{Div, div, prelude::*, px};
use mihomo_backend::controller::{GroupKind, Proxy, ProxyGroup};

const GROUP_GAP: f32 = 8.;
const MAX_GROUP_VIEWPORT: f32 = 992.;

fn group_width(wide: bool) -> f32 {
    if wide { 168. } else { 120. }
}

/// Pure horizontal viewport range using clamped scroll offset so far-end reveals
/// and catalog shrinks never render an empty strip before GPUI prepaint clamps.
fn group_viewport(
    count: usize,
    width: gpui::Pixels,
    gap: gpui::Pixels,
    view_w: gpui::Pixels,
    raw_scroll_x: gpui::Pixels,
) -> (gpui::Pixels, usize, usize) {
    if count == 0 {
        return (px(0.), 0, 0);
    }
    let stride = width + gap;
    let total = width * count + gap * (count - 1);
    let max_scroll = (total - view_w).max(px(0.));
    let scroll_x = raw_scroll_x.clamp(px(0.), max_scroll);
    let first = usize::from(px(scroll_x / stride))
        .saturating_sub(2)
        .min(count);
    let last = (usize::from(px(((scroll_x + view_w) / stride).ceil())) + 2).min(count);
    (total, first, last)
}

/// Region uses hidden overflow for custom wheel physics. GPUI's `scroll_to_item`
/// ignores that axis, but clamps an explicit offset to the new extent in prepaint.
pub(crate) fn reveal_group(scroll: &crate::scroll::Region, index: usize, window: &gpui::Window) {
    let width = group_width(window.viewport_size().width >= px(960.));
    let stride = px(width) + px(GROUP_GAP);
    scroll
        .handle()
        .set_offset(gpui::point(-(stride * index), px(0.)));
}

fn group_card(ui: &Ui<'_, '_>, i: usize, g: &ProxyGroup, width: gpui::Pixels) -> impl IntoElement {
    let selected = ui.model.desk.group == i;
    let action = Action::Desk(Task::Group(i));
    let over = ui.model.value(Key::Hover("group", i));
    let fill = crate::theme::mix(ui.colors.card, ui.colors.control_hover, over);
    ui.button_in("group", i, g.name.clone(), action)
        .debug_selector(move || format!("proxy-group-{i}"))
        .tab_stop(false)
        .aria_selected(selected)
        .flex_col()
        .items_stretch()
        .rounded(px(OVERLAY))
        .bg(ui.colors.subtle_hover.opacity(ui.highlight_in("group", i)))
        .relative()
        .flex_none()
        .w(width)
        .h(ui.fit(64., 56.))
        .justify_center()
        .gap(px(4.))
        .px(px(12.))
        .child(
            surface::card(ui.colors)
                .bg(fill)
                .when(selected, |el| el.border_color(ui.colors.accent)),
        )
        .when(selected, |el| el.child(surface::indicator(ui.colors, 24.)))
        .child(body_strong(g.name.clone()).truncate())
        .child(
            div()
                .truncate()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(ui.colors.secondary)
                .child(
                    g.fixed
                        .as_ref()
                        .or(g.selected.as_ref())
                        .cloned()
                        .unwrap_or_else(|| "自动分配".into()),
                ),
        )
}

fn groups(ui: &Ui<'_, '_>) -> impl IntoElement {
    let data = &ui.model.snapshot.nodes;
    let count = data.groups.len();
    let width = px(group_width(ui.wide));
    let gap = px(GROUP_GAP);
    let stride = width + gap;
    let raw_scroll_x = (-ui.scroll.groups.handle().offset().x).max(px(0.));
    // Always virtualize against the page's conservative maximum width so expanding
    // a resized window from narrow to wide never under-renders newly exposed cards.
    let (total, first, last) =
        group_viewport(count, width, gap, px(MAX_GROUP_VIEWPORT), raw_scroll_x);
    let cards = data.groups[first..last]
        .iter()
        .enumerate()
        .map(|(offset, g)| group_card(ui, first + offset, g, width));
    let height = ui.fit(72., 64.);
    div()
        .id("groups")
        .key_context("GroupStrip")
        .when(!ui.inert, |el| {
            el.track_focus(&ui.fields.group_focus)
                .on_key_down(ui.cx.listener(|view, e: &gpui::KeyDownEvent, w, cx| {
                    let count = view.model.snapshot.nodes.groups.len();
                    if count == 0 || view.model.blocks_page() {
                        return;
                    }
                    let current = view.model.desk.group;
                    let next = match e.keystroke.key.as_str() {
                        "left" => current.saturating_sub(1),
                        "right" => (current + 1).min(count - 1),
                        "home" => 0,
                        "end" => count - 1,
                        _ => return,
                    };
                    if next != current {
                        view.activate(Action::Desk(Task::Group(next)), w, cx);
                    }
                    // Always reveal even when `next == current` (e.g. pressing Home while
                    // group 0 is already selected but scrolled off-screen).
                    reveal_group(&view.scroll.groups, next, w);
                    cx.notify();
                    cx.stop_propagation();
                }))
        })
        .w_full()
        .flex_none()
        .map(|el| {
            ui.scroll
                .groups
                .panel(ui, el, crate::scroll::Axis::Horizontal)
        })
        .child(
            div().relative().flex_none().w(total).h(height).child(
                row()
                    .absolute()
                    .top(px(4.))
                    .left(stride * first)
                    .gap(gap)
                    .children(cards),
            ),
        )
}
fn toolbar(ui: &Ui<'_, '_>, g: &ProxyGroup) -> Div {
    let fixed = g.fixed.is_some()
        && matches!(
            g.kind,
            GroupKind::UrlTest | GroupKind::Fallback | GroupKind::LoadBalance
        );
    let busy = matches!(ui.model.pending, Some(Action::Desk(Task::Test)));
    row()
        .flex_none()
        .gap(px(8.))
        .my(ui.fit(16., 8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(340.))
                .h(px(32.))
                .when(!ui.inert, |el| el.child(ui.fields.filter.clone())),
        )
        .child(SegmentedControl::strip(ui, Strip::Sort))
        .when(ui.wide, |el| el.child(div().flex_1()))
        .when(fixed, |el| {
            el.child(ActionButton::Ghost.render(ui, "解绑固定", Action::Desk(Task::Unfix)))
        })
        .child(ActionButton::Primary.render(
            ui,
            if busy { "测速中…" } else { "测速" },
            Action::Desk(Task::Test),
        ))
}
pub(super) fn latency(colors: &Palette, p: &Proxy) -> gpui::Rgba {
    if p.alive {
        match p.delay_ms.map(std::num::NonZeroU32::get) {
            None => colors.secondary,
            Some(1..=99) => colors.success,
            Some(100..=299) => colors.caution,
            Some(_) => colors.critical,
        }
    } else {
        colors.critical
    }
}
fn card(ui: &Ui<'_, '_>, g: &ProxyGroup, i: usize, position: usize) -> Div {
    let m = ui.model;
    let Some(p) = g
        .members
        .get(i)
        .and_then(|name| m.snapshot.nodes.entries.get(name))
    else {
        return div().flex_1();
    };
    let id = m.node_id(i);
    let node = RowTarget::Node(id);
    let test = RowTarget::Delay(id);
    let active = g.fixed.as_ref().or(g.selected.as_ref()) == Some(&p.name);
    let colors = ui.colors;
    let bg = surface::card(colors).when(active, |el| {
        el.border_color(colors.accent).bg(colors.accent.alpha(0.04))
    });
    let probe = Action::Desk(Task::Single(i));
    let tag = caption(&p.protocol.to_uppercase())
        .text_color(colors.secondary)
        .rounded(px(CONTROL))
        .px(px(8.))
        .h(px(20.))
        .flex()
        .items_center()
        .bg(colors.subtle_hover)
        .min_w_0()
        .truncate();
    let latency_button = ui
        .row_button(
            row().id(("delay", i)),
            test,
            "测试延迟",
            move |this, w, cx| {
                cx.stop_propagation();
                this.activate(probe, w, cx);
            },
        )
        .debug_selector(|| format!("delay-{position}"))
        .when(
            !ui.inert,
            gpui::InteractiveElement::block_mouse_except_scroll,
        )
        .h(px(28.))
        .px(px(4.))
        .flex_none()
        .bg(ui.row_fill(test))
        .opacity(0.45 + m.value(Key::Delay) * 0.55)
        .when_else(
            m.pending == Some(probe),
            |el| el.child(m.mark.indicator()),
            |el| el.child(number(delay(p), 13.).text_color(latency(colors, p))),
        );
    let name = gpui::SharedString::from(format!("node-{}-{}", id.catalogue, id.group));
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(bg)
        .child(
            ui.row_button(
                column().id((name, i)),
                node,
                p.name.clone(),
                move |this, w, cx| this.activate(Action::Desk(Task::Pick(i)), w, cx),
            )
            .debug_selector(|| format!("node-{position}"))
            .aria_selected(active)
            .size_full()
            .rounded(px(OVERLAY))
            .bg(ui.row_fill(node))
            .justify_between()
            .px(px(16.))
            .py(px(8.))
            .child(body_strong(p.name.clone()).min_w_0().truncate())
            .child(row().justify_between().child(tag).child(latency_button)),
        )
}

fn columns(wide: bool) -> usize {
    if wide { 3 } else { 2 }
}

fn line(ui: &Ui<'_, '_>, i: usize) -> Div {
    let m = ui.model;
    let count = columns(ui.wide);
    let mut line = row().pb(px(8.)).gap(px(8.));
    if let Some(g) = m.snapshot.nodes.groups.get(m.desk.group) {
        for col in 0..count {
            let position = i * count + col;
            line = line.child(
                m.desk
                    .order
                    .get(position)
                    .map_or_else(|| div().flex_1(), |&j| card(ui, g, j, position)),
            );
        }
    }
    line
}

fn node_list_id(name: &str, sort: Sort, filter: &str) -> gpui::SharedString {
    // Both the group name and the filter can contain the sort delimiter.
    format!("nodes-{}:{name}-{sort:?}-{filter}", name.len()).into()
}

pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let m = ui.model;
    let s = &m.snapshot;
    let data = &s.nodes;
    let mut page = column().child(PageHeader::with_actions(
        ui,
        Page::Proxies,
        "切换策略组与线路，按需测试连接延迟。",
        super::providers::actions(ui),
    ));
    if s.state != State::Running {
        return page.child(super::stopped(ui));
    }
    let Some(g) = data.groups.get(m.desk.group) else {
        return page.child(crate::components::empty_state(
            ui,
            "暂无线路可用",
            Some("请刷新策略组"),
            Some(row().child(ActionButton::Primary.render(ui, "刷新", Action::Desk(Task::Load)))),
        ));
    };
    page = page.child(groups(ui)).child(toolbar(ui, g));
    let id = node_list_id(&g.name, m.desk.sort, &m.desk.filter);
    page.child(super::table(
        ui,
        &ui.scroll.nodes,
        id,
        m.desk.order.len().div_ceil(columns(ui.wide)),
        if ui.short { 80. } else { 84. },
        "没有匹配的线路，请尝试其他名称或协议。",
        line,
    ))
    .child(
        row()
            .mt(px(8.))
            .pt(px(8.))
            .border_t_1()
            .border_color(ui.colors.divider)
            .flex_none()
            .justify_between()
            .text_color(ui.colors.secondary)
            .child(number(
                format!("{} / {} 条线路", m.desk.order.len(), g.members.len()),
                12.,
            ))
            .child(
                ActionButton::Ghost
                    .render(ui, "刷新线路", Action::Desk(Task::Load))
                    .map(ActionButton::trailing),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bridge::{Catalogues, Snapshot, catalog::Probe},
        model::AppModel,
        scroll::Region,
    };
    use std::sync::Arc;

    #[test]
    fn node_selection_keeps_group_and_scroll_when_a_group_is_inserted() -> Result<(), &'static str>
    {
        let selector = |name: &str| ProxyGroup {
            name: name.into(),
            kind: GroupKind::Selector,
            members: vec!["Tokyo".into(), "Paris".into()],
            selected: Some("Tokyo".into()),
            fixed: None,
        };
        let mut snapshot = Snapshot::empty(State::Running);
        Arc::make_mut(&mut snapshot.nodes)
            .groups
            .push(selector("节点选择"));
        let mut model = AppModel::new(true, false);
        model.receive(snapshot.clone());
        let region = Region::default();
        let desk = &model.desk;
        let group = &model.snapshot.nodes.groups[desk.group];
        let id = node_list_id(&group.name, desk.sort, &desk.filter);
        region.identify(&id);
        region.handle().set_offset(gpui::point(px(0.), px(-84.)));

        let nodes = Arc::make_mut(&mut snapshot.nodes);
        nodes.preview(Probe::Select("节点选择".into(), "Paris".into()))?;
        nodes.groups.insert(0, selector("手动选择"));
        model.receive_catalogues(Catalogues {
            nodes: snapshot.nodes,
            rules: snapshot.rules,
            providers: snapshot.providers,
        });

        assert_eq!(model.desk.group, 1);
        let selected = &model.snapshot.nodes.groups[model.desk.group];
        assert_eq!(selected.name, "节点选择");
        assert_eq!(selected.selected.as_deref(), Some("Paris"));
        let refreshed = node_list_id(&selected.name, model.desk.sort, &model.desk.filter);
        region.identify(&refreshed);
        assert_eq!(region.handle().offset().y, px(-84.));
        assert_eq!(refreshed, id);
        Ok(())
    }

    #[test]
    fn node_list_distinguishes_group_sort_and_filter_even_with_delimiters() {
        let id = node_list_id("A", Sort::Default, "B-Default-C");
        for other in [
            node_list_id("A-Default-B", Sort::Default, "C"),
            node_list_id("B", Sort::Default, "B-Default-C"),
            node_list_id("A", Sort::Latency, "B-Default-C"),
            node_list_id("A", Sort::Default, "C"),
        ] {
            assert_ne!(id, other);
        }
    }

    #[test]
    fn group_viewport_clamps_far_end_reveals_and_catalog_shrinks() {
        let width = px(168.);
        let gap = px(8.);
        let stride = width + gap;
        let view = px(992.);

        // Far-end reveal (group 149) asks for unclamped offset 149 * 176 = 26,224,
        // which GPUI clamps to 25,400. Range must cover the entire clamped viewport.
        let (total, first, last) = group_viewport(150, width, gap, view, stride * 149);
        assert_eq!(total, width * 150 + gap * 149);
        assert_eq!(last, 150);
        assert!(stride * first <= total - view);

        // Catalog shrink (150 -> 5) with stale offset 24,000 must clamp back to 0 and render all 5.
        let (small_total, small_first, small_last) =
            group_viewport(5, width, gap, view, px(24_000.));
        assert_eq!(small_total, width * 5 + gap * 4);
        assert_eq!((small_first, small_last), (0, 5));

        // Empty catalog yields zero width and empty slice.
        assert_eq!(
            group_viewport(0, width, gap, view, px(500.)),
            (px(0.), 0, 0)
        );
    }
}
