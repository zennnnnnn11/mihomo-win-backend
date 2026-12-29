use crate::{
    bridge::{Client, Snapshot},
    components::{StatusPill, Ui, column, row, section},
    grain::Grain,
    icons,
    model::{Action, AppModel, Key, Notice, Page, Setting},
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
use mihomo_backend::lifecycle::BackendState;

pub(crate) struct Meridian {
    pub(crate) model: AppModel,
    client: Client,
    grain: Entity<Grain>,
    _subscription: Task<()>,
    notice_timer: Option<Task<()>>,
}

impl Meridian {
    pub(crate) fn new(
        client: Client,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut model = AppModel::new(preview, mihomo_platform::client_animations_enabled());
        cx.set_reduce_motion(model.reduced());
        let mut events = client.events.clone();
        model.receive(events.borrow_and_update().clone());
        let subscription = cx.spawn(async move |this, cx| {
            while events.changed().await.is_ok() {
                let snapshot = events.borrow_and_update().clone();
                if this
                    .update(cx, |this, cx| {
                        this.model.receive(snapshot);
                        if this.model.notice == Some(Notice::Refreshed) {
                            this.dismiss_later(cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.model.receive(Snapshot::empty(BackendState::Failed));
                cx.notify();
            });
        });
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.model.system_motion = mihomo_platform::client_animations_enabled();
                cx.set_reduce_motion(this.model.reduced());
            } else {
                this.model.clear_feedback();
            }
            cx.notify();
        })
        .detach();
        Self {
            model,
            client,
            grain: cx.new(|_| Grain::new()),
            _subscription: subscription,
            notice_timer: None,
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
        let mica = self.model.enabled(Setting::Mica);
        self.notice_timer = None;
        self.model.apply(action);
        if mica != self.model.enabled(Setting::Mica) {
            window.set_background_appearance(if mica {
                WindowBackgroundAppearance::Opaque
            } else {
                WindowBackgroundAppearance::MicaBackdrop
            });
        }
        if self.model.reduced() != cx.reduce_motion() {
            cx.set_reduce_motion(self.model.reduced());
        }
        match action {
            Action::Endpoint if let Some(address) = self.model.snapshot.endpoint() => {
                cx.write_to_clipboard(ClipboardItem::new_string(address));
                self.dismiss_later(cx);
            }
            Action::Refresh | Action::Endpoint => self.client.refresh(),
            _ => {}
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
            model,
            cx,
            short,
            inert: false,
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
    let context = if model.preview {
        model.route.catalog()
    } else {
        "MERIDIAN"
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
