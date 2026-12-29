use crate::{
    bridge::{Client, Command, Connection, Event, State, TelemetryScope},
    components::{StatusPill, Ui, column, row, section},
    fields::Fields,
    grain::Grain,
    icons,
    model::{Action, AppModel, Key, Page, Setting},
    motion::{Frame, NOTICE_LIFETIME},
    pages,
    squircle::Surface,
    theme::{COBALT, GRAPHITE, INK, LINE, MUTED, PORCELAIN, RED, mix},
    typography::{catalog, display, label, number, ui},
};
use gpui::{
    AppContext, ClipboardItem, Context, Div, Entity, Render, StyleRefinement, Task, Window,
    WindowBackgroundAppearance, WindowControlArea, div, prelude::*, px, relative, rgb, rgba,
};
use mihomo_backend::config::RoutingMode;

pub(crate) struct Meridian {
    pub(crate) model: AppModel,
    client: Client,
    pub(crate) fields: Fields,
    pub(crate) scroll: gpui::ScrollHandle,
    _metrics: Task<()>,
    grain: Entity<Grain>,
    _subscription: Task<()>,
    notice_timer: Option<Task<()>>,
}

impl Meridian {
    pub(crate) fn new(
        connection: Connection,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = AppModel::new(preview, mihomo_platform::client_animations_enabled());
        cx.set_reduce_motion(model.reduced());
        let Connection {
            client,
            mut events,
            mut metrics,
        } = connection;
        let subscription = cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = events.recv().await {
                if cx
                    .update(|window, cx| this.update(cx, |view, cx| view.event(event, window, cx)))
                    .is_err()
                {
                    break;
                }
            }
        });
        let metric_task = cx.spawn(async move |this, cx| {
            while metrics.changed().await.is_ok() {
                let data = metrics.borrow_and_update().clone();
                if this
                    .update(cx, |view, cx| {
                        view.model.metrics = data;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        cx.observe_window_visibility(window, |this, _, window, _| this.scope(window))
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.model.system_motion = mihomo_platform::client_animations_enabled();
                if !this.model.preview
                    && this.model.pending.is_none()
                    && this.model.snapshot.state != State::Connecting
                {
                    this.client.send(Command::Observe);
                }
                cx.set_reduce_motion(this.model.reduced());
            } else {
                this.model.clear_feedback();
            }
            this.scope(window);
            cx.notify();
        })
        .detach();
        let view = Self {
            model,
            fields: Fields::new(window, cx),
            scroll: gpui::ScrollHandle::new(),
            _metrics: metric_task,
            client,
            grain: cx.new(|_| Grain::new()),
            _subscription: subscription,
            notice_timer: None,
        };
        view.scope(window);
        view
    }
    fn scope(&self, window: &Window) {
        self.client.scope(TelemetryScope {
            overview: self.model.page == Page::Overview,
            visible: window.is_visible() && window.is_window_active(),
            animate: self.model.preview && !self.model.reduced(),
        });
    }
    fn appearance(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.set_background_appearance(if self.model.appearance.mica {
            WindowBackgroundAppearance::MicaBackdrop
        } else {
            WindowBackgroundAppearance::Opaque
        });
        cx.set_reduce_motion(self.model.reduced());
        self.scope(window);
    }
    fn event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Initial(p) => {
                self.model.appearance = p;
                self.appearance(window, cx);
            }
            Event::Snapshot(s) => {
                self.fields.sync(&s.settings, cx);
                self.model.receive(*s);
            }
            Event::Done(result) => {
                let action = self.model.pending.take();
                if result.is_ok()
                    && let Some(Action::Save(form)) = action
                {
                    self.fields.accept(form, &self.model.snapshot.settings, cx);
                }
                if !matches!(action, Some(Action::Drawer(true))) || result.is_err() {
                    self.report(result.unwrap_or_else(|m| m), cx);
                } else {
                    self.model.notice = None;
                }
            }
            Event::Saved(Ok(_)) => {}
            Event::Warning(msg) | Event::Saved(Err(msg)) => self.report(msg, cx),
        }
        cx.notify();
    }
    fn report(&mut self, msg: &'static str, cx: &Context<Self>) {
        self.model.notice = Some(msg);
        self.dismiss_later(cx);
    }
    fn dispatch(&mut self, action: Action, command: Command, cx: &Context<Self>) {
        if self.client.send(command) {
            self.notice_timer = None;
            self.model.pending = Some(action);
            self.model.notice = Some(match action {
                Action::Start => "正在启动内核…",
                Action::Reload => "正在重载…",
                Action::Stop => "正在停止内核…",
                Action::Drawer(true) => "正在读取应用列表…",
                _ => "正在应用更改…",
            });
        } else {
            self.report("后台连接已关闭", cx);
        }
    }

    fn dismiss_later(&mut self, cx: &Context<Self>) {
        self.notice_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_LIFETIME).await;
            let _ = this.update(cx, |this, cx| {
                if this.model.notice.take().is_some() {
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn activate(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::Navigate(page) => {
                window.blur(cx);
                self.model.navigate(page);
                self.scope(window);
                if page == Page::Preferences
                    && !self.model.preview
                    && self.model.pending.is_none()
                    && self.model.snapshot.apps.is_none()
                    && self.model.snapshot.state != State::Offline
                {
                    self.dispatch(Action::Drawer(true), Command::ListUwpLoopback, cx);
                }
            }
            Action::Advanced => {
                self.model.advanced = !self.model.advanced;
                window.blur(cx);
            }
            Action::Drawer(false) => {
                self.model.overlay = crate::model::Overlay::Closed;
                window.blur(cx);
            }
            Action::Endpoint if let Some(address) = self.model.snapshot.endpoint() => {
                cx.write_to_clipboard(ClipboardItem::new_string(address));
                self.report("已复制", cx);
            }
            Action::Toggle(Setting::Mica | Setting::Grain | Setting::Motion) => {
                if let Some(command) = self.model.command(action) {
                    self.appearance(window, cx);
                    if !self.model.preview && !self.client.send(command) {
                        self.report("外观未能保存", cx);
                    }
                }
            }
            _ if self.model.pending.is_some() => {
                self.model.notice = Some("请稍候，上一项操作仍在进行");
            }
            Action::Save(form) => match self.fields.validate(form, cx) {
                Ok(command) => self.dispatch(action, command, cx),
                Err(msg) => self.report(msg, cx),
            },
            _ => {
                if action == Action::Drawer(true) {
                    self.model.overlay = crate::model::Overlay::Loopback;
                    self.fields.search.read(cx).focus.clone().focus(window, cx);
                }
                if let Some(command) = self.model.command(action) {
                    self.dispatch(action, command, cx);
                }
            }
        }
        cx.notify();
    }
}

impl Render for Meridian {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut frame = Frame::new(self.model.reduced());
        self.model.advance(&mut frame);
        frame.schedule(window);
        let small = window.viewport_size().width < px(920.);
        let short = window.viewport_size().height < px(640.);
        let model = &self.model;
        let view = Ui {
            fields: &self.fields,
            scroll: &self.scroll,
            model,
            cx,
            short,
            inert: model.drawer(),
        };
        let backdrop = if model.enabled(Setting::Mica) {
            rgb(PORCELAIN).alpha(0.90)
        } else {
            rgb(PORCELAIN)
        };
        let step = model.value(Key::Page);
        let mut body = div().relative().flex_1().w_full().overflow_hidden();
        if let Some(page) = model.outgoing {
            let old = Ui {
                fields: &self.fields,
                scroll: &self.scroll,
                model,
                cx,
                short,
                inert: true,
            };
            body = body.child(pages::sheet(&old, page, 1. - step, -4. * step, small));
        }
        body = body.child(pages::sheet(
            &view,
            model.page,
            step,
            7. * (1. - step),
            small,
        ));
        div()
            .relative()
            .size_full()
            .flex()
            .overflow_hidden()
            .bg(backdrop)
            .font(ui())
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(rgb(INK))
            .child(sidebar(&view, short, small))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(rgba(0xffff_ff69))
                    .child(titlebar(&view, window.is_maximized(), small))
                    .child(body),
            )
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, w, cx| {
                if this.model.drawer() && e.keystroke.key == "escape" {
                    this.activate(Action::Drawer(false), w, cx);
                    cx.stop_propagation();
                }
            }))
            .when(model.drawer(), |root| {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h(px(48.))
                        .w(px(if small { 202. } else { 224. }))
                        .bg(rgba(0x151c_352e)),
                )
            })
            .when(model.drawer(), |root| {
                root.child(pages::drawer(&Ui {
                    inert: false,
                    ..view
                }))
            })
            .when_some(model.notice.filter(|v| *v != "已复制"), |root, msg| {
                root.child(notice(msg))
            })
            .when(model.enabled(Setting::Grain), |root| {
                root.child(
                    self.grain.clone().cached(
                        StyleRefinement::default()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    ),
                )
            })
    }
}

fn notice(msg: &'static str) -> Div {
    row()
        .absolute()
        .bottom(px(18.))
        .right(px(25.))
        .px(px(18.))
        .h(px(39.))
        .child(
            Surface {
                fill: rgb(0xfd_fdfd).into(),
                ..Surface::glass(0.96)
            }
            .layer(12.),
        )
        .text_size(px(13.))
        .text_color(rgb(COBALT))
        .child(msg)
}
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
        Page::Proxies if ui.model.preview => 6,
        Page::Rules if ui.model.preview => 48,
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

fn sidebar(ui: &Ui<'_, '_>, short: bool, small: bool) -> Div {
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

fn titlebar(ui: &Ui<'_, '_>, maximized: bool, small: bool) -> Div {
    use WindowControlArea::{Close, Drag, Max, Min};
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
        .children([Min, Max, Close].map(|area| {
            row()
                .w(px(42.))
                .h_full()
                .justify_center()
                .window_control_area(area)
                .hover(move |s| {
                    s.bg(if area == Close {
                        rgba(0xd531_2824)
                    } else {
                        rgba(0x282e_3912)
                    })
                })
                .child(icons::caption(area, maximized, rgb(GRAPHITE)))
        }))
}
