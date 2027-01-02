//! Window-owned drafts, cancellable reads and short-lived compiler diagnostics.
//! Only serial mutations go through the ordinary pending/Done path.
use super::{Action, Clearway, Command, Page};
use crate::{
    bridge::{
        CommandError, CommandResult, EditorData, Inspection, Snapshot,
        catalog::{Profile, ProfileOp},
    },
    diagnostics::Operation,
    pipeline::{Control, Editor, Effect, Input, Layer, Load, ModeGate, Ticket},
};
use gpui::{App, Context, FocusHandle, KeyDownEvent, Task, Window};
use mihomo_backend::{ConfigName, ProfileRevision};
use mihomo_config::OverrideDiagnostics;
use std::{sync::Arc, time::Duration};
use tokio::sync::oneshot;

struct Submission {
    revision: u64,
    clear: bool,
    local: Option<(Ticket, oneshot::Receiver<ProfileRevision>)>,
}

pub(crate) struct Pipeline {
    pub(crate) editor: Editor,
    pub(crate) expanded: Option<Layer>,
    pub(crate) picker: bool,
    pub(crate) clear: Option<Layer>,
    pub(crate) summary: Option<String>,
    pub(crate) hints: OverrideDiagnostics,
    pub(crate) trigger_focus: FocusHandle,
    pub(crate) picker_focus: FocusHandle,
    pub(crate) highlighted: Option<usize>,
    last_active: Option<ConfigName>,
    bound: Option<Arc<ProfileRevision>>,
    mode_flight: Option<Arc<ProfileRevision>>,
    read: Option<Task<()>>,
    check: Option<Task<()>>,
    observed: [u64; 2],
    submitted: Option<Submission>,
}

impl Pipeline {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            editor: Editor::default(),
            expanded: None,
            picker: false,
            clear: None,
            summary: None,
            hints: OverrideDiagnostics::default(),
            trigger_focus: cx.focus_handle().tab_stop(true),
            picker_focus: cx.focus_handle(),
            highlighted: None,
            last_active: None,
            bound: None,
            mode_flight: None,
            read: None,
            check: None,
            observed: [0; 2],
            submitted: None,
        }
    }

    pub(crate) fn switching_mode(&self) -> bool {
        self.mode_flight.is_some()
    }

    pub(crate) fn mode_gate(
        &self,
        model: &crate::model::AppModel,
        fields: &crate::fields::Fields,
        cx: &App,
    ) -> ModeGate {
        let selected = self.selected(&model.snapshot);
        let revision = selected.and_then(|p| p.revision.as_ref());
        ModeGate {
            current: selected.map(|p| p.mode),
            state: model.snapshot.state,
            load: self.editor.load,
            bound: revision.is_some_and(|r| {
                Some(r) == self.bound.as_ref()
                    && Some(&r.metadata.config) == self.editor.target.as_ref()
            }),
            drafts: [
                fields.yaml.read(cx).dirty(),
                self.editor.dirty || fields.profile_yaml.read(cx).dirty(),
            ],
            busy: model.pending.is_some()
                || self.editor.saving()
                || self.switching_mode()
                || model.snapshot.profiles.is_none()
                || !model.snapshot.settings_readable,
            confirming: self.clear.is_some() || self.editor.switch.is_some(),
        }
    }

    pub(crate) fn selected<'a>(&self, snapshot: &'a Snapshot) -> Option<&'a Profile> {
        let name = self.editor.target.as_ref()?;
        snapshot.library.iter().find(|p| p.name == *name)
    }
}

impl Clearway {
    pub(crate) fn yaml_changed(&mut self, cx: &mut Context<Self>) {
        let local = self.fields.profile_yaml.read(cx);
        let revisions = [self.fields.yaml.read(cx).revision(), local.revision()];
        if revisions != self.pipeline.observed {
            if self.pipeline.observed[1] != revisions[1] && local.dirty() {
                self.pipeline.editor.step(Input::Edit);
            }
            if let Some(layer) = self.pipeline.clear
                && self.pipeline.observed[layer as usize] != revisions[layer as usize]
            {
                self.pipeline.clear = None;
            }
            self.pipeline.observed = revisions;
            self.schedule_diagnostics(cx);
        }
        cx.notify();
    }

    pub(super) fn schedule_diagnostics(&mut self, cx: &mut Context<Self>) {
        self.pipeline.hints = OverrideDiagnostics::default();
        self.pipeline.check = None;
        if self.model.page != Page::Pipeline || self.pipeline.expanded.is_none() {
            return;
        }
        let timer = cx.background_executor().timer(Duration::from_millis(280));
        self.pipeline.check = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let Some(view) = this.upgrade() else {
                return;
            };
            // Clone only after a quiet period. Never parse YAML during paint.
            let (global, local, settings) = view.read_with(cx, |v, cx| {
                let text = |f: &gpui::Entity<crate::text_field::TextField>| {
                    let text = f.read(cx).text();
                    (!text.trim().is_empty()).then(|| text.to_owned())
                };
                (
                    text(&v.fields.yaml),
                    text(&v.fields.profile_yaml),
                    v.model.snapshot.settings.runtime.clone(),
                )
            });
            drop(view);
            let result = cx
                .background_executor()
                .spawn(async move {
                    mihomo_config::override_diagnostics(
                        global.as_deref(),
                        local.as_deref(),
                        &settings,
                    )
                })
                .await;
            if let Some(view) = this.upgrade() {
                view.update(cx, |v, cx| {
                    v.pipeline.hints = result;
                    cx.notify();
                });
            }
        }));
    }

    fn reset_editor(&mut self, cx: &mut App) {
        if self.pipeline.clear == Some(Layer::Profile) {
            self.pipeline.clear = None;
        }
        self.pipeline.read = None;
        self.pipeline.bound = None;
        self.pipeline.summary = None;
        self.fields
            .profile_yaml
            .update(cx, |f, cx| f.reset(String::new(), cx));
    }

    fn editor_effect(&mut self, effect: Effect, cx: &mut Context<Self>) {
        match effect {
            Effect::Reset => self.reset_editor(cx),
            Effect::Read(ticket) => {
                self.model.clear_feedback();
                self.reset_editor(cx);
                self.pipeline.bound = self
                    .pipeline
                    .selected(&self.model.snapshot)
                    .and_then(|p| p.revision.clone());
                let (tx, rx) = oneshot::channel();
                if !self.client.send(Command::Inspect(Inspection::Editor(
                    ticket.name.clone(),
                    tx,
                ))) {
                    self.pipeline.editor.step(Input::Loaded(ticket, false));
                    return;
                }
                self.pipeline.read = Some(cx.spawn(async move |this, cx| {
                    let result = rx.await;
                    if let Some(view) = this.upgrade() {
                        view.update(cx, |v, cx| {
                            let data = match result {
                                Ok(Ok(data)) => Some(data),
                                Ok(Err(_)) | Err(_) => None,
                            };
                            v.editor_loaded(ticket, data, cx);
                        });
                    }
                }));
            }
            Effect::Keep | Effect::Bind | Effect::Write(_) | Effect::Accept => {}
        }
    }

    fn editor_loaded(&mut self, ticket: Ticket, data: Option<EditorData>, cx: &mut Context<Self>) {
        let data = data.filter(|data| {
            data.revision.metadata.config == ticket.name
                && self.pipeline.bound.as_deref() == Some(&data.revision)
        });
        if self
            .pipeline
            .editor
            .step(Input::Loaded(ticket, data.is_some()))
            == Effect::Bind
            && let Some(data) = data
        {
            self.pipeline.summary = Some(data.summary);
            self.fields.profile_yaml.update(cx, |f, cx| {
                f.reset(data.text.unwrap_or_else(String::new), cx);
            });
        }
        cx.notify();
    }

    // Only snapshots produce activation edges. Navigation and write completion
    // can reconcile the same snapshot again without replaying a blocked edge.
    pub(super) fn observe_pipeline(&mut self, cx: &mut Context<Self>) {
        let s = &self.model.snapshot;
        if s.profiles.is_none() || !(s.settings_readable || s.applied.is_some()) {
            return;
        }
        let Some(active) = s.settings.active_profile.as_ref() else {
            self.pipeline.last_active = None;
            return;
        };
        if s.active_profile().is_none() {
            return;
        }
        let editor = &self.pipeline.editor;
        let follow = editor.follow_active(
            self.pipeline.last_active.as_ref(),
            active,
            self.fields.profile_yaml.read(cx).dirty(),
            self.pipeline.switching_mode(),
        );
        self.pipeline
            .last_active
            .clone_from(&s.settings.active_profile);
        // Delay the initial editor read until Pipeline is first visited.
        if follow && editor.target.is_some() && editor.target.as_ref() != Some(active) {
            let effect = self.pipeline.editor.step(Input::Select(active.clone()));
            self.editor_effect(effect, cx);
        }
    }

    pub(super) fn reconcile_pipeline(&mut self, cx: &mut Context<Self>) {
        let s = &self.model.snapshot;
        if self.pipeline.switching_mode() || self.pipeline.editor.saving() || s.profiles.is_none() {
            return;
        }
        if let Some(name) = &self.pipeline.editor.switch
            && !s.library.iter().any(|p| &p.name == name)
        {
            self.pipeline.editor.step(Input::Cancel);
            self.pipeline.clear = None;
        }
        if let Some(p) = self.pipeline.selected(s) {
            if p.revision != self.pipeline.bound || self.pipeline.editor.load == Load::Missing {
                let effect = self.pipeline.editor.step(Input::Changed);
                self.editor_effect(effect, cx);
            }
            return;
        }
        if self.pipeline.editor.target.is_some() {
            let effect = self.pipeline.editor.step(Input::Deleted);
            self.editor_effect(effect, cx);
        }
        if self.model.page == Page::Pipeline
            && self.pipeline.editor.target.is_none()
            && let Some(p) = self
                .model
                .snapshot
                .active_profile()
                .or_else(|| self.model.snapshot.library.first())
        {
            let effect = self.pipeline.editor.step(Input::Select(p.name.clone()));
            self.editor_effect(effect, cx);
        }
    }

    pub(crate) fn dismiss_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.pipeline.picker {
            self.pipeline.picker = false;
            self.scroll.picker.cancel_glide();
            if self.pipeline.picker_focus.is_focused(w) {
                self.pipeline.trigger_focus.focus(w, cx);
            }
            cx.notify();
        }
    }

    fn toggle_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.pipeline.picker {
            self.dismiss_picker(w, cx);
            return;
        }
        let rows = &self.model.snapshot.library;
        if self.model.page != Page::Pipeline || self.model.blocks_page() || rows.is_empty() {
            return;
        }
        self.scroll.pipeline.cancel_glide();
        self.scroll.picker.reset();
        self.pipeline.highlighted = None;
        if let Some(i) = rows
            .iter()
            .position(|p| Some(&p.name) == self.pipeline.editor.target.as_ref())
        {
            self.scroll.picker.reveal_row(i);
        }
        self.pipeline.picker = true;
        self.pipeline.picker_focus.focus(w, cx);
    }

    pub(crate) fn picker_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let rows = &self.model.snapshot.library;
        if !self.pipeline.picker || rows.is_empty() || self.model.blocks_page() {
            return;
        }
        let key = &e.keystroke;
        let selected = rows
            .iter()
            .position(|p| Some(&p.name) == self.pipeline.editor.target.as_ref());
        let current = self.pipeline.highlighted;
        let next = match key.key.as_str() {
            "enter" => {
                if let Some(i) = current.or(selected) {
                    self.activate(Action::Pipeline(Control::Select(i)), w, cx);
                }
                cx.stop_propagation();
                return;
            }
            "tab" if key.modifiers.shift => current.map_or(rows.len() - 1, |i| i.saturating_sub(1)),
            "tab" => current.map_or(0, |i| (i + 1).min(rows.len() - 1)),
            "up" => current
                .or(selected)
                .map_or(rows.len() - 1, |i| i.saturating_sub(1)),
            "down" => current
                .or(selected)
                .map_or(0, |i| (i + 1).min(rows.len() - 1)),
            _ => return,
        };
        self.pipeline.highlighted = Some(next);
        self.scroll.picker.reveal_row(next);
        cx.stop_propagation();
        cx.notify();
    }

    // Freeze the binding through the worker's snapshot-before-Done interval.
    // The revision includes the stable name. Never accept a YAML draft here.
    pub(super) fn dispatch_profile(
        &mut self,
        action: Action,
        op: ProfileOp,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let binding = match &op {
            ProfileOp::Edit {
                name,
                mode: Some(_),
                ..
            } => self
                .pipeline
                .bound
                .clone()
                .filter(|r| r.metadata.config == *name),
            _ => None,
        };
        if binding.is_some() {
            w.blur(cx);
            self.dismiss_picker(w, cx);
        }
        self.dispatch(action, Command::Profile(Box::new(op)), cx);
        if self.model.pending == Some(action) {
            self.pipeline.mode_flight = binding;
        }
    }

    pub(super) fn finish_mode(&mut self, cx: &mut Context<Self>) {
        // Account for any queued text-service delivery before a changed
        // revision can reset the editor.
        self.yaml_changed(cx);
        self.pipeline.mode_flight = None;
        self.reconcile_pipeline(cx);
    }

    pub(super) fn pipeline_control(&mut self, op: Control, w: &mut Window, cx: &mut Context<Self>) {
        self.yaml_changed(cx);
        if let Control::SetMode(next) = op {
            let gate = self.pipeline.mode_gate(&self.model, &self.fields, cx);
            if self.model.page == Page::Pipeline
                && !self.model.blocks_page()
                && gate.allows(next)
                && let Some(name) = self.pipeline.editor.target.clone()
            {
                self.dispatch_profile(
                    Action::Pipeline(op),
                    ProfileOp::Edit {
                        name,
                        display: None,
                        mode: Some(next),
                        patch: None,
                    },
                    w,
                    cx,
                );
            }
            return;
        }
        let clear = self.pipeline.clear.take();
        if op != Control::Picker {
            self.dismiss_picker(w, cx);
        }
        match op {
            Control::Picker => self.toggle_picker(w, cx),
            Control::Open(i) | Control::Select(i) => {
                self.scroll.pipeline.cancel_glide();
                let Some(p) = self.model.snapshot.library.get(i) else {
                    return;
                };
                let effect = self.pipeline.editor.step(Input::Select(p.name.clone()));
                self.editor_effect(effect, cx);
                if matches!(op, Control::Open(_)) {
                    self.pipeline.expanded = Some(Layer::Profile);
                    self.scroll.pipeline.reset();
                    self.navigate(Page::Pipeline, w, cx);
                }
            }
            Control::Toggle(layer) => {
                w.blur(cx);
                self.pipeline.expanded = (self.pipeline.expanded != Some(layer)).then_some(layer);
                self.scroll.pipeline.cancel_glide();
            }
            Control::View => {
                if let Some(i) = self
                    .model
                    .snapshot
                    .library
                    .iter()
                    .position(|p| Some(&p.name) == self.pipeline.editor.target.as_ref())
                {
                    self.inspect(Operation::View(i), w, cx);
                }
            }
            Control::ViewSource(source) => {
                if let Some(i) = self
                    .model
                    .snapshot
                    .library
                    .iter()
                    .position(|p| Some(&p.name) == self.pipeline.editor.target.as_ref())
                {
                    self.inspect(Operation::ViewSource(i, source), w, cx);
                } else if source == crate::diagnostics::Source::Base {
                    self.inspect(Operation::ViewBase, w, cx);
                }
            }
            Control::Cancel => {
                if clear.is_none() {
                    self.pipeline.editor.step(Input::Cancel);
                }
            }
            Control::Discard => {
                let effect = self.pipeline.editor.step(Input::Discard);
                self.editor_effect(effect, cx);
                self.reconcile_pipeline(cx);
            }
            Control::Retry => {
                if !self.client.send(Command::Observe) {
                    self.report("后台连接已关闭", cx);
                    return;
                }
                let effect = self.pipeline.editor.step(Input::Changed);
                self.editor_effect(effect, cx);
            }
            Control::Clear(layer) => self.pipeline.clear = Some(layer),
            Control::ConfirmClear(layer) if clear == Some(layer) => self.save_yaml(layer, true, cx),
            Control::ConfirmClear(_) | Control::SetMode(_) => {}
            Control::Save(layer) => self.save_yaml(layer, false, cx),
            Control::SaveAndSwitch => self.save_yaml(Layer::Profile, false, cx),
        }
        if matches!(
            op,
            Control::Toggle(_) | Control::Open(_) | Control::Select(_)
        ) {
            self.schedule_diagnostics(cx);
        }
    }

    fn save_yaml(&mut self, layer: Layer, clear: bool, cx: &mut Context<Self>) {
        if self.model.pending.is_some() {
            return;
        }
        let (field, configured) = match layer {
            Layer::Global => (
                &self.fields.yaml,
                self.model.snapshot.settings.override_yaml.is_some(),
            ),
            Layer::Profile => (
                &self.fields.profile_yaml,
                self.pipeline
                    .bound
                    .as_ref()
                    .is_some_and(|r| r.override_sha256.is_some()),
            ),
        };
        let field = field.read(cx);
        if !clear && let Some(error) = field.limit_error() {
            self.report(error, cx);
            return;
        }
        if !clear && configured && field.text().trim().is_empty() {
            self.pipeline.clear = Some(layer);
            return;
        }
        let yaml = (!clear && !field.text().trim().is_empty()).then(|| field.text().to_owned());
        let mut submitted = Submission {
            revision: field.revision(),
            clear: yaml.is_none(),
            local: None,
        };
        let op = match layer {
            Layer::Global => ProfileOp::Override(yaml),
            Layer::Profile => {
                let Some(expected) = self.pipeline.bound.clone() else {
                    return;
                };
                if self.pipeline.editor.target.as_ref() != Some(&expected.metadata.config) {
                    return;
                }
                let input = if self.pipeline.editor.switch.is_some() {
                    Input::SaveAndSwitch
                } else {
                    Input::Save
                };
                let Effect::Write(ticket) = self.pipeline.editor.step(input) else {
                    return;
                };
                let (committed, rx) = oneshot::channel();
                submitted.local = Some((ticket, rx));
                ProfileOp::Independent {
                    expected,
                    yaml,
                    committed,
                }
            }
        };
        self.pipeline.submitted = Some(submitted);
        self.dispatch(
            Action::Pipeline(Control::Save(layer)),
            Command::Profile(Box::new(op)),
            cx,
        );
        if self.model.pending.is_none() {
            self.finish_pipeline(Err(CommandError::Failed("后台连接已关闭")), cx);
        }
    }

    pub(super) fn finish_pipeline(&mut self, result: CommandResult, cx: &mut Context<Self>) {
        let Some(submitted) = self.pipeline.submitted.take() else {
            return;
        };
        let saved = match result {
            Ok(_) | Err(CommandError::Saved(_)) => true,
            Err(CommandError::Failed(_)) => false,
        };
        let field = if let Some((ticket, mut rx)) = submitted.local {
            if self.fields.profile_yaml.read(cx).revision() != submitted.revision {
                self.pipeline.editor.step(Input::Edit);
            }
            let effect = self.pipeline.editor.step(Input::Saved(ticket, saved));
            if saved {
                // A partial live failure has no returned revision. Reconcile
                // through a fresh read, retaining any subsequent draft.
                self.pipeline.bound = match rx.try_recv() {
                    Ok(rev) => Some(Arc::new(rev)),
                    Err(_) => None,
                };
            }
            if effect != Effect::Accept {
                self.editor_effect(effect, cx);
                self.reconcile_pipeline(cx);
                return;
            }
            &self.fields.profile_yaml
        } else {
            &self.fields.yaml
        };
        if saved {
            field.update(cx, |f, cx| {
                if f.revision() == submitted.revision {
                    if submitted.clear {
                        f.reset(String::new(), cx);
                    } else {
                        f.accept();
                    }
                }
            });
        }
        self.reconcile_pipeline(cx);
    }
}
