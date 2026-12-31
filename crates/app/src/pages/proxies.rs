use crate::{
    bridge::{State, catalog::Nodes},
    components::{ActionButton, PageHeader, SegmentedControl, Ui, column, focus_ring, row},
    model::{Action, Key, Page},
    shell::Meridian,
    surface::{self, CONTROL, OVERLAY},
    theme::Palette,
    typography::{body_strong, caption, number},
    workspace::{Sort, Strip, Task, delay},
};
use gpui::{Div, MouseButton, Role, WeakEntity, div, prelude::*, px, uniform_list};
use mihomo_backend::controller::{GroupKind, Proxy, ProxyGroup};

fn groups(ui: &Ui<'_, '_>) -> impl IntoElement {
    let data = &ui.model.snapshot.nodes;
    row()
        .id("groups")
        .w_full()
        .map(|el| {
            ui.scroll
                .groups
                .panel(ui, el, crate::scroll::Axis::Horizontal)
        })
        .flex_none()
        .gap(px(8.))
        .py(px(4.))
        .children(data.groups.iter().enumerate().map(|(i, g)| {
            let selected = ui.model.desk.group == i;
            let action = Action::Desk(Task::Group(i));
            let over = ui.model.value(Key::Hover("group", i));
            let fill = crate::theme::mix(ui.colors.card, ui.colors.control_hover, over);
            ui.button_in("group", i, g.name.clone(), action)
                .aria_selected(selected)
                .flex_col()
                .items_stretch()
                .rounded(px(OVERLAY))
                .bg(ui.colors.subtle_hover.opacity(ui.highlight_in("group", i)))
                .relative()
                .flex_none()
                .w(px(if ui.wide { 166. } else { 121. }))
                .h(ui.fit(65., 57.))
                .justify_center()
                .gap(px(2.))
                .px(px(13.))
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
                        .line_height(px(17.))
                        .text_color(ui.colors.secondary)
                        .child(
                            g.fixed
                                .as_ref()
                                .or(g.selected.as_ref())
                                .cloned()
                                .unwrap_or_else(|| "自动分配".into()),
                        ),
                )
        }))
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
        .my(ui.fit(16., 10.))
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
fn latency(colors: &Palette, p: &Proxy) -> gpui::Rgba {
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
struct Grid {
    colors: &'static Palette,
    view: Option<WeakEntity<Meridian>>,
    data: std::sync::Arc<Nodes>,
    group: usize,
    order: std::sync::Arc<Vec<usize>>,
    columns: usize,
    row_height: f32,
    fade: f32,
    busy: Option<Action>,
    mark: crate::kinetic::Mark,
}
impl Grid {
    fn card(&self, g: &ProxyGroup, i: usize) -> Div {
        let Some(p) = g
            .members
            .get(i)
            .and_then(|name| self.data.entries.get(name))
        else {
            return div().flex_1();
        };
        let active = g.fixed.as_ref().or(g.selected.as_ref()) == Some(&p.name);
        let colors = self.colors;
        let bg = surface::card(colors).when(active, |el| {
            el.border_color(colors.accent).bg(colors.accent.alpha(0.04))
        });
        let weak = self.view.clone();
        let probe = Action::Desk(Task::Single(i));
        let tag = caption(&p.protocol.to_uppercase())
            .text_color(colors.secondary)
            .rounded(px(CONTROL))
            .px(px(6.))
            .py(px(2.))
            .bg(colors.subtle_hover)
            .min_w_0()
            .truncate();
        let test = row()
            .id(("delay", i))
            .h(px(27.))
            .px(px(4.))
            .flex_none()
            .opacity(0.45 + self.fade * 0.55)
            .when_some(weak, |el, view| {
                el.tab_index(0)
                    .role(Role::Button)
                    .aria_label("测试延迟")
                    .cursor_pointer()
                    .hover(|s| s.rounded(px(CONTROL)).bg(colors.subtle_hover))
                    .focus_visible(focus_ring(colors, CONTROL))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        let _ = view.update(cx, |v, cx| v.activate(probe, w, cx));
                    })
            })
            .when_else(
                self.busy == Some(probe),
                |el| el.child(self.mark.indicator()),
                |el| el.child(number(delay(p), 13.).text_color(latency(colors, p))),
            );
        div().flex_1().min_w_0().h_full().child(
            column()
                .id(("node", i))
                .relative()
                .size_full()
                .justify_between()
                .px(px(16.))
                .py(px(10.))
                .child(bg)
                .when_some(self.view.clone(), |el, view| {
                    el.tab_index(0)
                        .role(Role::Button)
                        .aria_label(p.name.clone())
                        .aria_selected(active)
                        .cursor_pointer()
                        .hover(|s| {
                            s.rounded(px(OVERLAY))
                                .bg(colors.subtle_hover.opacity(if active { 0.5 } else { 1. }))
                        })
                        .focus_visible(focus_ring(colors, OVERLAY))
                        .on_click(move |_, w, cx| {
                            let _ = view
                                .update(cx, |v, cx| v.activate(Action::Desk(Task::Pick(i)), w, cx));
                        })
                })
                .child(body_strong(p.name.clone()).min_w_0().truncate())
                .child(row().justify_between().child(tag).child(test)),
        )
    }
    fn line(&self, i: usize) -> Div {
        let mut line = row()
            .w_full()
            .h(px(self.row_height))
            .pb(px(10.))
            .gap(px(10.));
        if let Some(g) = self.data.groups.get(self.group) {
            for col in 0..self.columns {
                line = line.child(
                    self.order
                        .get(i * self.columns + col)
                        .map_or_else(|| div().flex_1(), |&j| self.card(g, j)),
                );
            }
        }
        line
    }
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
        return page.child(crate::components::InfoBar::Information.with_actions(
            ui,
            "暂无线路可用，请刷新策略组",
            ActionButton::Primary.render(ui, "刷新", Action::Desk(Task::Load)),
        ));
    };
    page = page.child(groups(ui)).child(toolbar(ui, g));
    let grid = Grid {
        colors: ui.colors,
        data: data.clone(),
        view: (!ui.inert).then(|| ui.cx.weak_entity()),
        group: m.desk.group,
        order: m.desk.order.clone(),
        columns: if ui.wide { 3 } else { 2 },
        row_height: if ui.short { 78. } else { 84. },
        fade: m.value(Key::Delay),
        busy: m.pending,
        mark: m.mark,
    };
    let rows = grid.order.len().div_ceil(grid.columns);
    let id = node_list_id(&g.name, m.desk.sort, &m.desk.filter);
    ui.scroll.nodes.identify(&id);
    page.child(
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .when_else(
                rows == 0,
                |el| {
                    el.child(
                        div()
                            .mt(px(22.))
                            .text_color(ui.colors.secondary)
                            .child("没有匹配的线路，请尝试其他名称或协议。"),
                    )
                },
                |el| {
                    el.child(
                        uniform_list(id, rows, move |range, _, _| {
                            range.map(|i| grid.line(i)).collect()
                        })
                        .size_full()
                        .map(|list| ui.scroll.nodes.list(ui, list)),
                    )
                },
            ),
    )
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
                    .mr(px(-10.)),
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
}
