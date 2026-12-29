use crate::{
    bridge::{State, catalog::Nodes},
    components::{
        ActionButton, GlassCard, PageHeader, SegmentedControl, Ui, column, focus_ring, row,
    },
    model::{Action, Key, Page},
    shell::Meridian,
    squircle::Surface,
    theme::{GRAPHITE, INK, MUTED, RED},
    typography::{caption, number},
    workspace::{Strip, Task, delay},
};
use gpui::{Div, MouseButton, Role, WeakEntity, div, prelude::*, px, rgb, rgba, uniform_list};
use mihomo_backend::controller::{GroupKind, Proxy, ProxyGroup};

fn hover_edge(radius: f32) -> impl FnOnce(gpui::StyleRefinement) -> gpui::StyleRefinement {
    move |style| {
        style.rounded(px(radius)).shadow(vec![
            gpui::BoxShadow::new(px(0.), px(0.), rgb(INK).alpha(0.16).into()).spread_radius(px(1.)),
        ])
    }
}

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
            column()
                .id(("group", i))
                .relative()
                .flex_none()
                .w(px(if ui.wide { 166. } else { 121. }))
                .h(ui.fit(65., 57.))
                .justify_center()
                .gap(px(2.))
                .px(px(13.))
                .child(
                    if selected {
                        Surface::glass(0.65)
                    } else {
                        Surface::flat(rgba(crate::theme::CONTROL))
                    }
                    .layer(14.),
                )
                .when(!ui.inert, |el| {
                    el.tab_index(0)
                        .role(Role::Button)
                        .aria_label(g.name.clone())
                        .hover(hover_edge(14.))
                        .focus_visible(focus_ring(14.))
                        .cursor_pointer()
                        .on_click(
                            ui.cx
                                .listener(move |view, _, w, cx| view.activate(action, w, cx)),
                        )
                })
                .child(
                    div()
                        .truncate()
                        .text_color(rgb(if selected { INK } else { GRAPHITE }))
                        .child(g.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(rgb(MUTED))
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
                .h(px(35.))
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
fn latency(p: &Proxy) -> u32 {
    if p.alive {
        match p.delay_ms.map(std::num::NonZeroU32::get) {
            None => MUTED,
            Some(1..=99) => crate::theme::GREEN,
            Some(_) => GRAPHITE,
        }
    } else {
        RED
    }
}
struct Grid {
    view: Option<WeakEntity<Meridian>>,
    data: std::sync::Arc<Nodes>,
    group: usize,
    order: std::sync::Arc<Vec<usize>>,
    columns: usize,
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
        let bg = if active {
            Surface {
                edge: rgb(INK).alpha(0.54),
                ..Surface::glass(0.2)
            }
        } else {
            Surface::glass(0.25)
        };
        let weak = self.view.clone();
        let probe = Action::Desk(Task::Single(i));
        let tag = caption(&p.protocol.to_uppercase())
            .text_color(rgb(MUTED))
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
                    .hover(|s| s.rounded(px(8.)).bg(rgb(INK).alpha(0.06)))
                    .focus_visible(focus_ring(8.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        let _ = view.update(cx, |v, cx| v.activate(probe, w, cx));
                    })
            })
            .when_else(
                self.busy == Some(probe),
                |el| el.child(self.mark.indicator()),
                |el| el.child(number(delay(p), 13.).text_color(rgb(latency(p)))),
            );
        div().flex_1().min_w_0().child(
            column()
                .id(("node", i))
                .relative()
                .size_full()
                .justify_between()
                .px(px(16.))
                .py(px(11.))
                .child(bg.layer(16.))
                .when_some(self.view.clone(), |el, view| {
                    el.tab_index(0)
                        .role(Role::Button)
                        .aria_label(p.name.clone())
                        .cursor_pointer()
                        .hover(hover_edge(16.))
                        .focus_visible(focus_ring(16.))
                        .on_click(move |_, w, cx| {
                            let _ = view
                                .update(cx, |v, cx| v.activate(Action::Desk(Task::Pick(i)), w, cx));
                        })
                })
                .child(
                    row()
                        .gap(px(7.))
                        .when(active, |el| {
                            el.child(div().size(px(6.)).flex_none().rounded_full().bg(rgb(INK)))
                                .text_color(rgb(INK))
                        })
                        .child(div().flex_1().min_w_0().truncate().child(p.name.clone())),
                )
                .child(row().justify_between().child(tag).child(test)),
        )
    }
    fn line(&self, i: usize) -> Div {
        let mut line = row().w_full().h(px(96.)).pb(px(12.)).gap(px(12.));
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
    let running = s.state == State::Running;
    let Some(g) = data.groups.get(m.desk.group).filter(|_| running) else {
        let start = matches!(s.state, State::Stopped | State::Failed);
        return page.child(
            GlassCard::panel()
                .p(px(26.))
                .gap(px(18.))
                .child(if running {
                    "暂无线路可用，请刷新策略组"
                } else {
                    s.state.title()
                })
                .child(row().child(ActionButton::Primary.render(
                    ui,
                    if start { "启动内核" } else { "刷新" },
                    if start {
                        Action::Start
                    } else {
                        Action::Desk(Task::Load)
                    },
                ))),
        );
    };
    page = page.child(groups(ui)).child(toolbar(ui, g));
    let grid = Grid {
        data: data.clone(),
        view: (!ui.inert).then(|| ui.cx.weak_entity()),
        group: m.desk.group,
        order: m.desk.order.clone(),
        columns: if ui.wide { 3 } else { 2 },
        fade: m.value(Key::Delay),
        busy: m.pending,
        mark: m.mark,
    };
    let rows = grid.order.len().div_ceil(grid.columns);
    let id = gpui::SharedString::from(format!(
        "nodes-{}-{:?}-{}",
        grid.group, m.desk.sort, m.desk.filter
    ));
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
                            .text_color(rgb(GRAPHITE))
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
            .flex_none()
            .justify_between()
            .text_color(rgb(MUTED))
            .child(number(
                format!("{} / {} 条线路", m.desk.order.len(), g.members.len()),
                12.,
            ))
            .child(ActionButton::Ghost.render(ui, "刷新线路", Action::Desk(Task::Load))),
    )
}
