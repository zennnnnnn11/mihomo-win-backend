use super::Clearway;
use crate::{
    bridge::{Command, Inspection, State},
    diagnostics::{self, Load, Lookup, Operation, Source, Viewer},
    model::{Exit, ExitCheck, Key, Overlay, Page},
    motion::Pace,
};
use gpui::{ClipboardItem, Context, Window};
use std::time::Duration;
use tokio::sync::oneshot;

const EXIT_DEBOUNCE: Duration = Duration::from_millis(350);

impl Clearway {
    pub(super) fn reconcile_dns(&mut self, state: State) {
        if state != self.model.snapshot.state
            && let Overlay::Dns(lookup) = &mut self.model.overlay
        {
            lookup.invalidate();
            self.cancel_read();
        }
    }

    pub(super) fn copy_exit(&mut self, cx: &mut Context<Self>) {
        if let Exit::Ready(exit) = &self.model.exit {
            cx.write_to_clipboard(ClipboardItem::new_string(exit.ip.to_string()));
            self.report("已复制出口 IP", cx);
        }
    }

    pub(super) fn cancel_exit(&mut self) {
        self.exit_timer = None;
        self.exit_task = None;
        self.model.exit = Exit::Idle;
        self.resume.exit_attempt.set(None);
    }

    fn can_auto_check(&self) -> bool {
        self.visible
            && self.model.page == Page::Overview
            && self.model.hero_state() == State::Running
            && self.model.pending.is_none()
            && self.model.exit == Exit::Idle
            && self.resume.exit_attempt.get().is_none()
    }

    pub(super) fn reconcile_exit(&mut self, cx: &Context<Self>) {
        if (!self.visible || self.model.page != Page::Overview)
            && self.model.exit == Exit::Loading
            && self.resume.exit_attempt.get() == Some(ExitCheck::Auto)
        {
            // Dropping the receiver cancels the live probe. It already used
            // this route's attempt, unlike a cancelled debounce.
            self.exit_task = None;
            self.model.exit = Exit::Idle;
        }
        if !self.can_auto_check() {
            self.exit_timer = None;
        } else if self.exit_timer.is_none() {
            // Unrelated observations must not push back the route's deadline.
            let timer = cx.background_executor().timer(EXIT_DEBOUNCE);
            self.exit_timer = Some(cx.spawn(async move |this, cx| {
                timer.await;
                if let Some(view) = this.upgrade() {
                    view.update(cx, |view, cx| {
                        view.exit_timer = None;
                        if view.can_auto_check() {
                            view.check_exit(ExitCheck::Auto, cx);
                            cx.notify();
                        }
                    });
                }
            }));
        }
    }

    pub(super) fn check_exit(&mut self, source: ExitCheck, cx: &mut Context<Self>) {
        self.exit_timer = None;
        if self.model.hero_state() != State::Running || self.model.exit == Exit::Loading {
            return;
        }
        self.resume.exit_attempt.set(Some(source));
        let (tx, rx) = oneshot::channel();
        if !self.client.send(Command::Inspect(Inspection::Exit(tx))) {
            self.exit_failed(source, "后台连接已关闭", cx);
            return;
        }
        self.model.exit = Exit::Loading;
        self.exit_task = Some(cx.spawn(async move |this, cx| {
            let result = match rx.await {
                Ok(reply) => reply,
                Err(_) => Err("后台连接已关闭"),
            };
            if let Some(view) = this.upgrade() {
                view.update(cx, |view, cx| {
                    view.exit_task = None;
                    match result {
                        Ok(exit) => view.model.exit = Exit::Ready(exit),
                        Err(message) => view.exit_failed(source, message, cx),
                    }
                    cx.notify();
                });
            }
        }));
    }

    fn exit_failed(&mut self, source: ExitCheck, message: &'static str, cx: &Context<Self>) {
        self.model.exit = Exit::Idle;
        if source == ExitCheck::Manual {
            self.report(message, cx);
        }
    }

    pub(crate) fn copy_log(
        &mut self,
        entry: &mihomo_backend::controller::LogEntry,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(crate::format::log_line(entry)));
        self.report("已复制日志", cx);
        cx.notify();
    }

    pub(super) fn copy_logs(&mut self, cx: &mut Context<Self>) {
        let text = self
            .model
            .desk
            .monitor
            .logs
            .iter()
            .filter_map(|&i| self.model.metrics.logs.get(i))
            .map(|entry| crate::format::log_line(entry))
            .collect::<Vec<_>>()
            .join("\r\n");
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.report("已复制全部日志", cx);
        }
    }

    pub(super) fn copy_details(&mut self, cx: &mut Context<Self>) {
        if let Overlay::Connection(detail) = &self.model.overlay {
            let text = crate::pages::connection::report(detail);
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.report("已复制连接详情", cx);
        }
    }

    pub(crate) fn cancel_read(&mut self) {
        // Dropping the foreground task drops the receiver, including any
        // unconsumed reply. An older lookup can never overwrite a new one.
        self.read_task = None;
        self.scroll.inspection.reset();
    }

    fn read<T: 'static>(
        &mut self,
        request: Inspection,
        receiver: oneshot::Receiver<Result<T, &'static str>>,
        apply: impl FnOnce(&mut Overlay, Load<T>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.cancel_read();
        self.client.send(Command::Inspect(request));
        self.read_task = Some(cx.spawn(async move |this, cx| {
            let reply = receiver
                .await
                .unwrap_or(Err("后台连接不可用，请稍后重试。"));
            let _ = this.update(cx, |view, cx| {
                apply(&mut view.model.overlay, reply.into());
                cx.notify();
            });
        }));
    }

    fn load_config(&mut self, source: Source, cx: &mut Context<Self>) {
        let Overlay::Viewer(viewer) = &mut self.model.overlay else {
            return;
        };
        let old = viewer.source;
        if old == source && matches!(viewer.data, Load::Loading | Load::Ready(_)) {
            return;
        }
        let target = viewer.name.clone();
        if source != Source::Base && target.is_none() {
            return;
        }
        viewer.source = source;
        if source == Source::Base {
            viewer.data = Load::Ready(diagnostics::Document::new(
                mihomo_config::DESKTOP_BASE_YAML.to_owned(),
            ));
            self.cancel_read();
            self.model
                .glide(Key::Source, Pace::Control, old.pos(), source.pos());
            return;
        }
        let Some(name) = target else {
            return;
        };
        viewer.data = Load::Loading;
        let (tx, rx) = oneshot::channel();
        let request = Inspection::Config(name, source, tx);
        self.model
            .glide(Key::Source, Pace::Control, old.pos(), source.pos());
        self.read(
            request,
            rx,
            move |overlay, data| {
                if let Overlay::Viewer(viewer) = overlay
                    && viewer.source == source
                {
                    viewer.data = data;
                }
            },
            cx,
        );
    }

    fn open_viewer(
        &mut self,
        index: usize,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self.model.snapshot.library.get(index) else {
            return;
        };
        self.model.open_overlay(Overlay::Viewer(Viewer {
            name: Some(profile.name.clone()),
            display: profile.display.clone(),
            source,
            data: Load::Idle,
        }));
        self.fields.viewer_focus.focus(window, cx);
        self.load_config(source, cx);
    }

    fn query(&mut self, cx: &mut Context<Self>) {
        let Overlay::Dns(lookup) = &mut self.model.overlay else {
            return;
        };
        let Some(name) = lookup.begin(
            self.fields.domain.read(cx).text(),
            self.model.snapshot.state == State::Running,
        ) else {
            return;
        };
        let kind = lookup.kind;
        let (tx, rx) = oneshot::channel();
        let request = Inspection::Dns(name, kind, tx);
        self.read(
            request,
            rx,
            move |overlay, data| {
                if let Overlay::Dns(lookup) = overlay
                    && lookup.kind == kind
                {
                    lookup.data = data;
                }
            },
            cx,
        );
    }

    pub(super) fn inspect(&mut self, op: Operation, window: &mut Window, cx: &mut Context<Self>) {
        match op {
            Operation::View(index) => self.open_viewer(index, Source::Effective, window, cx),
            Operation::ViewSource(index, source) => self.open_viewer(index, source, window, cx),
            Operation::ViewBase => {
                self.model.open_overlay(Overlay::Viewer(Viewer {
                    name: None,
                    display: "黄金配置底座".into(),
                    source: Source::Base,
                    data: Load::Idle,
                }));
                self.fields.viewer_focus.focus(window, cx);
                self.load_config(Source::Base, cx);
            }
            Operation::Source(source) => self.load_config(source, cx),
            Operation::Dns => {
                self.model.open_overlay(Overlay::Dns(Lookup::default()));
                self.fields.domain.read(cx).focus.clone().focus(window, cx);
            }
            Operation::Kind(kind) => {
                if let Overlay::Dns(lookup) = &mut self.model.overlay
                    && lookup.kind != kind
                {
                    lookup.kind = kind;
                    lookup.invalidate();
                    self.cancel_read();
                }
            }
            Operation::Query => self.query(cx),
            Operation::Copy | Operation::CopyAnswer(_) => {
                let text = match &self.model.overlay {
                    Overlay::Viewer(Viewer {
                        data: Load::Ready(doc),
                        ..
                    }) => doc.text.clone(),
                    Overlay::Dns(Lookup {
                        data: Load::Ready(response),
                        ..
                    }) => {
                        if let Operation::CopyAnswer(i) = op {
                            let Some(record) = response.answers.get(i) else {
                                return;
                            };
                            diagnostics::answer(record)
                        } else {
                            diagnostics::report(response)
                        }
                    }
                    _ => return,
                };
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.report("已复制到剪贴板", cx);
            }
        }
    }
}
