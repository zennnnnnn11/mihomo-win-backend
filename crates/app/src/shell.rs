mod actions;
mod chrome;
mod inspect;
mod providers;
use crate::workspace::Task as Desk;
use crate::{
    bridge::{Client, Command, Event, Metrics, State, TelemetryScope},
    components::{Ui, column, row},
    fields::Fields,
    model::{Action, AppModel, DraftChange, Key, Page, Setting},
    motion::{Frame, NOTICE_LIFETIME},
    pages, surface,
    theme::Palette,
    typography::ui,
};
pub(crate) use chrome::TITLE_HEIGHT;
use chrome::{sidebar, titlebar};
use gpui::{
    ClipboardItem, Context, Div, Render, Task, Window, WindowBackgroundAppearance, div, prelude::*,
    px,
};

pub(crate) struct Meridian {
    pub(crate) model: AppModel,
    pub(crate) visible: bool,
    client: Client,
    pub(crate) fields: Fields,
    pub(crate) scroll: crate::scroll::Scrolls,
    _metrics: Task<()>,
    resume: crate::desktop::Resume,
    notice_timer: Option<Task<()>>,
    local_file: Option<std::path::PathBuf>,
    pub(crate) read_task: Option<Task<()>>,
}

impl Meridian {
    pub(crate) fn new(
        client: Client,
        mut metrics: tokio::sync::watch::Receiver<Metrics>,
        resume: crate::desktop::Resume,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = resume.restore(preview, mihomo_platform::client_animations_enabled());
        cx.set_reduce_motion(model.reduced());
        let metric_task = cx.spawn(async move |this, cx| {
            while metrics.changed().await.is_ok() {
                let data = metrics.borrow_and_update().clone();
                if this
                    .update(cx, |view, cx| {
                        view.model.samples(data);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_visibility(window, |this, visibility, _, cx| {
            this.visible = visibility.is_visible();
            this.scope();
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.model.system_motion = mihomo_platform::client_animations_enabled();
                if this.model.preview {
                    this.scope();
                } else if this.model.pending.is_none()
                    && this.model.snapshot.state != State::Connecting
                {
                    this.client.send(Command::Observe);
                }
                cx.set_reduce_motion(this.model.reduced());
            } else {
                this.model.clear_feedback();
                this.scroll.cancel();
            }
            cx.notify();
        })
        .detach();
        let view = Self {
            visible: window.is_visible(),
            model,
            fields: Fields::new(window, cx),
            scroll: crate::scroll::Scrolls::default(),
            _metrics: metric_task,
            client,
            resume,
            notice_timer: None,
            local_file: None,
            read_task: None,
        };
        view.scope();
        view
    }
    fn scope(&self) {
        self.client
            .inspect_updates(self.visible && self.model.page == Page::Preferences);
        self.client.scope(TelemetryScope {
            stream: self.model.desk.monitor.stream(self.model.page),
            paused: self.model.page == Page::Activity && self.model.desk.monitor.paused(),
            visible: self.visible,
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
        self.scope();
    }
    pub(crate) fn event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Background(job) => self.model.background = job,
            Event::Initial(p) => {
                self.model.appearance = p;
                self.appearance(window, cx);
            }
            Event::Snapshot(s) => {
                if s.state != State::Running {
                    self.model.desk.confirm.cancel_close();
                    if matches!(self.model.overlay, crate::model::Overlay::Connection(_)) {
                        self.close_sheet(window, cx);
                    }
                }
                if matches!(self.model.overlay, crate::model::Overlay::Loopback)
                    && !s
                        .capabilities
                        .as_ref()
                        .is_some_and(|c| c.allow_uwp_loopback)
                {
                    self.close_sheet(window, cx);
                }
                self.fields.sync(&s.settings, cx);
                if s.state != self.model.snapshot.state
                    && let crate::model::Overlay::Dns(lookup) = &mut self.model.overlay
                {
                    lookup.invalidate();
                    self.cancel_read();
                }
                let load = self.model.page == Page::Proxies
                    && self.model.snapshot.state != State::Running
                    && s.state == State::Running
                    && s.nodes.groups.is_empty();
                if self.model.page == Page::Rules
                    && self.model.snapshot.state != State::Running
                    && s.state == State::Running
                    && s.rules.is_empty()
                {
                    self.client.send(Command::LoadRules);
                }
                self.reload_providers(&s);
                self.model.receive(*s);
                if load && self.model.pending.is_none() {
                    self.dispatch(
                        Action::Desk(Desk::Load),
                        Command::Nodes(crate::bridge::catalog::Probe::Load),
                        cx,
                    );
                }
            }
            Event::Catalogues(data) => self.model.receive_catalogues(data),
            Event::ProviderRow(i) => self.model.provider_row = Some(i),
            Event::Progress(progress) => {
                self.model.snapshot.update = progress;
                self.model.snapshot.update_known = true;
            }
            Event::Done(result) => {
                self.finish_maintenance(self.model.pending, result.is_ok(), window, cx);
                match self.model.complete(result) {
                    Some(DraftChange::Accept(form)) => {
                        self.fields.accept(form, &self.model.snapshot.settings, cx);
                    }
                    Some(DraftChange::CloseProfile) => self.close_sheet(window, cx),
                    Some(DraftChange::ClearYaml) => self
                        .fields
                        .yaml
                        .update(cx, |field, cx| field.reset(String::new(), cx)),
                    None => {}
                }
                if self.model.notice.is_some() {
                    self.dismiss_later(cx);
                }
                if let Some(path) = self.local_file.take() {
                    self.import_local(path, cx);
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
    pub(crate) fn dispatch(&mut self, action: Action, command: Command, cx: &Context<Self>) {
        if self.client.send(command) {
            self.notice_timer = None;
            self.resume.busy.set(true);
            self.model.pending = Some(action);
            self.model.notice = Some(match action {
                Action::Desk(Desk::Test | Desk::Single(_))
                | Action::Maintain(crate::bridge::providers::Job::Health(_)) => "正在测速…",
                Action::Maintain(_) => "正在更新集合…",
                Action::Collect => "正在释放内存…",
                Action::Desk(Desk::Load) => "正在读取线路…",
                Action::Monitor(crate::monitor::Control::RefreshRules) => "正在读取规则…",
                Action::Monitor(crate::monitor::Control::CloseFiltered) => "正在断开匹配连接…",
                Action::Start => "正在启动内核…",
                Action::Reload => "正在应用配置…",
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

    fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        window.blur(cx);
        self.model.navigate(page);
        self.resume.page.set(page);
        self.load_visible_providers();
        self.model.desk.confirm = crate::workspace::Confirm::None;
        if page == Page::Rules && self.model.snapshot.state == State::Running {
            self.client.send(Command::LoadRules);
        }
        if !self.model.preview {
            if page == Page::Proxies
                && self.model.snapshot.state == State::Running
                && self.model.pending.is_none()
            {
                self.dispatch(
                    Action::Desk(Desk::Load),
                    Command::Nodes(crate::bridge::catalog::Probe::Load),
                    cx,
                );
            } else if page == Page::Profiles {
                self.client.send(Command::Observe);
            }
        }
        self.scope();
    }

    fn replaces_drawer(action: Action) -> bool {
        use crate::diagnostics::Operation;
        matches!(
            action,
            Action::Navigate(_)
                | Action::ChooseProfile
                | Action::Drawer(true)
                | Action::Providers
                | Action::Probe
                | Action::Desk(Desk::Import | Desk::Edit(_))
                | Action::Inspect(Operation::View(_) | Operation::Dns)
                | Action::Monitor(crate::monitor::Control::OpenConnection(_))
        )
    }

    pub(crate) fn activate(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        use crate::workspace::Strip;
        if let Action::Desk(Desk::Strip(Strip::ImportSource, i)) = action
            && (!matches!(self.model.overlay, crate::model::Overlay::Profile)
                || self.model.desk.edit.is_some()
                || self.model.desk.selected(Strip::ImportSource) == i)
        {
            return;
        }
        let replaces_drawer = Self::replaces_drawer(action);
        if replaces_drawer && self.model.drawer() {
            self.close_sheet(window, cx);
        }
        if replaces_drawer
            || matches!(
                action,
                Action::Drawer(false) | Action::Desk(Desk::Strip(..)) | Action::Monitor(_)
            )
        {
            self.scroll.cancel();
        }
        match action {
            Action::Navigate(page) => self.navigate(page, window, cx),
            Action::ChooseProfile => {
                self.model.strip(crate::workspace::Strip::Tab, 0);
                self.navigate(Page::Profiles, window, cx);
            }
            Action::Pulse => self.model.mark.pulse(),
            Action::Advanced => {
                self.model.advanced = !self.model.advanced;
                window.blur(cx);
            }
            Action::Drawer(false) => self.close_sheet(window, cx),
            Action::Endpoint if let Some(address) = self.model.snapshot.endpoint() => {
                cx.write_to_clipboard(ClipboardItem::new_string(address));
                self.report("已复制", cx);
            }
            Action::Toggle(Setting::Mica | Setting::Motion) => {
                if let Some(command) = self.model.command(action) {
                    self.resume.appearance.set(self.model.appearance);
                    self.appearance(window, cx);
                    if !self.model.preview && !self.client.send(command) {
                        self.report("外观未能保存", cx);
                    }
                }
            }
            Action::Monitor(control) => self.monitor(control, window, cx),
            Action::Desk(Desk::Strip(
                strip @ (Strip::Activity
                | Strip::ConnectionView
                | Strip::ConnectionSort
                | crate::workspace::Strip::Level
                | crate::workspace::Strip::Rules
                | crate::workspace::Strip::RuleView),
                index,
            )) => {
                self.model.strip(strip, index);
                if strip == crate::workspace::Strip::RuleView {
                    self.load_visible_providers();
                }
                window.blur(cx);
                self.scope();
            }
            _ if self.model.pending.is_some() => {
                self.model.notice = Some("请稍候，上一项操作仍在进行");
            }
            Action::Hero => {
                self.model.mark.pulse();
                self.dispatch(action, Command::Refresh, cx);
            }
            Action::Probe | Action::Providers | Action::SaveProbe | Action::ResetProbe => {
                self.provider_sheet(action, window, cx);
            }
            Action::Inspect(op) => self.inspect(op, window, cx),
            Action::Desk(task) => self.desk(task, window, cx),
            Action::Save(form) => match self.fields.validate(form, cx) {
                Ok(command) => self.dispatch(action, command, cx),
                Err(msg) => self.report(msg, cx),
            },
            _ => {
                if action == Action::Drawer(true) {
                    self.scroll.uwp.reset();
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
        let mut frame = Frame::new(self.model.reduced() || !self.visible);
        self.model.advance(&mut frame);
        self.scroll.advance(&mut frame);
        frame.schedule(window);
        let small = window.viewport_size().width < px(920.);
        let short = window.viewport_size().height < px(640.);
        let model = &self.model;
        let colors = Palette::for_window(window, cx);
        let view = Ui {
            colors,
            wide: window.viewport_size().width >= px(960.),
            fields: &self.fields,
            scroll: &self.scroll,
            model,
            cx,
            short,
            inert: model.drawer(),
        };
        // Leave the title and navigation on Mica. Keep a neutral tint for
        // platforms where DWM cannot supply the requested backdrop.
        let backdrop = if model.enabled(Setting::Mica) {
            colors.base.alpha(0.55)
        } else {
            colors.base
        };
        let step = model.value(Key::Page);
        let mut body = div()
            .relative()
            .flex_1()
            .w_full()
            .overflow_hidden()
            .rounded_tl(px(surface::OVERLAY))
            .bg(colors.layer)
            .border_l_1()
            .border_t_1()
            .border_color(colors.card_stroke);
        if let Some(page) = model.outgoing {
            let old = Ui {
                inert: true,
                ..view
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
            .text_color(colors.primary)
            .child(sidebar(&view, small))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(titlebar(&view, window))
                    .child(body),
            )
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, w, cx| {
                if this.model.drawer() && e.keystroke.key == "escape" {
                    this.activate(Action::Drawer(false), w, cx);
                    cx.stop_propagation();
                } else if matches!(this.model.overlay, crate::model::Overlay::Dns(_))
                    && e.keystroke.key == "enter"
                    && this.fields.domain.read(cx).can_submit(w)
                {
                    this.activate(Action::Inspect(crate::diagnostics::Operation::Query), w, cx);
                    cx.stop_propagation();
                }
            }))
            .when(model.drawer(), |root| {
                root.child(pages::drawer(&Ui {
                    inert: false,
                    ..view
                }))
            })
            .when_some(model.notice.filter(|v| *v != "已复制"), |root, msg| {
                root.child(notice(colors, msg))
            })
    }
}

fn notice(colors: &Palette, msg: &'static str) -> Div {
    row()
        .absolute()
        .bottom(px(24.))
        .right(px(24.))
        .max_w(px(440.))
        .px(px(16.))
        .py(px(12.))
        .gap(px(12.))
        .child(surface::flyout(colors))
        .child(
            div()
                .flex_none()
                .rounded_full()
                .w(px(3.))
                .h(px(16.))
                .bg(colors.accent),
        )
        .child(crate::typography::label(msg).min_w_0())
}
