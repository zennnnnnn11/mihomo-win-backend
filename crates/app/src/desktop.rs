//! The application owns the backend event queue. A window is a disposable
//! projection, so silent startup needs no hidden GPUI entity or swapchain.
#[cfg(test)]
use crate::bridge::TelemetryScope;
use crate::{
    bridge::{Appearance, Command, Connection, Edit, Event, Snapshot, exit},
    model::{Action, AppModel, ExitCheck, Page},
    motion::Frame,
    shell::Clearway,
    window_options,
};
use gpui::{
    App, AppContext, AsyncApp, GraphicalEnvironment, QuitMode, WindowHandle, WindowingRequest,
};
use mihomo_backend::windows::ProxyOwnership;
use mihomo_platform::tray::{Action as TrayAction, Summary, TunItem, Updater};
use std::{cell::Cell, rc::Rc};
use tokio::sync::mpsc;

#[derive(Clone)]
pub(crate) struct Resume {
    pub(crate) page: Rc<Cell<Page>>,
    pub(crate) appearance: Rc<Cell<Appearance>>,
    background: Rc<Cell<crate::bridge::Background>>,
    pub(crate) busy: Rc<Cell<bool>>,
    // Preserve the one-attempt limit across close-to-tray, never the IP or a live task.
    pub(crate) exit_attempt: Rc<Cell<Option<ExitCheck>>>,
}
impl Default for Resume {
    fn default() -> Self {
        Self {
            page: Rc::new(Cell::new(Page::Overview)),
            appearance: Rc::default(),
            background: Rc::default(),
            busy: Rc::default(),
            exit_attempt: Rc::default(),
        }
    }
}
impl Resume {
    pub(crate) fn restore(&self, preview: bool, animations: bool) -> AppModel {
        let mut model = AppModel::new(preview, animations);
        model.appearance = self.appearance.get();
        model.background = self.background.get();
        let mut frame = Frame::new(true);
        model.navigate(self.page.get(), frame.now);
        model.advance(&mut frame);
        // An outstanding reply belongs to the previous view. Block another
        // mutation until it arrives, without accepting any discarded drafts.
        model.pending = self.busy.get().then_some(Action::Refresh);
        model
    }
}

pub(crate) fn summary(snapshot: &Snapshot) -> Summary {
    let title = snapshot.state.title();
    let mut tooltip = match snapshot.endpoint() {
        Some(address) => format!("Clearway · {title} ({address})"),
        None => format!("Clearway · {title}"),
    };
    if let Some(applied) = snapshot.applied {
        tooltip.push_str(" · ");
        tooltip.push_str(&crate::model::runtime_label(applied.runtime));
    }
    match snapshot.sync {
        crate::bridge::ConfigSync::Pending => tooltip.push_str(" · 有更改待应用"),
        crate::bridge::ConfigSync::Unknown => tooltip.push_str(" · 配置状态待确认"),
        crate::bridge::ConfigSync::Current => {}
    }
    Summary {
        tooltip,
        proxy: snapshot.ownership() == Some(ProxyOwnership::Owned),
        tun: TunItem {
            checked: snapshot.settings.runtime.tun.enable,
            pending: snapshot.tun_difference().is_some(),
        },
        mode: snapshot.settings.runtime.mode,
        pending: snapshot.sync == crate::bridge::ConfigSync::Pending,
    }
}

pub(crate) fn tray_command(action: TrayAction) -> Option<Command> {
    Some(match action {
        TrayAction::Proxy(enabled) => Command::SetSystemProxy(enabled),
        TrayAction::Tun(enabled) => Command::Update(Edit::Tun(enabled)),
        TrayAction::Route(mode) => Command::SetRoutingMode(mode),
        TrayAction::Apply => Command::ReloadCore,
        TrayAction::Show
        | TrayAction::Exit
        | TrayAction::StopAndExit
        | TrayAction::Registered(_) => return None,
    })
}

pub(crate) fn retained_warning(
    previous: Option<&'static str>,
    event: &Event,
) -> Option<&'static str> {
    match event {
        Event::Done(Err(error)) => Some(error.message()),
        Event::Warning(msg) | Event::Saved(Err(msg)) => Some(*msg),
        Event::Catalogues(_)
        | Event::ProviderRow(_)
        | Event::Initial(_)
        | Event::Background(_)
        | Event::Progress(_)
        | Event::Snapshot(_)
        | Event::StopReply(_)
        | Event::Done(Ok(_))
        | Event::Saved(Ok(_)) => previous,
    }
}

pub(crate) struct Desktop {
    connection: Connection,
    pub(crate) resume: Resume,
    snapshot: Option<Snapshot>,
    window: Option<WindowHandle<Clearway>>,
    updater: Option<Updater>,
    closed: mpsc::UnboundedReceiver<()>,
    preview: bool,
    warning: Option<&'static str>,
}

impl Desktop {
    pub(crate) fn new(
        cx: &mut App,
        connection: Connection,
        updater: Option<Updater>,
        preview: bool,
    ) -> Self {
        cx.set_quit_mode(QuitMode::Explicit);
        let (notify, closed) = mpsc::unbounded_channel();
        let client = connection.client.clone();
        cx.on_window_closed(move |cx, _| {
            if cx.windows().is_empty() {
                client.suspend();
                let _ = notify.send(());
            }
        })
        .detach();
        Self {
            connection,
            updater,
            closed,
            preview,
            window: None,
            snapshot: None,
            resume: Resume::default(),
            warning: None,
        }
    }

    pub(crate) async fn suspend(&mut self, cx: &mut AsyncApp) -> Result<(), String> {
        self.window = None;
        cx.update(|cx| cx.request_windowing(WindowingRequest::Headless))
            .await
            .map_err(|error| error.to_string())
    }

    pub(crate) async fn show(
        &mut self,
        cx: &mut AsyncApp,
        hidden: bool,
    ) -> Result<WindowHandle<Clearway>, String> {
        if let Some(handle) = self.window {
            if !hidden {
                let _ = handle.update(cx, |_, window, _| {
                    if !window.is_window_active() {
                        window.activate_window();
                    }
                });
            }
            return Ok(handle);
        }
        if cx.update(|cx| cx.graphical_environment().is_none()) {
            let request = WindowingRequest::Windowed(GraphicalEnvironment::detect());
            cx.update(|cx| cx.request_windowing(request))
                .await
                .map_err(|e| e.to_string())?;
        }
        let preview = self.preview;
        let mut options = cx.update(|cx| {
            // Defer loading private font faces until the first desktop surface
            // opens so --silent tray residency keeps its minimal memory budget.
            crate::fonts::register(cx);
            window_options(cx, preview)
        });
        options.show = !hidden;
        options.focus = !hidden;
        let client = self.connection.client.clone();
        let metrics = self.connection.metrics.clone();
        let resume = self.resume.clone();
        let handle = cx
            .update(|cx| {
                cx.open_window(options, move |window, cx| {
                    cx.new(|cx| Clearway::new(client, metrics, resume, preview, window, cx))
                })
            })
            .await
            .map_err(|e| e.to_string())?;
        self.window = Some(handle);
        handle
            .update(cx, |view, window, cx| {
                if let Some(snapshot) = &self.snapshot {
                    view.event(Event::Snapshot(Box::new(snapshot.clone())), window, cx);
                }
                if let Some(message) = self.warning.take() {
                    view.event(Event::Warning(message), window, cx);
                }
                if !hidden && !preview && !window.is_window_active() {
                    window.activate_window();
                }
            })
            .map_err(|e| e.to_string())?;
        if !preview {
            self.connection.client.send(Command::Observe);
        }
        Ok(handle)
    }

    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) async fn seed(&mut self, cx: &mut AsyncApp) -> Result<(), String> {
        let first = self
            .connection
            .events
            .recv()
            .await
            .ok_or("missing fixture")?;
        assert!(matches!(first, Event::Snapshot(_)));
        self.receive(first, cx);
        self.resume.appearance.set(Appearance {
            motion: false,
            ..Default::default()
        });
        Ok(())
    }
    #[cfg(all(test, feature = "visual-tests"))]
    fn verify_headless_tray_reload_warning(&mut self, cx: &mut AsyncApp) {
        use crate::bridge::CommandError;
        assert!(self.window.is_none());
        assert!(self.resume.busy.get());
        let warning = "已保存，配置检查未通过";
        self.receive(Event::Done(Err(CommandError::Saved(warning))), cx);
        assert!(!self.resume.busy.get());
        assert_eq!(self.warning.take(), Some(warning));
    }

    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) async fn verify_closed(&mut self, cx: &mut AsyncApp) -> Result<(), String> {
        use mihomo_backend::config::RoutingMode;
        self.closed.try_recv().map_err(|e| e.to_string())?;
        assert_eq!(
            self.connection.client.current_scope(),
            TelemetryScope::default()
        );
        assert!(cx.update(|cx| cx.windows().is_empty()));
        // A failed reply can arrive before GPUI delivers the close notification.
        let failed = crate::bridge::CommandError::Failed("保存失败");
        self.receive(Event::Done(Err(failed)), cx);
        assert_eq!(self.warning.take(), Some(failed.message()));
        // Dispatch once with the stale handle before processing suspension,
        // then exercise the headless path without Shell or a live backend.
        let initial = summary(self.snapshot.as_ref().ok_or("missing snapshot")?);
        for action in [
            initial.tun.action(),
            TrayAction::Tun(initial.tun.checked),
            TrayAction::Proxy(!initial.proxy),
            TrayAction::Proxy(initial.proxy),
            TrayAction::Route(RoutingMode::Direct),
            TrayAction::Route(initial.mode),
        ] {
            self.apply(action, cx);
            assert!(self.resume.busy.get());
            if self.window.is_some() {
                self.suspend(cx).await?;
                assert!(cx.update(|cx| cx.graphical_environment().is_none()));
            }
            while self.resume.busy.get() {
                let event = self
                    .connection
                    .events
                    .recv()
                    .await
                    .ok_or("missing tray response")?;
                assert!(!matches!(event, Event::Done(Err(_))));
                // The preview saved the second TUN edit. Simulate a failed live reload.
                if action == TrayAction::Tun(initial.tun.checked) && matches!(event, Event::Done(_))
                {
                    self.verify_headless_tray_reload_warning(cx);
                } else {
                    self.receive(event, cx);
                }
            }
            let updated = summary(self.snapshot.as_ref().ok_or("missing tray snapshot")?);
            match action {
                TrayAction::Tun(value) => assert_eq!(updated.tun.checked, value),
                TrayAction::Proxy(value) => assert_eq!(updated.proxy, value),
                TrayAction::Route(mode) => assert_eq!(updated.mode, mode),
                _ => return Err("unexpected tray action".into()),
            }
        }
        assert!(cx.update(|cx| cx.windows().is_empty()));
        Ok(())
    }

    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) async fn forward_events(mut self, cx: &mut AsyncApp) {
        while let Some(event) = self.connection.events.recv().await {
            self.receive(event, cx);
        }
    }

    fn receive(&mut self, event: Event, cx: &mut AsyncApp) {
        if self.resume.exit_attempt.get().is_some()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.invalidates_exit(&event))
        {
            self.resume.exit_attempt.set(None);
        }
        match &event {
            Event::Snapshot(snapshot) => {
                if let Some(updater) = &self.updater {
                    updater.update(summary(snapshot));
                }
                self.snapshot = Some((**snapshot).clone());
            }
            Event::Catalogues(data) => {
                if let Some(snapshot) = &mut self.snapshot {
                    data.clone().apply(snapshot);
                }
            }
            Event::Progress(progress) => {
                if let Some(snapshot) = self.snapshot.as_mut() {
                    snapshot.update.clone_from(progress);
                    snapshot.update_known = true;
                }
            }
            Event::Background(job) => self.resume.background.set(*job),
            Event::Initial(prefs) => self.resume.appearance.set(*prefs),
            Event::Done(_) => self.resume.busy.set(false),
            _ => {}
        }
        // A close notification may still be queued when the reply arrives.
        let warning = retained_warning(self.warning, &event);
        if let Some(handle) = self.window
            && handle
                .update(cx, |view, window, cx| view.event(event, window, cx))
                .is_ok()
        {
            return;
        }
        self.warning = warning;
    }

    fn apply(&self, action: TrayAction, cx: &mut AsyncApp) {
        if self.resume.busy.get() {
            return;
        }
        let Some(command) = tray_command(action) else {
            return;
        };
        // A closed window can still have a queued close notification. Only
        // consume the command when GPUI actually enters the view callback.
        let mut pending = Some(command);
        if let Some(handle) = self.window {
            let _ = handle.update(cx, |view, _, cx| {
                if let Some(command) = pending.take() {
                    view.dispatch(Action::Refresh, command, cx);
                    cx.notify();
                }
            });
        }
        if let Some(command) = pending {
            let changes_exit = command.changes_exit();
            if self.connection.client.send(command) {
                if changes_exit {
                    self.resume.exit_attempt.set(None);
                }
                self.resume.busy.set(true);
            }
        }
    }

    async fn run(
        &mut self,
        mut actions: mpsc::UnboundedReceiver<TrayAction>,
        silent: bool,
        cx: &mut AsyncApp,
    ) -> Result<(), String> {
        if !silent {
            self.show(cx, false).await?;
        }
        let mut resident = self.updater.is_some();
        let mut deferred = std::collections::VecDeque::new();
        loop {
            let mut exit_input = None;
            tokio::select! {
                biased;
                _ = self.closed.recv() => {
                    if resident || !self.connection.client.accepts_commands() {
                        self.suspend(cx).await?;
                    } else {
                        exit_input = Some(exit::Input::AppOnly);
                    }
                }
                action = actions.recv(), if self.updater.is_some() => match action {
                    Some(TrayAction::Exit) => exit_input = Some(exit::Input::AppOnly),
                    Some(TrayAction::StopAndExit) => exit_input = Some(exit::Input::StopAndExit),
                    Some(TrayAction::Registered(true)) => resident = true,
                    Some(TrayAction::Registered(false)) | None => {
                        // Never strand an invisible instance without a working icon.
                        resident = false;
                        if action.is_none() { self.updater = None; }
                        self.show(cx, false).await?;
                        self.receive(Event::Warning("托盘不可用，关闭窗口将退出 Clearway"), cx);
                    }
                    Some(TrayAction::Show) => { self.show(cx, false).await?; }
                    Some(_) if !self.connection.client.accepts_commands() => {}
                    Some(change) if self.resume.busy.get() => deferred.push_back(change),
                    Some(change) => self.apply(change, cx),
                },
                event = self.connection.events.recv() => {
                    match event.ok_or("backend event channel closed")? {
                        Event::StopReply(result) => exit_input = Some(exit::Input::StopReply(result)),
                        event => self.receive(event, cx),
                    }
                }
            }
            if let Some(input) = exit_input {
                match self.connection.client.exit(input) {
                    exit::Effect::DrainAndExit | exit::Effect::ExitConfirmed => break,
                    exit::Effect::RequestStop | exit::Effect::Ignore => continue,
                    exit::Effect::Report(message) => {
                        self.show(cx, false).await?;
                        self.receive(Event::Warning(message), cx);
                    }
                }
            }
            if self.connection.client.accepts_commands()
                && !self.resume.busy.get()
                && let Some(change) = deferred.pop_front()
            {
                self.apply(change, cx);
            }
        }
        Ok(())
    }
}

pub(crate) fn launch(
    cx: &mut App,
    mut connection: Connection,
    updater: Option<Updater>,
    actions: mpsc::UnboundedReceiver<TrayAction>,
    silent: bool,
    failed: Rc<Cell<bool>>,
) {
    let preview = updater.is_none();
    let mut recovery = connection.recovery.take();
    let mut desktop = Desktop::new(cx, connection, updater, preview);
    // WindowsPlatform may exit the process inside WM_ENDSESSION. Run this
    // synchronously before returning the future, even with no open window.
    let emergency = cx.on_app_quit(move |_| {
        if let Some(recover) = recovery.as_mut().and_then(|rx| rx.try_recv().ok()) {
            recover();
        }
        std::future::ready(())
    });
    cx.spawn(async move |cx| {
        if let Err(error) = desktop.run(actions, silent, cx).await {
            failed.set(true);
            eprintln!("Clearway: {error}");
        }
        drop(emergency);
        desktop.connection.client.close();
        if let Some(handle) = desktop.window {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Options,
        bridge::{BackendBridge, State, Stream},
    };
    use clap::Parser;
    use mihomo_backend::config::RoutingMode;

    #[test]
    fn startup_arguments_keep_preview_independent() {
        let opts = Options::try_parse_from(["app", "--silent"]).unwrap();
        assert!(opts.silent && !opts.preview);
        assert!(
            Options::try_parse_from(["app", "--preview"])
                .unwrap()
                .preview
        );
        assert!(Options::try_parse_from(["app", "--preview", "--silent"]).is_err());
    }

    #[test]
    fn tray_exit_actions_bypass_ordinary_command_dispatch() {
        for action in [TrayAction::Exit, TrayAction::StopAndExit] {
            assert!(tray_command(action).is_none());
        }
    }

    #[test]
    fn tray_edits_preferences_and_reports_confirmed_runtime() {
        use mihomo_backend::lifecycle::{AppliedConfig, LiveRuntime};
        let mut snapshot = Snapshot::empty(State::Stopped);
        assert_eq!(summary(&snapshot).tooltip, "Clearway · 内核已停止");
        snapshot.state = State::Running;
        snapshot.port = Some(7890);
        snapshot.settings.runtime.tun.enable = true;
        snapshot.settings.runtime.mode = RoutingMode::Global;
        snapshot.settings.system_proxy_enabled = true;
        let projected = summary(&snapshot);
        assert_eq!(projected.tooltip, "Clearway · 已连接 (127.0.0.1:7890)");
        assert!(!projected.proxy && projected.tun.checked);
        assert!(!projected.tun.pending);
        assert_eq!(projected.mode, RoutingMode::Global);
        snapshot.applied = Some(AppliedConfig {
            digest: mihomo_backend::update::Sha256Digest([1; 32]),
            runtime: LiveRuntime {
                mode: RoutingMode::Direct,
                mixed_port: 7890.try_into().unwrap(),
                tun_enabled: false,
            },
        });
        snapshot.sync = crate::bridge::ConfigSync::Pending;
        let pending = summary(&snapshot);
        assert!(pending.pending && pending.tun.checked);
        assert!(pending.tun.pending);
        assert_eq!(pending.mode, RoutingMode::Global);
        assert!(
            pending
                .tooltip
                .contains("直连模式 · TUN 已关闭 · 有更改待应用")
        );
        snapshot.applied.as_mut().unwrap().runtime.tun_enabled = true;
        let mode_only = summary(&snapshot);
        assert!(mode_only.pending);
        assert!(!mode_only.tun.pending);
        snapshot.settings.runtime.tun.enable = false;
        let reversed = summary(&snapshot);
        assert!(!reversed.tun.checked && reversed.tooltip.contains("TUN 已开启"));
        assert!(reversed.tun.pending);
        snapshot.sync = crate::bridge::ConfigSync::Unknown;
        assert!(!summary(&snapshot).pending);
        assert!(summary(&snapshot).tooltip.contains("配置状态待确认"));
    }

    #[test]
    fn suspension_discards_transient_ui_but_keeps_navigation_and_appearance() {
        let (bridge, connection) = BackendBridge::start(Options {
            preview: true,
            ..Default::default()
        })
        .unwrap();
        let memory = Resume::default();
        memory.page.set(Page::Rules);
        memory.appearance.set(Appearance {
            mica: false,
            motion: true,
        });
        connection.client.scope(TelemetryScope {
            stream: Stream::Connections,
            visible: true,
            ..Default::default()
        });
        connection.client.suspend();
        assert_eq!(connection.client.current_scope(), TelemetryScope::default());
        let restored = memory.restore(true, true);
        assert_eq!(restored.page, Page::Rules);
        assert_eq!(restored.appearance, memory.appearance.get());
        assert!((restored.value(crate::model::Key::Page) - 1.).abs() < f32::EPSILON);
        bridge.shutdown().unwrap();
    }
}
