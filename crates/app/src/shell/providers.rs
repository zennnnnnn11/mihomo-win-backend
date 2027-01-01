use super::Meridian;
use crate::{
    bridge::{
        Command, Snapshot, State,
        providers::{Job, Kind},
    },
    model::{Action, Overlay, Page},
};
use gpui::{Context, Window};

impl Meridian {
    fn provider_scope(&self) -> Option<Kind> {
        match self.model.page {
            Page::Rules if self.model.desk.rule_view == 1 => Some(Kind::Rules),
            Page::Proxies => Some(Kind::Proxies),
            _ => None,
        }
    }
    pub(super) fn load_visible_providers(&self) {
        if let Some(kind) = self.provider_scope()
            && self.model.snapshot.state == State::Running
        {
            self.client.send(Command::LoadProviders(kind));
        }
    }
    // React to invalidation edges only. An empty list or a read failure is
    // a completed request and must never turn into a snapshot feedback loop.
    pub(super) fn reload_providers(&self, next: &Snapshot) {
        let previous = &self.model.snapshot;
        if let Some(kind) = self.provider_scope()
            && next.state == State::Running
            && next.providers.missing(kind)
            && (previous.state != State::Running || !previous.providers.missing(kind))
        {
            self.client.send(Command::LoadProviders(kind));
        }
    }
    pub(super) fn provider_sheet(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Action::Providers => {
                self.scroll.form.reset();
                self.model.open_overlay(Overlay::Providers);
                self.fields.viewer_focus.focus(window, cx);
                if matches!(
                    self.model.snapshot.providers.proxies,
                    crate::bridge::providers::List::Failed(_)
                ) {
                    self.load_visible_providers();
                }
            }
            Action::Probe => {
                self.scroll.form.reset();
                self.fields
                    .reset_probe(&self.model.snapshot.settings.delay_probe, cx);
                self.model.open_overlay(Overlay::Probe);
                self.fields
                    .probe_url
                    .read(cx)
                    .focus
                    .clone()
                    .focus(window, cx);
            }
            Action::ResetProbe | Action::SaveProbe
                if matches!(self.model.overlay, Overlay::Probe) =>
            {
                if action == Action::ResetProbe {
                    self.fields.reset_probe(
                        &mihomo_backend::controller::DelayProbeOverride::default(),
                        cx,
                    );
                }
                if let Ok(probe) = self.fields.probe(cx) {
                    self.dispatch(action, Command::SaveProbe(probe), cx);
                }
            }
            _ => {}
        }
    }
    pub(super) fn finish_maintenance(
        &mut self,
        action: Option<Action>,
        ok: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !ok {
            return;
        }
        match action {
            Some(Action::SaveProbe | Action::ResetProbe)
                if matches!(self.model.overlay, Overlay::Probe)
                    && self.fields.probe(cx).as_ref()
                        == Ok(&self.model.snapshot.settings.delay_probe) =>
            {
                self.close_sheet(window, cx);
            }
            Some(Action::Maintain(Job::Health(_))) => self.model.refreshed(),
            _ => {}
        }
    }
}
