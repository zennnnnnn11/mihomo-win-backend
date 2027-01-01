use super::Meridian;
use crate::{
    bridge::{
        Command,
        catalog::{Probe, ProfileOp, Remote, slug},
    },
    model::{Action, Key, Overlay},
    motion::Pace,
    workspace::{Confirm, Desk, EditTarget, ImportSource, Strip, Task},
};
use gpui::{Context, PathPromptOptions, Window};
use mihomo_backend::{SubscriptionImportOptions, SubscriptionOptionsPatch};
use std::path::PathBuf;

fn interval_minutes(text: &str, stored: Option<u64>) -> Result<Option<u64>, &'static str> {
    let value = text.trim();
    if value.is_empty() {
        return Ok(None);
    }
    // A CLI override below the scheduling floor is valid on disk. Leave it
    // untouched when editing another field.
    value
        .parse::<u64>()
        .ok()
        .filter(|&v| {
            Some(v) == stored
                || v >= mihomo_subscription::SubscriptionSchedule::MIN_INTERVAL_MINUTES
        })
        .map(Some)
        .ok_or("更新间隔至少为 15 分钟")
}

fn subscription_url(text: &str) -> Result<String, &'static str> {
    let url = text.trim();
    mihomo_subscription::SubscriptionUrl::parse(url)
        .map_err(|_| "请输入有效的 HTTP 或 HTTPS 订阅链接")?;
    Ok(url.to_owned())
}

fn subscription_patch(
    r: &Remote,
    d: &Desk,
    url: &str,
    interval: &str,
) -> Result<Option<SubscriptionOptionsPatch>, &'static str> {
    let url = (!url.trim().is_empty())
        .then(|| subscription_url(url))
        .transpose()?;
    let interval = interval_minutes(interval, r.interval)?;
    let strategy = Desk::STRATEGIES[d.strategy];
    let patch = SubscriptionOptionsPatch {
        url,
        proxy_strategy: (r.strategy != strategy).then_some(strategy),
        auto_update: (r.auto != d.automatic).then_some(d.automatic),
        accept_invalid_certs: (r.insecure != d.insecure).then_some(d.insecure),
        update_interval_minutes: (r.interval != interval).then_some(interval),
        ..Default::default()
    };
    let changed = patch.url.is_some()
        || patch.proxy_strategy.is_some()
        || patch.auto_update.is_some()
        || patch.accept_invalid_certs.is_some()
        || patch.update_interval_minutes.is_some();
    Ok(changed.then_some(patch))
}

impl Meridian {
    pub(super) fn close_sheet(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.model.drawer() {
            self.model.reset_overlay();
            self.release_sheet(w, cx);
        }
    }

    pub(super) fn release_sheet(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.scroll.cancel();
        self.cancel_read();
        self.fields.reset_probe(
            &mihomo_backend::controller::DelayProbeOverride::default(),
            cx,
        );
        self.scroll.form.reset();
        self.model.desk.edit = None;
        self.fields
            .domain
            .update(cx, |field, cx| field.reset(String::new(), cx));
        self.fields
            .search
            .update(cx, |field, cx| field.reset(String::new(), cx));
        self.model.desk.error = None;
        self.model.reset_options();
        self.fields.clear_import(cx);
        w.blur(cx);
    }
    fn open_sheet(&mut self, idx: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        self.scroll.form.reset();
        self.model.reset_options();
        let p = idx.and_then(|i| self.model.snapshot.library.get(i));
        if idx.is_some() && p.is_none() {
            self.report("配置已变化，请重新打开", cx);
            return;
        }
        let r = p.and_then(|p| p.remote.as_ref());
        let d = &mut self.model.desk;
        d.mode = p.map_or(mihomo_backend::ProfileMode::ExtractNodes, |p| p.mode);
        d.edit = p.map(|p| EditTarget {
            name: p.name.clone(),
            remote: r.is_some(),
        });
        d.automatic = r.is_none_or(|r| r.auto);
        d.insecure = r.is_some_and(|r| r.insecure);
        d.strategy = r
            .and_then(|r| Desk::STRATEGIES.iter().position(|s| *s == r.strategy))
            .unwrap_or_default();
        d.error = None;
        d.confirm = Confirm::None;
        self.fields.clear_import(cx);
        if let Some(profile) = p {
            self.fields
                .display
                .update(cx, |e, cx| e.reset(profile.display.clone(), cx));
        }
        if let Some(interval) = r.and_then(|r| r.interval) {
            self.fields
                .interval
                .update(cx, |e, cx| e.reset(interval.to_string(), cx));
        }
        self.model.open_overlay(Overlay::Profile);
        let focus = if idx.is_some() {
            &self.fields.display
        } else {
            &self.fields.url
        };
        focus.read(cx).focus.clone().focus(w, cx);
    }
    fn submit_links(&self, cx: &Context<Self>) -> Result<ProfileOp, &'static str> {
        let f = &self.fields;
        let links = f.links.read(cx);
        if let Some(msg) = links.limit_error() {
            return Err(msg);
        }
        let text = links.text();
        if text.trim().is_empty() {
            return Err("请粘贴节点链接或 Base64 编码的节点列表");
        }
        let display = f.links_display.read(cx).text().trim();
        if display.contains("://") {
            return Err("请使用名称，不要在此输入链接");
        }
        let name = slug(
            f.links_slug.read(cx).text(),
            display,
            &self.model.snapshot.library,
        )?;
        Ok(ProfileOp::ShareLinks {
            name,
            display: (!display.is_empty()).then(|| display.to_owned()),
            text: text.to_owned(),
        })
    }
    fn submit_edit(
        &self,
        target: &EditTarget,
        display: String,
        cx: &Context<Self>,
    ) -> Result<ProfileOp, &'static str> {
        let d = &self.model.desk;
        let p = self
            .model
            .snapshot
            .library
            .iter()
            .find(|p| p.name == target.name && p.remote.is_some() == target.remote)
            .ok_or("配置已变化，请重新打开")?;
        if display.is_empty() {
            return Err("请输入显示名称");
        }
        let patch = if let Some(remote) = &p.remote {
            subscription_patch(
                remote,
                d,
                self.fields.edit_url.read(cx).text(),
                self.fields.interval.read(cx).text(),
            )?
        } else {
            None
        };
        Ok(ProfileOp::Edit {
            name: target.name.clone(),
            display: (p.display != display).then_some(display),
            mode: (p.mode != d.mode).then_some(d.mode),
            patch,
        })
    }
    fn submit(&self, cx: &Context<Self>) -> Result<ProfileOp, &'static str> {
        let f = &self.fields;
        let d = &self.model.desk;
        if d.creation_source() == Some(ImportSource::Links) {
            return self.submit_links(cx);
        }
        let display = f.display.read(cx).text().trim().to_owned();
        if display.contains("://") {
            return Err("请使用名称，不要在此输入链接");
        }
        if let Some(target) = &d.edit {
            return self.submit_edit(target, display, cx);
        }
        let interval = interval_minutes(f.interval.read(cx).text(), None)?;
        let strategy = Desk::STRATEGIES[d.strategy];
        let url = subscription_url(f.url.read(cx).text())?;
        let name = slug(
            f.slug.read(cx).text(),
            &display,
            &self.model.snapshot.library,
        )?;
        let display = if display.is_empty() {
            name.as_str().trim_end_matches(".yaml").into()
        } else {
            display
        };
        Ok(ProfileOp::Import {
            name,
            display,
            url,
            options: SubscriptionImportOptions {
                mode: d.mode,
                auto_update: d.automatic,
                accept_invalid_certs: d.insecure,
                proxy_strategy: strategy,
                update_interval_minutes: interval,
                ..Default::default()
            },
        })
    }
    pub(super) fn import_local(&mut self, path: PathBuf, cx: &Context<Self>) {
        if self.model.pending.is_some() {
            self.local_file = Some(path);
            self.report("当前操作完成后将导入所选配置", cx);
        } else {
            self.dispatch(
                Action::Desk(Task::Local),
                Command::Profile(Box::new(ProfileOp::Local(path))),
                cx,
            );
        }
    }
    fn local(&mut self, cx: &Context<Self>) {
        if self.model.preview {
            self.dispatch(
                Action::Desk(Task::Local),
                Command::Profile(Box::new(ProfileOp::Local(PathBuf::new()))),
                cx,
            );
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("导入 YAML".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(Ok(Some(mut paths))) => {
                        if let Some(path) = paths.pop() {
                            view.import_local(path, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => view.report("无法打开文件选择器", cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn open_group(
        &mut self,
        target: crate::model::GroupTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.current_group_target(target) {
            return;
        }
        self.fields
            .filter
            .update(cx, |field, cx| field.reset(String::new(), cx));
        self.model.desk.filter.clear();
        self.model.desk.group = target.index;
        self.model.reorder();
        // Use the validated catalog directly, bypassing ordinary page-entry refresh.
        self.show_page(crate::model::Page::Proxies, window, cx);
        crate::pages::proxies::reveal_group(&self.scroll.groups, target.index, window);
        self.fields.group_focus.focus(window, cx);
    }

    fn probe(&self, t: Task) -> Option<Probe> {
        if t == Task::Load {
            return Some(Probe::Load);
        }
        let g = self
            .model
            .snapshot
            .nodes
            .groups
            .get(self.model.desk.group)?;
        Some(match t {
            Task::Pick(i) => Probe::Select(g.name.clone(), g.members.get(i)?.clone()),
            Task::Single(i) => Probe::Single(g.members.get(i)?.clone()),
            Task::Test => Probe::Group {
                group: g.name.clone(),
                keep_fixed: true,
            },
            Task::Unfix => Probe::Unfix(g.name.clone()),
            _ => return None,
        })
    }
    fn select_strip(&mut self, strip: Strip, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if strip == Strip::ImportSource
            && self.model.desk.error.is_some()
            && self.model.notice == self.model.desk.error
        {
            self.model.notice = None;
            self.notice_changed(cx);
        }
        self.model.strip(strip, i);
        if strip == Strip::ImportSource {
            self.scroll.form.reset();
            let field = match self.model.desk.import_source {
                ImportSource::Remote => &self.fields.url,
                ImportSource::Links => &self.fields.links,
            };
            field.read(cx).focus.clone().focus(w, cx);
        } else if !self.model.drawer() {
            // Escape bubbles through the focused drawer control.
            w.blur(cx);
        }
    }

    pub(super) fn desk(&mut self, task: Task, w: &mut Window, cx: &mut Context<Self>) {
        let action = Action::Desk(task);
        if let Some(probe) = self.probe(task) {
            self.dispatch(action, Command::Nodes(probe), cx);
            return;
        }
        let desk = &mut self.model.desk;
        let name = |i: usize| self.model.snapshot.library.get(i).map(|p| p.name.clone());
        let op = match task {
            Task::Group(i) => {
                desk.group = i;
                self.model.reorder();
                return;
            }
            Task::Strip(s, i) => {
                self.select_strip(s, i, w, cx);
                return;
            }
            Task::Import | Task::Edit(_) => {
                self.open_sheet(
                    if let Task::Edit(i) = task {
                        Some(i)
                    } else {
                        None
                    },
                    w,
                    cx,
                );
                return;
            }
            Task::Auto | Task::Insecure => {
                let (key, value) = if task == Task::Auto {
                    (Key::Auto, &mut desk.automatic)
                } else {
                    (Key::Insecure, &mut desk.insecure)
                };
                *value = !*value;
                let on = *value;
                self.model
                    .glide(key, Pace::Control, f32::from(!on), f32::from(on));
                return;
            }
            Task::Cancel => {
                desk.confirm = Confirm::None;
                return;
            }
            Task::Remove(i) => {
                desk.confirm = name(i).map_or(Confirm::None, Confirm::Delete);
                return;
            }
            Task::Clear => {
                desk.confirm = Confirm::ClearYaml;
                return;
            }
            Task::Local => {
                self.local(cx);
                return;
            }
            Task::ConfirmDelete => match &desk.confirm {
                Confirm::Delete(name) => Some(ProfileOp::Delete(name.clone())),
                _ => None,
            },
            Task::Submit => {
                desk.error = None;
                match self.submit(cx) {
                    Ok(op) => Some(op),
                    Err(e) => {
                        self.model.desk.error = Some(e);
                        return;
                    }
                }
            }
            Task::Activate(i) => name(i).map(ProfileOp::Activate),
            Task::Validate(i) => name(i).map(ProfileOp::Validate),
            Task::Refresh(i) => name(i).map(ProfileOp::Refresh),
            Task::RefreshAll => Some(ProfileOp::RefreshAll),
            Task::SaveYaml | Task::ConfirmClear => {
                desk.error = None;
                let value = self.fields.yaml.read(cx).text();
                let yaml = if task == Task::ConfirmClear || value.trim().is_empty() {
                    None
                } else {
                    Some(value.to_string())
                };
                if yaml.is_none()
                    && task == Task::SaveYaml
                    && self.model.snapshot.settings.override_yaml.is_some()
                {
                    desk.confirm = Confirm::ClearYaml;
                    return;
                }
                Some(ProfileOp::Override(yaml))
            }
            _ => None,
        };
        if let Some(op) = op {
            self.dispatch(action, Command::Profile(Box::new(op)), cx);
        }
    }
}
impl Meridian {
    pub(super) fn monitor(
        &mut self,
        control: crate::monitor::Control,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::monitor::{ConnectionDetail, ConnectionView, Control, Tab};
        let busy = self.model.pending.is_some();
        let data = &self.model.metrics;
        let desk = &mut self.model.desk;
        let command = match control {
            Control::Pause => {
                let paused = &mut desk.monitor.paused[desk.monitor.tab as usize];
                *paused = !*paused;
                desk.confirm = Confirm::None;
                self.scope();
                return;
            }
            Control::Clear => {
                self.client.clear_logs();
                return;
            }
            Control::ClearClosed => {
                if desk.monitor.tab == Tab::Connections
                    && desk.monitor.view == ConnectionView::Closed
                {
                    self.client.clear_closed();
                }
                return;
            }
            Control::OpenConnection(id) => {
                if let Some(detail) = ConnectionDetail::find(data, id) {
                    self.scroll.form.reset();
                    desk.confirm.cancel_close();
                    self.model
                        .open_overlay(Overlay::Connection(Box::new(detail)));
                    self.fields.viewer_focus.focus(window, cx);
                }
                return;
            }
            Control::CopyDetails => return self.copy_details(cx),
            Control::CopyLogs => return self.copy_logs(cx),
            Control::AskClose => {
                if desk
                    .monitor
                    .connection_action(
                        data,
                        busy,
                        self.model.snapshot.state == crate::bridge::State::Running,
                    )
                    .2
                {
                    desk.confirm = desk.monitor.ask_close(data);
                }
                return;
            }
            Control::Cancel => {
                desk.confirm = Confirm::None;
                return;
            }
            Control::Close(_)
            | Control::CloseAll
            | Control::CloseFiltered
            | Control::Rule { .. }
            | Control::Filtered { .. }
            | Control::RefreshRules
                if busy =>
            {
                return;
            }
            Control::CloseFiltered | Control::CloseAll => {
                let Some(command) = desk.monitor.confirm_close(control, &mut desk.confirm) else {
                    return;
                };
                command
            }
            Control::Close(id) => {
                if !data.active().iter().any(|f| f.id == id) {
                    return;
                }
                desk.confirm.cancel_close();
                if matches!(self.model.overlay, Overlay::Connection(_)) {
                    self.fields.viewer_focus.focus(window, cx);
                }
                Command::CloseConnection(id)
            }
            Control::Rule { .. } | Control::Filtered { .. } => {
                let Some(command) = desk
                    .monitor
                    .rule_command(&self.model.snapshot.rules, control)
                else {
                    return;
                };
                command
            }
            Control::RefreshRules => Command::RefreshRules,
        };
        self.dispatch(Action::Monitor(control), command, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mihomo_backend::ProxyStrategy;

    #[test]
    fn remote_patch_only_sends_changed_fields_including_a_url_alone() {
        let remote = Remote {
            masked_url: "https://example.org/sub?***".into(),
            kind: None,
            usage: None,
            strategy: ProxyStrategy::Auto,
            auto: true,
            insecure: false,
            interval: Some(3),
            effective: Some(15),
            updated: None,
            issue: None,
        };
        let mut desk = Desk {
            automatic: true,
            ..Desk::default()
        };
        for blank in ["", " \t "] {
            assert!(
                subscription_patch(&remote, &desk, blank, "3")
                    .unwrap()
                    .is_none()
            );
        }
        for url in [
            "ftp://example.org",
            "https://",
            "http:///a",
            "https://test/\0",
        ] {
            assert!(matches!(
                subscription_patch(&remote, &desk, url, "3"),
                Err("请输入有效的 HTTP 或 HTTPS 订阅链接")
            ));
        }
        for url in ["https://example.org/sub?new", "http://example.org/sub"] {
            let patch = subscription_patch(&remote, &desk, &format!(" {url} "), "3")
                .unwrap()
                .unwrap();
            assert_eq!(patch.url.as_deref(), Some(url));
            assert!(patch.proxy_strategy.is_none() && patch.auto_update.is_none());
            assert!(
                patch.accept_invalid_certs.is_none() && patch.update_interval_minutes.is_none()
            );
            assert!(patch.timeout_secs.is_none() && patch.user_agent.is_none());
        }
        assert!(subscription_patch(&remote, &desk, "", "14").is_err());
        assert!(interval_minutes("3", None).is_err());
        let clear = subscription_patch(&remote, &desk, "", "").unwrap().unwrap();
        assert!(clear.url.is_none());
        assert_eq!(clear.update_interval_minutes, Some(None));
        desk.strategy = 1;
        desk.insecure = true;
        desk.automatic = false;
        let combined = subscription_patch(&remote, &desk, "https://example.org", "15")
            .unwrap()
            .unwrap();
        assert!(combined.url.is_some());
        assert_eq!(combined.auto_update, Some(false));
        assert_eq!(combined.proxy_strategy, Some(ProxyStrategy::Direct));
        assert_eq!(combined.accept_invalid_certs, Some(true));
        assert_eq!(combined.update_interval_minutes, Some(Some(15)));
    }
}
