use crate::{
    bridge::Snapshot,
    motion::{Frame, Pace, Track},
};
use mihomo_backend::lifecycle::BackendState;
use std::{collections::HashMap, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Page {
    Overview,
    Proxies,
    Profiles,
    Rules,
    Activity,
    Preferences,
}

impl Page {
    pub(crate) const ALL: [Self; 6] = [
        Self::Overview,
        Self::Proxies,
        Self::Profiles,
        Self::Rules,
        Self::Activity,
        Self::Preferences,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Overview => "概览",
            Self::Proxies => "线路节点",
            Self::Profiles => "配置订阅",
            Self::Rules => "分流规则",
            Self::Activity => "连接日志",
            Self::Preferences => "偏好设置",
        }
    }

    pub(crate) fn catalog(self) -> &'static str {
        match self {
            Self::Overview => "01  ·  OVERVIEW",
            Self::Proxies => "02  ·  PROXIES",
            Self::Profiles => "03  ·  PROFILES",
            Self::Rules => "04  ·  RULES",
            Self::Activity => "05  ·  ACTIVITY",
            Self::Preferences => "06  ·  PREFERENCES",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Setting {
    Mica,
    Grain,
    Motion,
    Proxy,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Route {
    Rule,
    Global,
    Direct,
}

impl Route {
    pub(crate) const ALL: [Self; 3] = [Self::Rule, Self::Global, Self::Direct];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Rule => "规则",
            Self::Global => "全局",
            Self::Direct => "直连",
        }
    }

    pub(crate) fn catalog(self) -> &'static str {
        match self {
            Self::Rule => "RULE ROUTING",
            Self::Global => "GLOBAL",
            Self::Direct => "DIRECT",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Action {
    Navigate(Page),
    Toggle(Setting),
    Select(Route),
    Endpoint,
    Refresh,
    Reset,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    Navigation,
    Page,
    Segment,
    Quota,
    Switch(Setting),
    Hover(&'static str),
    Press(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Notice {
    Copied,
    Refreshing,
    Refreshed,
}

pub(crate) struct AppModel {
    pub(crate) preview: bool,
    pub(crate) snapshot: Snapshot,
    pub(crate) page: Page,
    pub(crate) outgoing: Option<Page>,
    pub(crate) route: Route,
    pub(crate) system_motion: bool,
    pub(crate) notice: Option<Notice>,
    switches: [bool; 4],
    tracks: HashMap<Key, Track>,
    values: HashMap<Key, f32>,
}

impl AppModel {
    pub(crate) fn new(preview: bool, system_motion: bool) -> Self {
        Self {
            preview,
            system_motion,
            notice: None,
            snapshot: Snapshot::empty(BackendState::Connecting),
            page: Page::Overview,
            outgoing: None,
            route: Route::Rule,
            switches: [true, true, true, true],
            tracks: HashMap::new(),
            values: HashMap::new(),
        }
    }

    pub(crate) fn enabled(&self, setting: Setting) -> bool {
        self.switches[setting as usize]
    }

    pub(crate) fn reduced(&self) -> bool {
        !self.system_motion || !self.enabled(Setting::Motion)
    }

    pub(crate) fn receive(&mut self, snapshot: Snapshot) {
        self.notice = if self.notice == Some(Notice::Refreshing)
            && snapshot.state != BackendState::Connecting
        {
            Some(Notice::Refreshed)
        } else if self.notice == Some(Notice::Copied) && self.snapshot.port != snapshot.port {
            None
        } else {
            self.notice
        };
        self.glide(Key::Quota, Pace::Ambient, 0., snapshot.fraction());
        self.snapshot = snapshot;
    }

    fn glide(&mut self, key: Key, pace: Pace, initial: f32, target: f32) {
        self.tracks
            .entry(key)
            .or_insert_with(|| Track::new(pace, initial))
            .to(target, Instant::now());
    }

    pub(crate) fn feedback(&mut self, key: Key, on: bool) {
        self.glide(key, Pace::Micro, 0., f32::from(on));
    }

    pub(crate) fn clear_feedback(&mut self) {
        self.tracks
            .retain(|k, _| !matches!(k, Key::Hover(_) | Key::Press(_)));
        self.notice = None;
    }

    pub(crate) fn advance(&mut self, frame: &mut Frame) {
        self.values.clear();
        for (&key, track) in &mut self.tracks {
            self.values.insert(key, track.read(frame));
        }
        if self.value(Key::Page) >= 1. {
            self.outgoing = None;
        }
    }

    pub(crate) fn value(&self, key: Key) -> f32 {
        self.values.get(&key).copied().unwrap_or_else(|| match key {
            Key::Switch(s) => f32::from(self.enabled(s)),
            Key::Page => 1.,
            _ => 0.,
        })
    }

    pub(crate) fn apply(&mut self, action: Action) {
        self.notice = None;
        match action {
            Action::Navigate(page) if self.page != page => {
                self.clear_feedback();
                self.outgoing = Some(self.page);
                self.page = page;
                self.tracks.remove(&Key::Page);
                self.glide(Key::Page, Pace::Page, 0., 1.);
                self.glide(Key::Navigation, Pace::Control, 0., f32::from(page as u8));
            }
            Action::Select(route) => {
                self.route = route;
                self.glide(Key::Segment, Pace::Control, 0., f32::from(route as u8));
            }
            Action::Toggle(setting) => {
                let before = self.enabled(setting);
                self.switches[setting as usize] = !before;
                self.glide(
                    Key::Switch(setting),
                    Pace::Control,
                    f32::from(before),
                    f32::from(!before),
                );
            }
            Action::Reset => {
                for setting in [
                    Setting::Mica,
                    Setting::Grain,
                    Setting::Motion,
                    Setting::Proxy,
                ] {
                    if !self.enabled(setting) {
                        self.apply(Action::Toggle(setting));
                    }
                }
                self.apply(Action::Select(Route::Rule));
            }
            Action::Endpoint if self.snapshot.port.is_some() => self.notice = Some(Notice::Copied),
            Action::Endpoint | Action::Refresh => self.notice = Some(Notice::Refreshing),
            Action::Navigate(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_settles_with_os_animation_disabled() {
        let mut model = AppModel::new(true, false);
        for page in Page::ALL {
            model.apply(Action::Navigate(page));
            model.advance(&mut Frame::new(model.reduced()));
            assert_eq!(model.page, page);
            assert!(model.outgoing.is_none());
            assert!((model.value(Key::Navigation) - f32::from(page as u8)).abs() < 1e-6);
        }
    }

    #[test]
    fn disconnect_clears_the_last_address_and_copy_confirmation() {
        let mut model = AppModel::new(false, true);
        let mut online = Snapshot::empty(BackendState::Ready);
        online.port = Some(7890);
        model.receive(online);
        model.apply(Action::Endpoint);
        assert_eq!(model.notice, Some(Notice::Copied));
        model.receive(Snapshot::empty(BackendState::Offline));
        assert_eq!(model.notice, None);
        assert!(model.snapshot.endpoint().is_none());
        model.apply(Action::Endpoint);
        assert_eq!(model.notice, Some(Notice::Refreshing));
        model.receive(Snapshot::empty(BackendState::Offline));
        assert_eq!(model.notice, Some(Notice::Refreshed));
    }

    #[test]
    fn local_controls_never_edit_backend_and_reset_is_consistent() {
        let mut model = AppModel::new(false, true);
        let snapshot = model.snapshot.clone();
        model.apply(Action::Toggle(Setting::Proxy));
        model.apply(Action::Select(Route::Direct));
        model.apply(Action::Toggle(Setting::Motion));
        assert!(model.reduced());
        assert_eq!(model.snapshot, snapshot);
        model.apply(Action::Reset);
        assert!(!model.reduced() && model.enabled(Setting::Proxy));
        assert_eq!(model.route, Route::Rule);
    }
}
