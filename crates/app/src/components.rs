use crate::{
    model::{Action, AppModel, Group, Key, Page, Setting},
    shell::Meridian,
    squircle::Surface,
    theme::{CONTROL, GRAPHITE, INK, LINE, MUTED, RED, WHITE, mix},
    typography::{caption, display, label, medium, number},
};
use gpui::{
    Bounds, BoxShadow, Context, Corners, Div, MouseButton, Role, Stateful, canvas, div, fill,
    point, prelude::*, px, rgb, rgba, size,
};

pub(crate) fn focus_ring(
    radius: f32,
) -> impl FnOnce(gpui::StyleRefinement) -> gpui::StyleRefinement {
    move |style| {
        style.rounded(px(radius)).shadow(vec![
            BoxShadow::new(px(0.), px(0.), rgb(INK).alpha(0.36).into()).spread_radius(px(1.5)),
        ])
    }
}

pub(crate) fn row() -> Div {
    div().flex().items_center()
}
pub(crate) fn column() -> Div {
    div().flex().flex_col()
}
pub(crate) fn badge(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .rounded_full()
        .px(px(10.))
        .py(px(2.))
        .flex_none()
        .text_size(px(12.))
        .line_height(px(17.))
        .bg(rgb(INK).alpha(0.06))
        .text_color(rgb(INK))
        .child(text.into())
}

pub(crate) fn divider() -> Div {
    div().h(px(1.)).w_full().flex_none().bg(rgba(LINE))
}

pub(crate) struct Ui<'a, 'b> {
    pub(crate) fields: &'a crate::fields::Fields,
    pub(crate) scroll: &'a crate::scroll::Scrolls,
    pub(crate) model: &'a AppModel,
    pub(crate) cx: &'a Context<'b, Meridian>,
    pub(crate) inert: bool,
    pub(crate) short: bool,
    pub(crate) wide: bool,
}

impl Ui<'_, '_> {
    pub(crate) fn fit(&self, standard: f32, compact: f32) -> gpui::Pixels {
        px(if self.short { compact } else { standard })
    }

    pub(crate) fn highlight(&self, id: &'static str) -> f32 {
        self.highlight_in(id, usize::MAX)
    }

    pub(crate) fn highlight_in(&self, id: &'static str, scope: usize) -> f32 {
        0.45 * self.model.value(Key::Hover(id, scope))
            + 0.55 * self.model.value(Key::Press(id, scope))
    }

    pub(crate) fn button(
        &self,
        id: &'static str,
        label: &'static str,
        action: Action,
    ) -> Stateful<Div> {
        self.button_in(id, usize::MAX, label, action)
    }

    pub(crate) fn button_in(
        &self,
        id: &'static str,
        scope: usize,
        label: &'static str,
        action: Action,
    ) -> Stateful<Div> {
        let control = row().id((id, scope)).justify_center();
        if self.inert {
            return control;
        }
        let cx = self.cx;
        control
            .tab_index(0)
            .role(Role::Button)
            .aria_label(label)
            .accessibility_id(id)
            .focus_visible(focus_ring(9.))
            .cursor_pointer()
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                this.model.feedback(Key::Hover(id, scope), *over);
                if !over {
                    this.model.feedback(Key::Press(id, scope), false);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.model.feedback(Key::Press(id, scope), true);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.model.feedback(Key::Press(id, scope), false);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.activate(action, window, cx)))
    }
}

pub(crate) struct GlassCard;
impl GlassCard {
    const ROW_INSET: f32 = 23.;

    pub(crate) fn panel() -> Div {
        column()
            .relative()
            .flex_none()
            .w_full()
            .child(Surface::glass(0.32).layer(18.))
    }

    pub(crate) fn group(rows: impl IntoIterator<Item = Div>) -> Div {
        let mut card = Self::panel();
        for (i, item) in rows.into_iter().enumerate() {
            if i > 0 {
                card = card.child(div().mx(px(Self::ROW_INSET)).child(divider()));
            }
            card = card.child(item);
        }
        card
    }
}

pub(crate) struct PageHeader;
impl PageHeader {
    pub(crate) fn render(ui: &Ui<'_, '_>, page: Page, description: &'static str) -> Div {
        Self::with_actions(ui, page, description, div())
    }

    pub(crate) fn with_actions(
        ui: &Ui<'_, '_>,
        page: Page,
        description: impl IntoElement,
        actions: Div,
    ) -> Div {
        column()
            .flex_none()
            .gap(ui.fit(6., 4.))
            .mb(ui.fit(21., 12.))
            .child(
                row()
                    .justify_between()
                    .child(display(page.title(), if ui.short { 26. } else { 28. }))
                    .child(actions),
            )
            .child(
                div()
                    .text_color(rgb(GRAPHITE))
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .child(description),
            )
            .child(div().mt(ui.fit(13., 5.)).child(divider()))
    }
}

pub(crate) fn field(
    ui: &Ui<'_, '_>,
    title: &'static str,
    detail: impl Into<gpui::SharedString>,
    control: impl IntoElement,
) -> Div {
    row()
        .justify_between()
        .min_h(ui.fit(78., 64.))
        .px(px(GlassCard::ROW_INSET))
        .gap(px(12.))
        .child(
            column()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(label(title))
                .child(
                    div()
                        .text_color(rgb(MUTED))
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .truncate()
                        .child(detail.into()),
                ),
        )
        .child(control)
}

pub(crate) struct ToggleSwitch;
impl ToggleSwitch {
    pub(crate) fn render(
        ui: &Ui<'_, '_>,
        setting: Setting,
        title: &'static str,
        detail: impl Into<gpui::SharedString>,
    ) -> Div {
        let detail = detail.into();
        let action = Action::Toggle(setting);
        let enabled = ui.model.enabled(setting);
        let t = ui.model.switch_value(setting, enabled);
        let id = match setting {
            Setting::Sniffer(option) => match option {
                crate::bridge::Sniff::Enable => "sniff",
                crate::bridge::Sniff::Destination => "destination",
                crate::bridge::Sniff::Mapping => "mapping",
                crate::bridge::Sniff::PureIp => "pure-ip",
            },
            Setting::Mica => "mica",
            Setting::Motion => "motion",
            Setting::Proxy => "proxy",
            Setting::Tun => "tun",
            Setting::Lan => "lan",
            Setting::Ipv6 => "ipv6",
            Setting::AutoRoute => "auto",
            Setting::StrictRoute => "strict",
            Setting::Autostart => "startup",
            Setting::Uwp(_) => "app",
        };
        let hover = ui.highlight(id);
        let track = Self::track(t, hover);
        let switch = ui
            .button(id, title, action)
            .role(Role::Switch)
            .aria_toggled(enabled.into())
            .aria_description(detail.clone())
            .w(px(51.))
            .h(px(38.))
            .flex_none()
            .child(track);
        field(ui, title, detail, switch)
    }
    pub(crate) fn track(t: f32, hover: f32) -> gpui::Canvas<()> {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let color = mix(crate::theme::SWITCH_OFF, INK, t)
                    .blend(rgb(INK).alpha(hover * 0.13 * (1. - t)))
                    .blend(rgb(WHITE).alpha(hover * 0.13 * t));
                window.paint_quad(fill(bounds, color).corner_radii(px(14.)));
                let thumb = Bounds::new(
                    bounds.origin + point(px(3. + 19. * t), px(3.)),
                    size(px(22.), px(22.)),
                );
                window.paint_drop_shadows(
                    thumb,
                    Corners::all(px(11.)),
                    &[
                        BoxShadow::new(px(0.), px(1.), rgba(crate::theme::THUMB_SHADOW).into())
                            .blur_radius(px(2.5)),
                    ],
                );
                window.paint_quad(fill(thumb, rgb(WHITE)).corner_radii(px(11.)));
            },
        )
        .w(px(47.))
        .h(px(28.))
    }
}
pub(crate) struct SegmentedControl;
impl SegmentedControl {
    pub(crate) fn render(ui: &Ui<'_, '_>, g: Group) -> Div {
        let cell = if g == Group::Log { 48. } else { 58. };
        Self::buttons(
            ui,
            g.labels(),
            cell,
            Key::Segment(g),
            g.index(&ui.model.snapshot),
            |i| Action::Select(g, i),
        )
    }
    pub(crate) fn strip(ui: &Ui<'_, '_>, s: crate::workspace::Strip) -> Div {
        let (titles, cell) = s.options();
        Self::buttons(
            ui,
            titles,
            cell,
            Key::Strip(s),
            ui.model.desk.selected(s),
            |i| Action::Desk(crate::workspace::Task::Strip(s, i)),
        )
    }
    pub(crate) fn buttons(
        ui: &Ui<'_, '_>,
        titles: &'static [&'static str],
        cell: f32,
        key: Key,
        current: usize,
        action: impl Fn(usize) -> Action,
    ) -> Div {
        let x = ui.model.value(key) * cell;
        let last = crate::model::index(titles.len().saturating_sub(1)) * cell;
        let stretch = (ui.model.stretch(key) * cell).min(x).min(last - x).max(0.);
        row()
            .relative()
            .flex_none()
            .h(px(36.))
            .p(px(3.))
            .child(
                Surface {
                    edge: rgba(LINE),
                    ..Surface::flat(rgba(CONTROL))
                }
                .layer(11.),
            )
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(x + 3. - stretch))
                    .h(px(30.))
                    .w(px(cell + 2. * stretch))
                    .child(Surface::glass(0.85).layer(9.)),
            )
            .children(titles.iter().enumerate().map(|(i, &title)| {
                let selected = i == current;
                ui.button(title, title, action(i))
                    .role(Role::RadioButton)
                    .aria_toggled(selected.into())
                    .font(medium())
                    .w(px(cell))
                    .h(px(30.))
                    .text_size(px(13.))
                    .text_color(if selected {
                        rgb(INK)
                    } else {
                        mix(GRAPHITE, INK, ui.highlight(title))
                    })
                    .child(title)
            }))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ActionButton {
    Primary,
    Secondary,
    Ghost,
    Destructive,
}
impl ActionButton {
    pub(crate) fn render(
        self,
        ui: &Ui<'_, '_>,
        title: &'static str,
        action: Action,
    ) -> Stateful<Div> {
        self.render_in(ui, usize::MAX, title, action)
    }

    pub(crate) fn render_in(
        self,
        ui: &Ui<'_, '_>,
        scope: usize,
        title: &'static str,
        action: Action,
    ) -> Stateful<Div> {
        let hover = ui.highlight_in(title, scope);
        let (surface, color) = match self {
            Self::Primary => (
                Surface {
                    elevation: 0.5,
                    ..Surface::flat(mix(
                        INK,
                        crate::theme::PRIMARY_HOVER,
                        (hover / 0.45).min(1.),
                    ))
                },
                WHITE,
            ),
            Self::Secondary => (
                Surface {
                    fill: mix(WHITE, crate::theme::SECONDARY_HOVER, (hover / 0.45).min(1.)).into(),
                    ..Surface::glass(0.38)
                },
                GRAPHITE,
            ),
            Self::Ghost => (Surface::flat(rgb(INK).alpha(hover * 0.12)), INK),
            Self::Destructive => (
                Surface {
                    edge: rgb(RED).alpha(0.16),
                    ..Surface::flat(rgb(RED).alpha(0.035 + hover * 0.12))
                },
                RED,
            ),
        };
        ui.button_in(title, scope, title, action)
            .relative()
            .h(px(35.))
            .min_w(px(88.))
            .px(px(16.))
            .flex_none()
            .child(surface.layer(10.))
            .font(medium())
            .text_size(px(13.))
            .text_color(rgb(color))
            .child(title)
    }
}

pub(crate) struct StatusPill;
impl StatusPill {
    pub(crate) fn render(ui: &Ui<'_, '_>) -> Stateful<Div> {
        let endpoint = ui.model.snapshot.endpoint();
        let available = endpoint.is_some();
        let label = if available {
            "复制代理地址"
        } else {
            "刷新连接状态"
        };
        let hover = ui.highlight("endpoint");
        let text = if ui.model.notice == Some("已复制") {
            "已复制".to_owned()
        } else {
            endpoint.unwrap_or_else(|| "未连接".to_owned())
        };
        ui.button("endpoint", label, Action::Endpoint)
            .relative()
            .gap(px(8.))
            .px(px(12.))
            .h(px(28.))
            .min_w(px(if available { 148. } else { 96. }))
            .child(
                Surface {
                    edge: rgb(INK).alpha(0.08 + hover * 0.1),
                    ..Surface::glass(0.28 + hover)
                }
                .layer(10.),
            )
            .child(ui.model.mark.indicator())
            .child(number(text, 13.).text_color(rgb(GRAPHITE)))
    }
}

pub(crate) fn section(label: &str) -> Div {
    caption(label).text_color(rgb(GRAPHITE))
}
