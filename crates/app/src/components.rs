use crate::{
    model::{Action, AppModel, Group, Key, Page, RowTarget, Setting},
    shell::Clearway,
    surface::{self, CONTROL},
    theme::{Palette, mix},
    typography::{caption, label, medium, number, title},
};
use gpui::{
    Bounds, BoxShadow, Context, Div, MouseButton, Role, Stateful, canvas, div, fill, point,
    prelude::*, px, relative, size,
};

pub(crate) fn focus_ring(
    p: &Palette,
    radius: f32,
) -> impl FnOnce(gpui::StyleRefinement) -> gpui::StyleRefinement {
    let (outer, inner) = (p.primary, p.flyout);
    move |style| {
        let ring = |color, width| BoxShadow::new(px(0.), px(0.), color).spread_radius(px(width));
        style
            .rounded(px(radius))
            .shadow(vec![ring(outer.into(), 3.), ring(inner.into(), 1.)])
    }
}

pub(crate) fn row() -> Div {
    div().flex().items_center()
}
pub(crate) fn column() -> Div {
    div().flex().flex_col()
}
pub(crate) fn badge(ui: &Ui<'_, '_>, text: impl Into<gpui::SharedString>) -> Div {
    div()
        .rounded(px(CONTROL))
        .px(px(8.))
        .h(px(20.))
        .flex()
        .items_center()
        .flex_none()
        .text_size(px(12.))
        .line_height(px(16.))
        .bg(ui.colors.subtle_hover)
        .text_color(ui.colors.secondary)
        .child(text.into())
}

pub(crate) fn divider(ui: &Ui<'_, '_>) -> Div {
    div().h(px(1.)).w_full().flex_none().bg(ui.colors.divider)
}

pub(crate) fn progress(ui: &Ui<'_, '_>, fraction: f32, color: gpui::Rgba) -> Div {
    row()
        .relative()
        .w_full()
        .h(px(3.))
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(1.))
                .w_full()
                .h(px(1.))
                .bg(ui.colors.strong),
        )
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(relative(fraction.clamp(0., 1.)))
                .bg(color),
        )
}

pub(crate) struct Ui<'a, 'b> {
    pub(crate) colors: &'static Palette,
    pub(crate) fields: &'a crate::fields::Fields,
    pub(crate) scroll: &'a crate::scroll::Scrolls,
    pub(crate) pipeline: &'a crate::shell::Pipeline,
    pub(crate) model: &'a AppModel,
    pub(crate) cx: &'a Context<'b, Clearway>,
    pub(crate) inert: bool,
    pub(crate) short: bool,
    pub(crate) wide: bool,
}

impl Ui<'_, '_> {
    pub(crate) fn fit(&self, standard: f32, compact: f32) -> gpui::Pixels {
        px(if self.short { compact } else { standard })
    }

    pub(crate) fn selection_fill(&self, id: &'static str, selected: bool) -> gpui::Rgba {
        let p = self.colors;
        let over = self.model.value(Key::Hover(id, usize::MAX));
        let press = self.model.value(Key::Press(id, usize::MAX));
        let plate = if selected {
            p.subtle_hover
        } else {
            p.subtle_hover.opacity(over)
        };
        mix(plate, p.subtle_pressed, press)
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
        label: impl Into<gpui::SharedString>,
        action: Action,
    ) -> Stateful<Div> {
        let control = row().id((id, scope)).justify_center();
        if self.inert {
            return control;
        }
        let generation = self.model.interaction_generation;
        self.bind_feedback(control, [Key::Hover(id, scope), Key::Press(id, scope)])
            .tab_index(0)
            .role(Role::Button)
            .aria_label(label)
            .accessibility_id(id)
            .focus_visible(focus_ring(self.colors, CONTROL))
            .cursor_pointer()
            .on_click(self.cx.listener(move |this, _, window, cx| {
                if this.model.interaction_generation == generation {
                    this.activate(action, window, cx);
                }
            }))
    }

    pub(crate) fn row_fill(&self, target: RowTarget) -> gpui::Rgba {
        let p = self.colors;
        let over = self.model.value(Key::RowHover(target));
        let press = self.model.value(Key::RowPress(target));
        mix(p.subtle_hover.opacity(over), p.subtle_pressed, press)
    }

    pub(crate) fn row_button(
        &self,
        control: Stateful<Div>,
        target: RowTarget,
        label: impl Into<gpui::SharedString>,
        click: impl Fn(&mut Clearway, &mut gpui::Window, &mut Context<Clearway>) + 'static,
    ) -> Stateful<Div> {
        if self.inert {
            return control;
        }
        let generation = self.model.interaction_generation;
        let color = self.colors.primary;
        self.bind_feedback(control, [Key::RowHover(target), Key::RowPress(target)])
            .tab_index(0)
            .role(Role::Button)
            .aria_label(label)
            .cursor_pointer()
            .rounded(px(CONTROL))
            // Keep the focus stroke entirely inside the virtual list's content mask.
            .focus_visible(move |style| {
                style.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), color.into())
                        .spread_radius(px(2.))
                        .inset(),
                ])
            })
            .on_click(self.cx.listener(move |this, _, window, cx| {
                if this.model.interaction_generation == generation
                    && this.model.current_target(Key::RowHover(target))
                {
                    click(this, window, cx);
                }
            }))
    }

    fn bind_feedback(&self, el: Stateful<Div>, keys: [Key; 2]) -> Stateful<Div> {
        let [hover, press] = keys;
        let generation = self.model.interaction_generation;
        let update = move |this: &mut Clearway, key, on, cx: &mut Context<Clearway>| {
            let model = &mut this.model;
            if model.interaction_generation != generation || !model.current_target(key) {
                return;
            }
            let now = cx.background_executor().now();
            let mut changed = model.feedback(key, on, now);
            if key == hover && !on {
                changed |= model.feedback(press, false, now);
            }
            if changed {
                cx.notify();
            }
        };
        let release = move |this: &mut Clearway,
                            event: &gpui::MouseUpEvent,
                            _: &mut gpui::Window,
                            cx: &mut Context<Clearway>| {
            if event.button == MouseButton::Left {
                update(this, press, false, cx);
            }
        };
        el.when(keys.iter().any(|&k| self.model.has_feedback(k)), |el| {
            let mark = self
                .cx
                .processor(move |this, (), _, _| this.model.mark_feedback(keys));
            el.child(
                canvas(
                    move |bounds, window, cx| {
                        if bounds.intersects(&window.content_mask().bounds) {
                            mark((), window, cx);
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        })
        .on_hover(
            self.cx
                .listener(move |this, over: &bool, _, cx| update(this, hover, *over, cx)),
        )
        .on_mouse_down(
            MouseButton::Left,
            self.cx.listener(move |this, _, _, cx| {
                update(this, press, true, cx);
                if matches!(press, Key::RowPress(RowTarget::Delay(_))) {
                    cx.stop_propagation();
                }
            }),
        )
        // A nested click can stop bubbling. Release before GPUI dispatches it.
        .capture_any_mouse_up(self.cx.listener(release))
        .on_mouse_up_out(MouseButton::Left, self.cx.listener(release))
    }
}

pub(crate) fn empty_state(
    ui: &Ui<'_, '_>,
    title: &'static str,
    detail: Option<&'static str>,
    action: Option<Div>,
) -> Div {
    column()
        .min_h_0()
        .flex_1()
        .items_center()
        .justify_center()
        .px(ui.fit(24., 16.))
        .text_center()
        .text_color(ui.colors.secondary)
        .child(
            div()
                .max_w(px(360.))
                .font(medium())
                .text_size(px(14.))
                .line_height(px(20.))
                .child(title),
        )
        .when_some(detail, |el, text| {
            el.child(
                div()
                    .mt(px(4.))
                    .max_w(px(360.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .child(text),
            )
        })
        .when_some(action, |el, button| el.child(button.mt(px(12.))))
}

pub(crate) struct Card;
impl Card {
    pub(crate) const ROW_INSET: f32 = 20.;

    pub(crate) fn panel(ui: &Ui<'_, '_>) -> Div {
        column()
            .relative()
            .flex_none()
            .w_full()
            .child(surface::card(ui.colors))
    }
}

pub(crate) struct SettingsCard;
impl SettingsCard {
    pub(crate) fn stack(ui: &Ui<'_, '_>, rows: impl IntoIterator<Item = Div>) -> Div {
        column()
            .flex_none()
            .gap(px(4.))
            .children(rows.into_iter().map(|row| Card::panel(ui).child(row)))
    }

    pub(crate) fn section(title: &'static str, cards: Div) -> Div {
        column()
            .flex_none()
            .gap(px(8.))
            .child(crate::typography::body_strong(title))
            .child(cards)
    }
}

pub(crate) struct SettingsExpander;
impl SettingsExpander {
    pub(crate) fn header(
        ui: &Ui<'_, '_>,
        title: &'static str,
        detail: String,
        expanded: bool,
        action: Action,
    ) -> Div {
        let control = ui
            .button(title, title, action)
            .aria_expanded(expanded)
            .rounded(px(CONTROL))
            .bg(ui.colors.subtle_hover.opacity(ui.highlight(title)))
            .child(field(ui, title, detail, crate::icons::chevron(expanded)).w_full());
        div().child(control)
    }

    pub(crate) fn render(
        ui: &Ui<'_, '_>,
        header: Div,
        children: impl IntoIterator<Item = Div>,
    ) -> Div {
        let mut nested = column()
            .flex_none()
            .bg(ui.colors.subtle_pressed)
            .rounded_b(px(surface::OVERLAY))
            .border_t_1()
            .border_color(ui.colors.divider)
            .pl(px(24.));
        for (i, child) in children.into_iter().enumerate() {
            if i > 0 {
                nested = nested.child(divider(ui).mx(px(Card::ROW_INSET)).w_auto());
            }
            nested = nested.child(child);
        }
        column().flex_none().child(header).child(nested)
    }
}

pub(crate) fn close_button(
    ui: &Ui<'_, '_>,
    id: &'static str,
    scope: usize,
    label: &'static str,
    action: Action,
) -> Stateful<Div> {
    let p = ui.colors;
    let over = ui.model.value(Key::Hover(id, scope));
    let press = ui.model.value(Key::Press(id, scope));
    ui.button_in(id, scope, label, action)
        .size(px(32.))
        .flex_none()
        .rounded(px(CONTROL))
        .text_color(mix(p.secondary, p.primary, over))
        .bg(mix(p.subtle_hover.opacity(over), p.subtle_pressed, press))
        .child(crate::icons::close())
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
            .gap(ui.fit(8., 4.))
            .mb(ui.fit(20., 12.))
            .child(
                row()
                    .justify_between()
                    .debug_selector(|| "page-heading".into())
                    .child(title(page.title()))
                    .child(actions),
            )
            .when(page != Page::Pipeline || !ui.short, |el| {
                el.child(
                    div()
                        .text_color(ui.colors.secondary)
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .child(description),
                )
            })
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
        .min_h(ui.fit(72., 64.))
        .px(px(Card::ROW_INSET))
        .gap(px(12.))
        .child(
            column()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(label(title))
                .child(
                    div()
                        .text_color(ui.colors.secondary)
                        .text_size(px(12.))
                        .line_height(px(16.))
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
        let switch = Self::control(ui, setting, title, detail.clone());
        field(ui, title, detail, switch)
    }

    pub(crate) fn control(
        ui: &Ui<'_, '_>,
        setting: Setting,
        title: &'static str,
        detail: impl Into<gpui::SharedString>,
    ) -> Stateful<Div> {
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
        let track = Self::track(ui, t, id, usize::MAX);
        ui.button(id, title, action)
            .role(Role::Switch)
            .aria_toggled(enabled.into())
            .aria_description(detail.into())
            .w(px(48.))
            .h(px(32.))
            .flex_none()
            .child(track)
    }
    pub(crate) fn track(
        ui: &Ui<'_, '_>,
        t: f32,
        id: &'static str,
        scope: usize,
    ) -> gpui::Canvas<()> {
        let p = ui.colors;
        let over = ui.model.value(Key::Hover(id, scope));
        let press = ui.model.value(Key::Press(id, scope));
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let off = p.strong.alpha(0.06 * over + 0.035 * press);
                let on = p.accent_fill(over, press);
                window.paint_quad(
                    fill(bounds, mix(off, on, t))
                        .corner_radii(px(10.))
                        .border_widths(px(1.))
                        .border_color(p.strong.opacity(1. - t)),
                );
                let radius = 6. + over;
                let half_width = radius + 1.5 * press;
                let thumb = Bounds::new(
                    bounds.origin + point(px(10. + 20. * t - half_width), px(10. - radius)),
                    size(px(2. * half_width), px(2. * radius)),
                );
                window.paint_quad(
                    fill(thumb, mix(p.secondary, p.on_accent, t)).corner_radii(px(radius)),
                );
            },
        )
        .w(px(40.))
        .h(px(20.))
        .flex_none()
    }
}

pub(crate) struct SegmentedControl;
impl SegmentedControl {
    pub(crate) fn render(ui: &Ui<'_, '_>, g: Group) -> Div {
        let cell = if g == Group::Log { 48. } else { 60. };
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
        let p = ui.colors;
        let pressed = titles
            .get(current)
            .map_or(0., |title| ui.model.value(Key::Press(title, usize::MAX)));
        // Keep the track stroke and hover plates out of layout. The pill covers
        // the plates while crossing cells, and the full 32px cells own input.
        let hover = row()
            .absolute()
            .inset_0()
            .children(titles.iter().enumerate().map(|(i, &title)| {
                div().relative().w(px(cell)).h_full().child(
                    div()
                        .absolute()
                        .inset(px(2.))
                        .rounded(px(CONTROL))
                        .when(i != current, |plate| {
                            plate.bg(p.subtle_hover.opacity(ui.highlight(title)))
                        }),
                )
            }));
        row()
            .relative()
            .flex_none()
            .h(px(32.))
            .child(surface::segment_track(p))
            .child(hover)
            .child(surface::segment_pill(p, x, cell, pressed))
            .children(titles.iter().enumerate().map(|(i, &title)| {
                let selected = i == current;
                ui.button(title, title, action(i))
                    // GPUI focuses buttons on mouse-down, before the shell can
                    // ignore a click on the already selected import source.
                    .when(
                        selected && key == Key::Strip(crate::workspace::Strip::ImportSource),
                        |el| el.on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default()),
                    )
                    .role(Role::RadioButton)
                    .aria_toggled(selected.into())
                    .font(if selected {
                        crate::typography::semibold()
                    } else {
                        medium()
                    })
                    .w(px(cell))
                    .h_full()
                    .rounded(px(CONTROL))
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .whitespace_nowrap()
                    .text_color(if selected { p.primary } else { p.secondary })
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
    /// Align the text of a borderless end action without moving its hit box past the page.
    pub(crate) fn trailing(button: Stateful<Div>) -> Stateful<Div> {
        button.pr_0().justify_end()
    }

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
        self.button(ui, scope, title, action, true)
    }

    pub(crate) fn enabled(
        self,
        ui: &Ui<'_, '_>,
        title: &'static str,
        action: Action,
        enabled: bool,
    ) -> Stateful<Div> {
        self.button(ui, usize::MAX, title, action, enabled)
    }

    fn button(
        self,
        ui: &Ui<'_, '_>,
        scope: usize,
        title: &'static str,
        action: Action,
        enabled: bool,
    ) -> Stateful<Div> {
        let p = ui.colors;
        let over = ui.model.value(Key::Hover(title, scope));
        let press = ui.model.value(Key::Press(title, scope));
        let state = |normal, hover, pressed| mix(mix(normal, hover, over), pressed, press);
        let (surface, color) = match self {
            Self::Primary => {
                let (fill, text) = p.primary_button(over, press);
                (surface::control(p, fill, true, press), text)
            }
            Self::Secondary => (
                surface::control(
                    p,
                    state(p.control, p.control_hover, p.control_pressed),
                    false,
                    press,
                ),
                mix(p.primary, p.secondary, press),
            ),
            Self::Ghost => (
                div().absolute().inset_0().rounded(px(CONTROL)).bg(state(
                    p.subtle_hover.alpha(0.),
                    p.subtle_hover,
                    p.subtle_pressed,
                )),
                mix(p.primary, p.secondary, press),
            ),
            Self::Destructive => (
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(CONTROL))
                    .bg(p.critical.alpha(0.08 * over + 0.06 * press)),
                p.critical,
            ),
        };
        let button = if enabled {
            ui.button_in(title, scope, title, action).child(surface)
        } else {
            row()
                .id((title, scope))
                .role(Role::Button)
                .aria_label(title)
                .justify_center()
                .rounded(px(CONTROL))
                .when(matches!(self, Self::Primary | Self::Secondary), |el| {
                    el.bg(p.subtle_hover)
                })
        };
        button
            .relative()
            .h(px(32.))
            .when_else(
                matches!(self, Self::Primary | Self::Secondary),
                |el| el.min_w(px(80.)).px(px(12.)),
                |el| el.px(px(8.)),
            )
            .flex_none()
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(if enabled { color } else { p.disabled })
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
        let p = ui.colors;
        let over = ui.model.value(Key::Hover("endpoint", usize::MAX));
        let press = ui.model.value(Key::Press("endpoint", usize::MAX));
        let copied =
            ui.model.copy != crate::motion::Countdown::Off || ui.model.notice == Some("已复制");
        let text = if copied {
            "已复制".to_owned()
        } else {
            endpoint.unwrap_or_else(|| "未连接".to_owned())
        };
        ui.button("endpoint", label, Action::Endpoint)
            .relative()
            .px(px(12.))
            .h(px(28.))
            .min_w(px(if available { 124. } else { 72. }))
            .child(surface::control(
                p,
                if copied {
                    p.success_bg
                } else {
                    mix(p.control, p.control_hover, over)
                },
                false,
                press,
            ))
            .child(number(text, 12.).text_color(if copied { p.success } else { p.primary }))
    }
}

pub(crate) fn caption_label(ui: &Ui<'_, '_>, label: &str) -> Div {
    caption(label).text_color(ui.colors.secondary)
}

pub(crate) enum InfoBar {
    Information,
    Caution,
    Critical,
}

impl InfoBar {
    pub(crate) fn with_actions(
        self,
        ui: &Ui<'_, '_>,
        message: impl Into<gpui::SharedString>,
        actions: impl IntoElement,
    ) -> Div {
        self.render(ui, message).py(px(8.)).child(actions)
    }

    pub(crate) fn render(self, ui: &Ui<'_, '_>, message: impl Into<gpui::SharedString>) -> Div {
        let p = ui.colors;
        let (bg, icon) = match self {
            Self::Information => (p.attention_bg, p.accent),
            Self::Caution => (p.caution_bg, p.caution),
            Self::Critical => (p.critical_bg, p.critical),
        };
        row()
            .gap(px(12.))
            .px(px(12.))
            .py(px(8.))
            .flex_none()
            .rounded(px(CONTROL))
            .border_1()
            .border_color(p.card_stroke)
            .bg(bg)
            .child(
                row()
                    .size(px(16.))
                    .rounded_full()
                    .justify_center()
                    .flex_none()
                    .bg(icon)
                    .text_color(p.on_accent)
                    .child(crate::icons::status(self)),
            )
            .child(label(message).text_color(p.primary).min_w_0().flex_1())
    }
}
