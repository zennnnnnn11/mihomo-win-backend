mod actions;
mod chrome;
mod inspect;
mod pipeline;
pub(crate) use pipeline::Pipeline;
mod providers;
use crate::workspace::Task as Desk;
use crate::{
    bridge::{Client, Command, Event, Metrics, State, TelemetryScope},
    components::{Ui, column, row},
    fields::Fields,
    model::{Action, AppModel, DraftChange, Exit, Page, Setting},
    motion::{Countdown, Frame, NOTICE_LIFETIME, Pace, Presence},
    pages, surface,
    theme::{EffectiveMaterial, Palette},
    typography::ui,
};
pub(crate) use chrome::TITLE_HEIGHT;
use chrome::{sidebar, titlebar};
use gpui::{
    App, ClipboardItem, Context, Render, Task, Window, WindowBackgroundAppearance, div, prelude::*,
    px,
};
use mihomo_platform::backdrop;
use std::time::{Duration, Instant};

const PROGRESS_DELAY: Duration = Duration::from_millis(150);
const BUSY_NOTICE: &str = "请稍候，上一项操作仍在进行";

fn progress_message(action: Action) -> &'static str {
    match action {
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
    }
}

#[derive(Default)]
struct Notices {
    presence: Presence,
    displayed: Option<&'static str>,
    toast: Countdown,
    progress_at: Option<Instant>,
    timer_generation: u64,
    hovered: bool,
    available: bool,
    hover_generation: u64,
}

impl Notices {
    fn reset_hover(&mut self) {
        self.hover_generation = self.hover_generation.wrapping_add(1);
        self.hovered = false;
    }

    fn deadline(&mut self, copy: &mut Countdown, now: Instant) -> Option<Instant> {
        // The copy acknowledgement is inline. Reading a toast never pauses it.
        let toast = self.toast.deadline(
            self.available && self.presence.shown() && !self.hovered,
            now,
        );
        let copy = copy.deadline(self.available, now);
        toast.into_iter().chain(copy).chain(self.progress_at).min()
    }

    fn advance(&mut self, message: Option<&'static str>, frame: &mut Frame) {
        if let Some(text) = message {
            self.displayed = Some(text);
        } else {
            self.toast = Countdown::Off;
        }
        self.presence
            .advance(message.is_some(), Pace::Control, frame);
        if self.presence.gone() {
            self.displayed = None;
        }
    }
}

pub(crate) struct Meridian {
    pub(crate) model: AppModel,
    pub(crate) visible: bool,
    pub(crate) material: EffectiveMaterial,
    client: Client,
    pub(crate) fields: Fields,
    pub(crate) scroll: crate::scroll::Scrolls,
    pub(crate) pipeline: Pipeline,
    _metrics: Task<()>,
    _material_changes: Task<()>,
    resume: crate::desktop::Resume,
    notices: Notices,
    notice_timer: Option<(Instant, Task<()>)>,
    local_file: Option<std::path::PathBuf>,
    pub(crate) read_task: Option<Task<()>>,
    pub(crate) exit_task: Option<Task<()>>,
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
                    .update_in(cx, |view, window, cx| {
                        if view.model.samples(data) {
                            view.release_sheet(window, cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut changes = backdrop::observe_changes();
        let material_changes = cx.spawn(async move |this, cx| {
            while changes.changed().await {
                if this
                    .update_in(cx, |view, window, cx| {
                        let previous = view.material;
                        view.refresh_material(window, cx);
                        if previous != view.material {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        cx.observe_window_appearance(window, |this, window, cx| {
            this.refresh_material(window, cx);
            cx.notify();
        })
        .detach();
        cx.observe_window_visibility(window, |this, visibility, window, cx| {
            this.visible = visibility.is_visible();
            this.notice_availability(window, cx);
            if this.visible {
                this.refresh_material(window, cx);
            } else {
                // A minimized window may not draw again until it is restored.
                this.dismiss_picker(window, cx);
                this.model.clear_feedback();
                this.advance_motion(cx);
            }
            this.scope();
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.notice_availability(window, cx);
            if window.is_window_active() {
                this.refresh_material(window, cx);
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
                this.dismiss_picker(window, cx);
                this.model.clear_feedback();
                this.scroll.cancel();
            }
            cx.notify();
        })
        .detach();
        let mut view = Self {
            material: EffectiveMaterial::Solid,
            visible: window.is_visible(),
            model,
            fields: Fields::new(window, cx),
            pipeline: Pipeline::new(cx),
            scroll: crate::scroll::Scrolls::default(),
            _metrics: metric_task,
            _material_changes: material_changes,
            client,
            resume,
            notices: Notices {
                available: window.is_visible() && window.is_window_active(),
                ..Notices::default()
            },
            notice_timer: None,
            local_file: None,
            read_task: None,
            exit_task: None,
        };
        view.refresh_material(window, cx);
        view.scope();
        view.fields.sync(&view.model.snapshot.settings, cx);
        view.reconcile_pipeline(cx);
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
    // Native settings are sampled on window and settings events, never during paint.
    fn refresh_material(&mut self, window: &Window, cx: &mut App) {
        let mut requested = false;
        let material = match backdrop::session() {
            Ok(session) => EffectiveMaterial::resolve(self.model.appearance.mica, session, || {
                requested = true;
                window.set_background_appearance(WindowBackgroundAppearance::MicaBackdrop);
                backdrop::mica_applied(window).is_ok_and(|applied| applied)
            }),
            Err(_) => EffectiveMaterial::Solid,
        };
        if material != EffectiveMaterial::Mica
            && (requested || self.material == EffectiveMaterial::Mica)
        {
            window.set_background_appearance(WindowBackgroundAppearance::Opaque);
        }
        self.set_material(material, cx);
    }

    pub(crate) fn set_material(&mut self, material: EffectiveMaterial, cx: &mut App) {
        self.material = material;
        for editor in [&self.fields.yaml, &self.fields.profile_yaml] {
            editor.update(cx, |field, _| field.set_material(material));
        }
    }

    fn appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_material(window, cx);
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
                self.reconcile_dns(s.state);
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
                if self
                    .model
                    .snapshot
                    .library
                    .iter()
                    .map(|p| &p.name)
                    .ne(s.library.iter().map(|p| &p.name))
                {
                    self.dismiss_picker(window, cx);
                    self.model.clear_feedback();
                }
                let runtime_changed = self.model.snapshot.settings.runtime != s.settings.runtime;
                self.model.receive(*s);
                self.observe_pipeline(cx);
                self.reconcile_pipeline(cx);
                if runtime_changed {
                    self.schedule_diagnostics(cx);
                }
                self.schedule_notice(cx);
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
                self.notices.progress_at = None;
                if self.pipeline.switching_mode() {
                    self.finish_mode(cx);
                } else if matches!(
                    self.model.pending,
                    Some(Action::Pipeline(crate::pipeline::Control::Save(_)))
                ) {
                    self.finish_pipeline(result, cx);
                }
                self.finish_maintenance(self.model.pending, result.is_ok(), window, cx);
                match self.model.complete(result) {
                    Some(DraftChange::Accept(form)) => {
                        self.fields.accept(form, &self.model.snapshot.settings, cx);
                    }
                    Some(DraftChange::CloseProfile) => self.close_sheet(window, cx),
                    None => {}
                }
                self.notice_changed(cx);
                if let Some(path) = self.local_file.take() {
                    self.import_local(path, cx);
                }
            }
            Event::Saved(Ok(_)) | Event::StopReply(_) => {}
            Event::Warning(msg) | Event::Saved(Err(msg)) => self.report(msg, cx),
        }
        if self.model.exit == Exit::Idle {
            self.exit_task = None;
        }
        cx.notify();
    }
    fn report(&mut self, msg: &'static str, cx: &Context<Self>) {
        self.model.notice = Some(msg);
        self.notice_changed(cx);
    }
    pub(crate) fn dispatch(&mut self, action: Action, command: Command, cx: &Context<Self>) {
        use crate::bridge::catalog::{Probe, ProfileOp};
        let changes_exit = matches!(
            command,
            Command::StopCore
                | Command::RestartCore
                | Command::ReloadCore
                | Command::SetRoutingMode(_)
                | Command::Nodes(Probe::Select(..) | Probe::Unfix(_))
        ) || matches!(&command, Command::Profile(op) if matches!(**op, ProfileOp::Activate(_)));
        if self.client.send(command) {
            if changes_exit {
                self.cancel_exit();
            }
            self.resume.busy.set(true);
            self.model.pending = Some(action);
            // Keep the current toast in place until progress or the reply replaces it.
            self.notices.toast = Countdown::Off;
            self.notices.progress_at = Some(cx.background_executor().now() + PROGRESS_DELAY);
            self.schedule_notice(cx);
        } else {
            self.report("后台连接已关闭", cx);
        }
    }

    fn advance_motion(&mut self, cx: &Context<Self>) -> Frame {
        let mut frame = Frame::at(
            cx.background_executor().now(),
            self.model.reduced() || !self.visible,
        );
        let message = self.model.toast();
        let shown = self.notices.presence.shown();
        self.notices.advance(message, &mut frame);
        if shown != self.notices.presence.shown() {
            self.schedule_notice(cx);
        }
        self.model.advance(&mut frame);
        self.scroll.advance(&mut frame);
        frame
    }

    fn notice_changed(&mut self, cx: &Context<Self>) {
        self.notices.reset_hover();
        self.notices.toast = if self.model.pending.is_none() && self.model.toast().is_some() {
            Countdown::Paused(NOTICE_LIFETIME)
        } else {
            Countdown::Off
        };
        self.schedule_notice(cx);
    }

    fn notice_availability(&mut self, window: &Window, cx: &Context<Self>) {
        self.notices.available = self.visible && window.is_window_active();
        self.notices.reset_hover();
        self.schedule_notice(cx);
    }

    // Share one cancellable wakeup across progress, toast dismissal and inline copy.
    fn schedule_notice(&mut self, cx: &Context<Self>) {
        let now = cx.background_executor().now();
        let Some(end) = self.notices.deadline(&mut self.model.copy, now) else {
            self.notice_timer = None;
            return;
        };
        if self
            .notice_timer
            .as_ref()
            .is_some_and(|(old, _)| *old == end)
        {
            return;
        }
        let timer = cx
            .background_executor()
            .timer(end.saturating_duration_since(now));
        self.notices.timer_generation = self.notices.timer_generation.wrapping_add(1);
        let generation = self.notices.timer_generation;
        self.notice_timer = Some((
            end,
            cx.spawn(async move |this, cx| {
                timer.await;
                if let Some(view) = this.upgrade() {
                    view.update(cx, |this, cx| this.expire_notice(generation, cx));
                }
            }),
        ));
    }

    fn expire_notice(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.notice_timer.is_none() || self.notices.timer_generation != generation {
            return;
        }
        self.notice_timer = None;
        let now = cx.background_executor().now();
        if self.notices.toast.expired(now) && self.model.pending.is_none() {
            self.model.notice = None;
        }
        self.model.copy.expired(now);
        if self.notices.progress_at.take_if(|at| *at <= now).is_some()
            && let Some(action) = self.model.pending
        {
            self.report(progress_message(action), cx);
        } else {
            self.schedule_notice(cx);
        }
        cx.notify();
    }

    fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        window.blur(cx);
        self.model.navigate(page, cx.background_executor().now());
        self.pipeline.clear = None;
        self.dismiss_picker(window, cx);
        if page == Page::Pipeline {
            self.reconcile_pipeline(cx);
            self.schedule_diagnostics(cx);
        }
        self.resume.page.set(page);
        self.load_visible_providers();
        self.model.desk.confirm = crate::workspace::Confirm::None;
        self.scope();
    }

    fn navigate(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(page, window, cx);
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
            } else if matches!(page, Page::Profiles | Page::Pipeline) {
                self.client.send(Command::Observe);
            }
        }
    }

    fn replaces_drawer(action: Action) -> bool {
        use crate::diagnostics::Operation;
        matches!(
            action,
            Action::Navigate(_)
                | Action::OpenGroup(_)
                | Action::ChooseProfile
                | Action::Drawer(true)
                | Action::Providers
                | Action::Probe
                | Action::Desk(Desk::Import | Desk::Edit(_))
                | Action::Inspect(Operation::View(_) | Operation::Dns)
                | Action::Monitor(crate::monitor::Control::OpenConnection(_))
        )
    }

    fn copy_endpoint(&mut self, address: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(address));
        self.model.copy = Countdown::Paused(NOTICE_LIFETIME);
        self.schedule_notice(cx);
    }

    pub(crate) fn activate(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        use crate::workspace::Strip;
        if self.model.pending == Some(action) {
            return;
        }
        if let Action::Desk(Desk::Strip(Strip::ImportSource, i)) = action
            && (!matches!(self.model.overlay, crate::model::Overlay::Profile)
                || self.model.desk.edit.is_some()
                || self.model.desk.selected(Strip::ImportSource) == i)
        {
            return;
        }
        let replaces_drawer = Self::replaces_drawer(action);
        if replaces_drawer {
            self.dismiss_picker(window, cx);
        }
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
            Action::OpenGroup(target) => self.open_group(target, window, cx),
            Action::ChooseProfile => {
                self.navigate(Page::Profiles, window, cx);
            }
            Action::Pulse => self.model.mark.pulse(),
            Action::Advanced => {
                self.model.advanced = !self.model.advanced;
                window.blur(cx);
            }
            Action::Drawer(false) => self.close_sheet(window, cx),
            Action::CopyExit => self.copy_exit(cx),
            Action::Endpoint if let Some(address) = self.model.snapshot.endpoint() => {
                self.copy_endpoint(address, cx);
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
                self.report(BUSY_NOTICE, cx);
            }
            Action::CheckExit => self.check_exit(cx),
            Action::Hero => {
                self.model.mark.pulse();
                self.dispatch(action, Command::Refresh, cx);
            }
            Action::Probe | Action::Providers | Action::SaveProbe | Action::ResetProbe => {
                self.provider_sheet(action, window, cx);
            }
            Action::Pipeline(op) => self.pipeline_control(op, window, cx),
            Action::Inspect(op) => self.inspect(op, window, cx),
            Action::Desk(task) => self.desk(task, window, cx),
            Action::Save(form) => match self.fields.validate(form, cx) {
                Ok(command) => self.dispatch(action, command, cx),
                Err(msg) => self.report(msg, cx),
            },
            _ => {
                if action == Action::Drawer(true) {
                    self.scroll.uwp.reset();
                    self.model.open_overlay(crate::model::Overlay::Loopback);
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

// GPUI dispatches against the last painted frame. A close/replacement may
// precede redraw, so intercept stale pointer events before editor focus or
// click handlers run. The title strip must remain usable throughout.
fn guard_drawer_input(ui: &Ui<'_, '_>) -> impl IntoElement {
    fn capture<E: gpui::MouseEvent>(
        window: &mut Window,
        view: gpui::WeakEntity<Meridian>,
        generation: u64,
        switching: bool,
    ) {
        window.on_mouse_event(move |_: &E, phase, w, cx| {
            if phase.capture()
                && w.mouse_position().y >= px(TITLE_HEIGHT)
                && let Some(view) = view.upgrade()
                && (view.read(cx).model.drawer_motion.generation != generation
                    || view.read(cx).pipeline.switching_mode() != switching)
            {
                w.prevent_default();
                cx.stop_propagation();
            }
        });
    }
    let view = ui.cx.weak_entity();
    let generation = ui.model.drawer_motion.generation;
    let switching = ui.pipeline.switching_mode();
    gpui::canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            capture::<gpui::MouseDownEvent>(window, view.clone(), generation, switching);
            capture::<gpui::MouseUpEvent>(window, view.clone(), generation, switching);
            capture::<gpui::ScrollEvent>(window, view, generation, switching);
        },
    )
    .absolute()
    .inset_0()
}

impl Render for Meridian {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self.advance_motion(cx);
        let small = window.viewport_size().width < px(920.);
        let short = window.viewport_size().height < px(640.);
        let model = &self.model;
        let generation = model.drawer_motion.generation;
        let colors = Palette::for_window(window, cx).with_material(self.material);
        let view = Ui {
            colors,
            wide: window.viewport_size().width >= px(960.),
            fields: &self.fields,
            scroll: &self.scroll,
            pipeline: &self.pipeline,
            model,
            cx,
            short,
            inert: model.blocks_page(),
        };
        let body = div()
            .relative()
            .flex_1()
            .w_full()
            .overflow_hidden()
            .rounded_tl(px(surface::OVERLAY))
            .bg(colors.layer)
            .border_l_1()
            .border_t_1()
            .border_color(colors.card_stroke)
            .child(pages::sheet(&view, small));
        div()
            .on_children_prepainted(cx.processor(move |this, _, window, _| {
                Frame {
                    active: this.model.finish_feedback() || frame.active,
                    ..frame
                }
                .schedule(window);
            }))
            .relative()
            .size_full()
            .flex()
            .overflow_hidden()
            .bg(colors.root())
            .font(ui())
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(colors.primary)
            .child(guard_drawer_input(&view))
            .child(sidebar(&view, small))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(titlebar(&view, window))
                    .child(body),
            )
            .on_key_down(cx.listener(move |this, e: &gpui::KeyDownEvent, w, cx| {
                if this.model.drawer_motion.generation != generation {
                    return;
                }
                if this.model.drawer() && e.keystroke.key == "escape" {
                    this.activate(Action::Drawer(false), w, cx);
                    cx.stop_propagation();
                } else if this.pipeline.picker && e.keystroke.key == "escape" {
                    this.dismiss_picker(w, cx);
                    cx.stop_propagation();
                } else if matches!(this.model.overlay, crate::model::Overlay::Dns(_))
                    && e.keystroke.key == "enter"
                    && this.fields.domain.read(cx).can_submit(w)
                {
                    this.activate(Action::Inspect(crate::diagnostics::Operation::Query), w, cx);
                    cx.stop_propagation();
                }
            }))
            .when(model.blocks_page(), |root| {
                root.child(pages::drawer(
                    &Ui {
                        inert: !model.drawer(),
                        ..view
                    },
                    window.viewport_size().width,
                ))
            })
            .when_some(self.notices.displayed, |root, msg| {
                root.child(notice(&view, &self.notices, msg))
            })
    }
}

fn notice(ui: &Ui<'_, '_>, notices: &Notices, msg: &'static str) -> impl IntoElement {
    let colors = ui.colors;
    let t = notices.presence.value;
    let generation = notices.hover_generation;
    let bottom = 24. + 72. * ui.model.drawer_motion.presence.value;
    row()
        .id(("notice", generation))
        .debug_selector(|| "notice".into())
        .role(gpui::Role::Status)
        .aria_label(msg)
        .opacity(t)
        .when(ui.model.toast().is_some(), |el| {
            el.occlude()
                .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
                .on_hover(ui.cx.listener(move |this, over: &bool, _, cx| {
                    if this.notices.hover_generation == generation && this.notices.available {
                        this.notices.hovered = *over;
                        this.schedule_notice(cx);
                    }
                }))
        })
        .absolute()
        .bottom(px(bottom - 8. * (1. - t)))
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
