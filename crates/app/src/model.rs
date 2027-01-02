mod outbound;
pub(crate) use outbound::{GroupTarget, Outbound};

use crate::{
    bridge::{
        AppId, Appearance, Command, CommandError, CommandResult, Edit, Event, Metrics, Snapshot,
        State,
    },
    motion::{Countdown, Frame, Pace, Presence, Track},
};
use mihomo_backend::{
    config::{FindProcessMode, LogLevel, RoutingMode, TunStack},
    controller::ConnectionId,
    update::Asset,
    windows::ProxyOwnership,
};
use std::{collections::HashMap, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Page {
    Overview,
    Proxies,
    Profiles,
    Pipeline,
    Rules,
    Activity,
    Preferences,
}

impl Page {
    pub(crate) const ALL: [Self; 7] = [
        Self::Overview,
        Self::Proxies,
        Self::Profiles,
        Self::Pipeline,
        Self::Rules,
        Self::Activity,
        Self::Preferences,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Overview => "概览",
            Self::Proxies => "线路节点",
            Self::Profiles => "配置订阅",
            Self::Pipeline => "配置组装",
            Self::Rules => "分流规则",
            Self::Activity => "连接日志",
            Self::Preferences => "偏好设置",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Setting {
    Sniffer(crate::bridge::Sniff),
    Mica,
    Motion,
    Proxy,
    Tun,
    Lan,
    Ipv6,
    AutoRoute,
    StrictRoute,
    Autostart,
    Uwp(AppId),
}
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Group {
    Route,
    Stack,
    Process,
    Log,
}
const ROUTES: [RoutingMode; 3] = [RoutingMode::Rule, RoutingMode::Global, RoutingMode::Direct];
pub(crate) fn route_label(mode: RoutingMode) -> &'static str {
    Group::Route.labels()[route_index(mode)]
}
pub(crate) fn runtime_label(runtime: mihomo_backend::lifecycle::LiveRuntime) -> String {
    let mode = route_label(runtime.mode);
    let tun = if runtime.tun_enabled {
        "开启"
    } else {
        "关闭"
    };
    format!("{mode}模式 · TUN 已{tun}")
}
fn route_index(mode: RoutingMode) -> usize {
    ROUTES.iter().position(|v| *v == mode).unwrap_or_default()
}
const STACKS: [TunStack; 4] = [
    TunStack::Mips,
    TunStack::System,
    TunStack::Gvisor,
    TunStack::Mixed,
];
const PROCESSES: [FindProcessMode; 3] = [
    FindProcessMode::Strict,
    FindProcessMode::Always,
    FindProcessMode::Off,
];
const LEVELS: [LogLevel; 5] = [
    LogLevel::Silent,
    LogLevel::Error,
    LogLevel::Warning,
    LogLevel::Info,
    LogLevel::Debug,
];
impl Group {
    pub(crate) fn labels(self) -> &'static [&'static str] {
        match self {
            Self::Route => &["规则", "全局", "直连"],
            Self::Stack => &["MIPS", "System", "gVisor", "Mixed"],
            Self::Process => &["Strict", "Always", "Off"],
            Self::Log => &["静默", "错误", "警告", "信息", "调试"],
        }
    }
    pub(crate) fn index(self, s: &Snapshot) -> usize {
        let r = &s.settings.runtime;
        match self {
            Self::Route => return route_index(r.mode),
            Self::Stack => STACKS.iter().position(|v| *v == r.tun.stack),
            Self::Process => PROCESSES.iter().position(|v| *v == r.find_process_mode),
            Self::Log => LEVELS.iter().position(|v| *v == r.log_level),
        }
        .unwrap_or_default()
    }
    pub(crate) fn label(self, s: &Snapshot) -> &'static str {
        self.labels()[self.index(s)]
    }
    fn select(self, i: usize) -> Option<Command> {
        Some(match self {
            Self::Route => Command::SetRoutingMode(*ROUTES.get(i)?),
            Self::Stack => Command::Update(Edit::Stack(*STACKS.get(i)?)),
            Self::Process => Command::Update(Edit::Process(*PROCESSES.get(i)?)),
            Self::Log => Command::Update(Edit::Log(*LEVELS.get(i)?)),
        })
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Form {
    Mrs,
    Listener,
    Dns,
    Mtu,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Action {
    Pipeline(crate::pipeline::Control),
    Inspect(crate::diagnostics::Operation),
    Monitor(crate::monitor::Control),
    Desk(crate::workspace::Task),
    Navigate(Page),
    OpenGroup(GroupTarget),
    ChooseProfile,
    Toggle(Setting),
    Select(Group, usize),
    Hero,
    Collect,
    Providers,
    Probe,
    SaveProbe,
    ResetProbe,
    Maintain(crate::bridge::providers::Job),
    Pulse,
    Endpoint,
    CheckExit,
    CopyExit,
    Refresh,
    Start,
    Stop,
    Reload,
    Restart,
    Recover,
    Firewall(bool),
    Drawer(bool),
    Advanced,
    Save(Form),
    FlushDns,
    FlushFakeip,
    UpdateStatus,
    UpdateCore,
    UpdateGeoIp,
    UpdateGeoSite,
    UpdateCountry,
    UpdateAsn,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct NodeId {
    pub(crate) catalogue: u64,
    pub(crate) group: usize,
    member: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RowTarget {
    Node(NodeId),
    Delay(NodeId),
    Details(ConnectionId),
    Disconnect(ConnectionId),
    Log(u64),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    Source,
    Rule,
    Strip(crate::workspace::Strip),
    Delay,
    Auto,
    Insecure,
    Navigation,
    Page,
    Segment(Group),
    Quota,
    Switch(Setting),
    Hover(&'static str, usize),
    Press(&'static str, usize),
    RowHover(RowTarget),
    RowPress(RowTarget),
}

impl Key {
    fn transient(self) -> bool {
        matches!(
            self,
            Self::Hover(..) | Self::Press(..) | Self::RowHover(_) | Self::RowPress(_)
        )
    }
}

/// A virtual list may measure more rows than it paints. Only prepainted
/// controls can retain feedback or ask for another animation frame.
#[derive(Default)]
struct FeedbackSweep {
    unseen: HashMap<Key, bool>,
    moving: bool,
}

pub(crate) enum Overlay {
    Connection(Box<crate::monitor::ConnectionDetail>),
    Viewer(crate::diagnostics::Viewer),
    Dns(crate::diagnostics::Lookup),
    Closed,
    Providers,
    Probe,
    Loopback,
    Profile,
}
/// Only the frame survives dismissal. Never retain an overlay, document or draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExitFace {
    Connection,
    Viewer,
    Dns,
    Providers,
    Probe,
    Loopback,
    Profile { editing: bool },
}

#[derive(Default)]
pub(crate) struct DrawerMotion {
    pub(crate) presence: Presence,
    pub(crate) outgoing: Option<ExitFace>,
    pub(crate) generation: u64,
    width: Option<Track>,
    pub(crate) pixels: f32,
}

impl DrawerMotion {
    fn advance(&mut self, live: Option<ExitFace>, frame: &mut Frame) {
        self.presence.advance(live.is_some(), Pace::Page, frame);
        if self.presence.gone() {
            self.outgoing = None;
            self.width = None;
        } else if let Some(face) = live.or(self.outgoing) {
            let target = face.width();
            let width = self
                .width
                .get_or_insert_with(|| Track::new(Pace::Control, target));
            width.to(target, frame.now);
            self.pixels = width.read(frame);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DraftChange {
    Accept(Form),
    CloseProfile,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    Idle,
    Loading,
    Ready(mihomo_backend::ExitIp),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExitCheck {
    Auto,
    Manual,
}

impl Command {
    pub(crate) fn changes_exit(&self) -> bool {
        use crate::bridge::catalog::{Probe, ProfileOp};
        matches!(
            self,
            Self::StopCore
                | Self::RestartCore
                | Self::ReloadCore
                | Self::SetRoutingMode(_)
                | Self::Nodes(Probe::Select(..) | Probe::Unfix(_))
        ) || matches!(self, Self::Profile(op) if matches!(**op, ProfileOp::Activate(_)))
    }
}

impl Snapshot {
    // A newly opened view receives the desktop's cached snapshot first. Only
    // changes to an established running route invalidate its previous attempt.
    pub(crate) fn invalidates_exit(&self, event: &Event) -> bool {
        if self.state != State::Running {
            return false;
        }
        let nodes = match event {
            Event::Snapshot(next) => {
                if next.state != State::Running
                    || self.generation != next.generation
                    || self.settings.active_profile != next.settings.active_profile
                    || self.profile != next.profile
                    || self.applied != next.applied
                    || self.settings.runtime.mode != next.settings.runtime.mode
                    || self.port != next.port
                {
                    return true;
                }
                &next.nodes
            }
            Event::Catalogues(data) => &data.nodes,
            _ => return false,
        };
        !std::sync::Arc::ptr_eq(&self.nodes, nodes)
            && !outbound::same_selections(&self.nodes, nodes)
    }
}

pub(crate) struct AppModel {
    pub(crate) desk: crate::workspace::Desk,
    pub(crate) preview: bool,
    pub(crate) snapshot: Snapshot,
    pub(crate) exit: Exit,
    pub(crate) duplicate_displays: std::collections::HashSet<String>,
    pub(crate) page: Page,
    pub(crate) system_motion: bool,
    pub(crate) appearance: Appearance,
    pub(crate) metrics: Metrics,
    pub(crate) notice: Option<&'static str>,
    pub(crate) provider_row: Option<usize>,
    pub(crate) pending: Option<Action>,
    pub(crate) advanced: bool,
    pub(crate) overlay: Overlay,
    pub(crate) drawer_motion: DrawerMotion,
    hero_fade: Option<Track>,
    pub(crate) hero_running: f32,
    pub(crate) copy: Countdown,
    pub(crate) background: crate::bridge::Background,
    pub(crate) mark: crate::kinetic::Mark,
    catalogue_generation: u64,
    pub(crate) interaction_generation: u64,
    sweep: FeedbackSweep,
    tracks: HashMap<Key, Track>,
    values: HashMap<Key, f32>,
}
impl AppModel {
    pub(crate) fn new(preview: bool, system_motion: bool) -> Self {
        Self {
            preview,
            desk: crate::workspace::Desk::default(),
            system_motion,
            notice: None,
            provider_row: None,
            pending: None,
            appearance: Appearance::default(),
            snapshot: Snapshot::empty(State::Connecting),
            exit: Exit::Idle,
            duplicate_displays: std::collections::HashSet::new(),
            page: Page::Overview,
            metrics: Metrics::default(),
            advanced: false,
            overlay: Overlay::Closed,
            drawer_motion: DrawerMotion::default(),
            hero_fade: None,
            hero_running: 0.,
            copy: Countdown::Off,
            background: crate::bridge::Background::Idle,
            mark: crate::kinetic::Mark::default(),
            catalogue_generation: 0,
            interaction_generation: 0,
            sweep: FeedbackSweep::default(),
            tracks: HashMap::new(),
            values: HashMap::new(),
        }
    }
    pub(crate) fn enabled(&self, s: Setting) -> bool {
        self.enabled_in(s, &self.snapshot)
    }
    fn enabled_in(&self, s: Setting, snap: &Snapshot) -> bool {
        let r = &snap.settings.runtime;
        match s {
            Setting::Sniffer(option) => option.enabled(r.sniffer),
            Setting::Mica => self.appearance.mica,
            Setting::Motion => self.appearance.motion,
            Setting::Proxy => snap.ownership() == Some(ProxyOwnership::Owned),
            Setting::Tun => r.tun.enable,
            Setting::AutoRoute => r.tun.auto_route,
            Setting::StrictRoute => r.tun.strict_route,
            Setting::Lan => r.allow_lan,
            Setting::Ipv6 => r.ipv6,
            Setting::Autostart => snap.startup.is_some_and(|v| v.run_entry_matches),
            Setting::Uwp(id) => snap
                .apps
                .as_ref()
                .is_some_and(|v| v.iter().any(|app| app.id == id && app.exempt)),
        }
    }
    pub(crate) fn drawer(&self) -> bool {
        !matches!(self.overlay, Overlay::Closed)
    }
    pub(crate) fn blocks_page(&self) -> bool {
        self.drawer() || self.drawer_motion.outgoing.is_some()
    }

    pub(crate) fn face(&self) -> Option<ExitFace> {
        Some(match self.overlay {
            Overlay::Closed => return None,
            Overlay::Connection(_) => ExitFace::Connection,
            Overlay::Viewer(_) => ExitFace::Viewer,
            Overlay::Dns(_) => ExitFace::Dns,
            Overlay::Providers => ExitFace::Providers,
            Overlay::Probe => ExitFace::Probe,
            Overlay::Loopback => ExitFace::Loopback,
            Overlay::Profile => ExitFace::Profile {
                editing: self.desk.edit.is_some(),
            },
        })
    }

    pub(crate) fn open_overlay(&mut self, overlay: Overlay) {
        self.clear_feedback();
        self.drawer_motion.generation = self.drawer_motion.generation.wrapping_add(1);
        self.drawer_motion.outgoing = None;
        self.overlay = overlay;
    }

    pub(crate) fn reduced(&self) -> bool {
        !self.system_motion || !self.appearance.motion
    }
    fn catalogues_changed(
        &mut self,
        nodes: &std::sync::Arc<crate::bridge::catalog::Nodes>,
        rules: &std::sync::Arc<Vec<mihomo_backend::controller::Rule>>,
    ) -> bool {
        let changed = !std::sync::Arc::ptr_eq(&self.snapshot.nodes, nodes);
        if changed {
            self.catalogue_generation = self.catalogue_generation.wrapping_add(1);
        }
        if changed
            && let Some(name) = self
                .snapshot
                .nodes
                .groups
                .get(self.desk.group)
                .map(|g| &g.name)
        {
            self.desk.group = nodes
                .groups
                .iter()
                .position(|g| g.name == *name)
                .unwrap_or_default();
        }
        self.rules_changed(rules);
        changed
    }
    pub(crate) fn receive_catalogues(&mut self, data: crate::bridge::Catalogues) {
        let changed = self.catalogues_changed(&data.nodes, &data.rules);
        data.apply(&mut self.snapshot);
        if changed {
            self.reorder();
        }
    }
    pub(crate) fn receive(&mut self, snapshot: Snapshot) {
        if self.snapshot.port != snapshot.port {
            self.copy = Countdown::Off;
            if self.notice == Some("已复制") {
                self.notice = None;
            }
        }
        self.glide(Key::Quota, Pace::Ambient, 0., snapshot.fraction());
        for g in [Group::Route, Group::Stack, Group::Process, Group::Log] {
            let from = g.index(&self.snapshot);
            let to = g.index(&snapshot);
            if from != to {
                self.glide(Key::Segment(g), Pace::Control, index(from), index(to));
            }
        }
        let app = match self.pending {
            Some(Action::Toggle(s @ Setting::Uwp(_))) => Some(s),
            _ => None,
        };
        let settings = [
            Setting::Proxy,
            Setting::Tun,
            Setting::AutoRoute,
            Setting::StrictRoute,
            Setting::Ipv6,
            Setting::Lan,
            Setting::Autostart,
        ]
        .into_iter()
        .chain(crate::bridge::Sniff::ALL.map(Setting::Sniffer))
        .chain(app);
        for setting in settings {
            let from = self.enabled(setting);
            let to = self.enabled_in(setting, &snapshot);
            if from != to {
                self.glide(
                    Key::Switch(setting),
                    Pace::Control,
                    f32::from(from),
                    f32::from(to),
                );
            }
        }
        if matches!(self.pending, Some(Action::Drawer(true))) {
            self.tracks
                .retain(|k, _| !matches!(k, Key::Switch(Setting::Uwp(_))));
        }
        let changed = self.catalogues_changed(&snapshot.nodes, &snapshot.rules);
        let apps_changed = match (&self.snapshot.apps, &snapshot.apps) {
            (Some(a), Some(b)) => !std::sync::Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if apps_changed {
            self.desk.filter_apps(&snapshot);
        }
        let library_changed = self
            .snapshot
            .library
            .iter()
            .map(|p| (&p.name, &p.display))
            .ne(snapshot.library.iter().map(|p| (&p.name, &p.display)));
        if library_changed {
            let mut seen = std::collections::HashSet::with_capacity(snapshot.library.len());
            self.duplicate_displays.clear();
            for profile in &snapshot.library {
                if !seen.insert(profile.display.as_str()) {
                    self.duplicate_displays.insert(profile.display.clone());
                }
            }
        }
        self.snapshot = snapshot;
        if changed {
            self.reorder();
        }
    }
    pub(crate) fn glide(&mut self, key: Key, pace: Pace, initial: f32, target: f32) {
        self.glide_at(key, pace, initial, target, Instant::now());
    }

    fn glide_at(&mut self, key: Key, pace: Pace, initial: f32, target: f32, now: Instant) {
        self.tracks
            .entry(key)
            .or_insert_with(|| Track::new(pace, initial))
            .to(target, now);
    }

    pub(crate) fn toast(&self) -> Option<&'static str> {
        self.notice.filter(|v| *v != "已复制")
    }

    pub(crate) fn node_id(&self, member: usize) -> NodeId {
        NodeId {
            catalogue: self.catalogue_generation,
            group: self.desk.group,
            member,
        }
    }

    pub(crate) fn current_target(&self, key: Key) -> bool {
        if let Key::RowHover(RowTarget::Node(id) | RowTarget::Delay(id))
        | Key::RowPress(RowTarget::Node(id) | RowTarget::Delay(id)) = key
        {
            self.node_id(id.member) == id
        } else {
            true
        }
    }

    pub(crate) fn feedback(&mut self, key: Key, on: bool, now: Instant) -> bool {
        let goal = f32::from(on);
        let track = if on {
            self.tracks
                .entry(key)
                .or_insert_with(|| Track::new(Pace::Micro, 0.))
        } else if let Some(track) = self.tracks.get_mut(&key) {
            track
        } else {
            return false;
        };
        if track.targets(goal) {
            return false;
        }
        track.to(goal, now);
        true
    }

    pub(crate) fn clear_feedback(&mut self) {
        self.interaction_generation = self.interaction_generation.wrapping_add(1);
        self.tracks.retain(|k, _| !k.transient());
        self.values.retain(|k, _| !k.transient());
    }

    pub(crate) fn has_feedback(&self, key: Key) -> bool {
        self.tracks.contains_key(&key)
    }

    pub(crate) fn mark_feedback(&mut self, keys: [Key; 2]) {
        for key in keys {
            if let Some(moving) = self.sweep.unseen.remove(&key) {
                self.sweep.moving |= moving;
            }
        }
    }

    pub(crate) fn finish_feedback(&mut self) -> bool {
        for (key, _) in self.sweep.unseen.drain() {
            self.tracks.remove(&key);
            self.values.remove(&key);
        }
        self.sweep.moving
    }

    pub(crate) fn hero_state(&self) -> State {
        match self.pending {
            Some(Action::Reload | Action::Restart) => State::Reloading,
            Some(Action::Start) => State::Starting,
            Some(Action::Stop) => State::Stopping,
            _ => self.snapshot.state,
        }
    }

    pub(crate) fn advance(&mut self, frame: &mut Frame) {
        if self.page == Page::Overview {
            // The first visible sample is already at rest, including on re-entry.
            let running = f32::from(self.hero_state() == State::Running);
            let fade = self
                .hero_fade
                .get_or_insert_with(|| Track::new(Pace::Control, running));
            fade.to(running, frame.now);
            self.hero_running = fade.read(frame);
        } else {
            self.hero_fade = None;
        }
        self.drawer_motion.advance(self.face(), frame);
        let symbol = crate::kinetic::Symbol::for_model(self);
        self.mark.advance(symbol, frame);
        self.values.clear();
        self.sweep.unseen.clear();
        self.sweep.moving = false;
        self.tracks.retain(|&key, track| {
            let value = if key.transient() {
                let mut sample = Frame::at(frame.now, frame.reduced);
                let value = track.read(&mut sample);
                if track.at_rest_off() {
                    return false;
                }
                self.sweep.unseen.insert(key, sample.active);
                value
            } else {
                track.read(frame)
            };
            self.values.insert(key, value);
            true
        });
    }

    pub(crate) fn switch_value(&self, setting: Setting, on: bool) -> f32 {
        self.values
            .get(&Key::Switch(setting))
            .copied()
            .unwrap_or_else(|| f32::from(on))
    }
    pub(crate) fn value(&self, key: Key) -> f32 {
        self.values.get(&key).copied().unwrap_or_else(|| match key {
            Key::Segment(g) => index(g.index(&self.snapshot)),
            Key::Strip(s) => index(self.desk.selected(s)),
            Key::Delay | Key::Page => 1.,
            Key::Auto => f32::from(self.desk.automatic),
            Key::Insecure => f32::from(self.desk.insecure),
            _ => 0.,
        })
    }

    pub(crate) fn rule_transition(&mut self, disabled: bool) {
        self.tracks.remove(&Key::Rule);
        self.glide(
            Key::Rule,
            Pace::Control,
            f32::from(disabled),
            f32::from(!disabled),
        );
    }
    pub(crate) fn refreshed(&mut self) {
        self.tracks.remove(&Key::Delay);
        self.glide(Key::Delay, Pace::Control, 0., 1.);
    }
    pub(crate) fn reset_overlay(&mut self) {
        if !self.drawer() {
            return;
        }
        self.drawer_motion.generation = self.drawer_motion.generation.wrapping_add(1);
        if !self.reduced() && !self.drawer_motion.presence.gone() {
            self.drawer_motion.outgoing = self.face();
        }
        self.overlay = Overlay::Closed;
        self.tracks.remove(&Key::Source);
        self.clear_feedback();
    }
    pub(crate) fn reset_options(&mut self) {
        use crate::workspace::{ImportSource, Strip};
        self.desk.import_source = ImportSource::Remote;
        self.tracks.retain(|k, _| {
            !matches!(
                k,
                Key::Strip(Strip::Strategy | Strip::Compilation | Strip::ImportSource)
                    | Key::Auto
                    | Key::Insecure
            )
        });
    }
    pub(crate) fn navigate(&mut self, page: Page, now: Instant) {
        if self.page != page {
            self.clear_feedback();
            self.page = page;
            self.tracks.remove(&Key::Page);
            self.glide_at(Key::Page, Pace::Control, 0., 1., now);
            self.glide_at(
                Key::Navigation,
                Pace::Control,
                0.,
                f32::from(page as u8),
                now,
            );
        }
    }

    /// Both a successful apply and a partial save commit the local draft.
    /// Only the view can update text fields or close a focused sheet.
    pub(crate) fn complete(&mut self, result: CommandResult) -> Option<DraftChange> {
        use crate::workspace::{Confirm, Task};

        let action = self.pending.take();
        self.provider_row = None;
        let quiet = matches!(
            action,
            Some(Action::Drawer(true) | Action::Desk(Task::Load))
        );
        match result {
            Ok(message) => self.notice = (!quiet).then_some(message),
            Err(CommandError::Saved(message)) => self.notice = Some(message),
            Err(CommandError::Failed(message)) => {
                if action == Some(Action::Desk(Task::Submit)) {
                    self.desk.error = Some(message);
                }
                self.notice = Some(message);
                return None;
            }
        }
        match action? {
            Action::Save(form) => return Some(DraftChange::Accept(form)),
            Action::Desk(Task::Submit) => return Some(DraftChange::CloseProfile),
            Action::Desk(Task::Single(_) | Task::Test) => self.refreshed(),
            Action::Desk(Task::ConfirmDelete) => self.desk.confirm = Confirm::None,
            _ => {}
        }
        None
    }

    pub(crate) fn command(&mut self, a: Action) -> Option<Command> {
        Some(match a {
            Action::Toggle(s) => {
                let on = !self.enabled(s);
                match s {
                    Setting::Mica | Setting::Motion => {
                        match s {
                            Setting::Mica => self.appearance.mica = on,
                            _ => self.appearance.motion = on,
                        }
                        self.glide(Key::Switch(s), Pace::Control, f32::from(!on), f32::from(on));
                        Command::Save(self.appearance)
                    }
                    Setting::Sniffer(option) => Command::Update(Edit::Sniffer(option, on)),
                    Setting::Tun => Command::Update(Edit::Tun(on)),
                    Setting::AutoRoute => Command::Update(Edit::AutoRoute(on)),
                    Setting::StrictRoute => Command::Update(Edit::StrictRoute(on)),
                    Setting::Lan => Command::Update(Edit::Lan(on)),
                    Setting::Ipv6 => Command::Update(Edit::Ipv6(on)),
                    Setting::Proxy => Command::SetSystemProxy(on),
                    Setting::Autostart => Command::SetAutostart(on),
                    Setting::Uwp(id) => Command::SetUwpLoopback(id, on),
                }
            }
            Action::Select(g, i) => g.select(i)?,
            Action::Collect => Command::Collect,
            Action::Maintain(job) => Command::Maintain(job, self.snapshot.providers.clone()),
            Action::Start => Command::StartCore,
            Action::Stop => Command::StopCore,
            Action::Restart => Command::RestartCore,
            Action::Reload => Command::ReloadCore,
            Action::Refresh | Action::Endpoint => Command::Refresh,
            Action::Recover => Command::RecoverSystemProxy,
            Action::Firewall(true) => Command::ApplyFirewall,
            Action::Firewall(false) => Command::RemoveFirewall,
            Action::Drawer(true) => Command::ListUwpLoopback,
            Action::FlushDns => Command::FlushDnsCache,
            Action::FlushFakeip => Command::FlushFakeipCache,
            Action::UpdateStatus => Command::RefreshUpdateStatus,
            Action::UpdateCore => Command::TriggerUpdate(Asset::Core),
            Action::UpdateGeoIp => Command::TriggerUpdate(Asset::GeoIp),
            Action::UpdateGeoSite => Command::TriggerUpdate(Asset::GeoSite),
            Action::UpdateCountry => Command::TriggerUpdate(Asset::CountryMmdb),
            Action::UpdateAsn => Command::TriggerUpdate(Asset::AsnMmdb),
            _ => return None,
        })
    }
}
pub(crate) fn index(i: usize) -> f32 {
    f32::from(u16::try_from(i).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feedback_only_retains_visible_targets_and_collects_resting_tracks() {
        use std::time::Duration;
        let mut model = AppModel::new(true, true);
        let start = Instant::now();
        for seq in 0..10_000 {
            let key = Key::RowPress(RowTarget::Log(seq));
            assert!(!model.feedback(key, false, start));
        }
        assert_eq!(model.tracks.capacity(), 0);

        for seq in 0..10_000 {
            let id = RowTarget::Log(seq);
            let keys = [Key::RowHover(id), Key::RowPress(id)];
            for key in keys {
                assert!(model.feedback(key, true, start));
                assert!(!model.feedback(key, true, start));
            }
            model.advance(&mut Frame::at(start, false));
            model.mark_feedback(keys);
            assert!(model.finish_feedback());
            assert_eq!(model.tracks.len(), 2);
            assert_eq!(model.values.len(), 2);
        }
        let now = start + Duration::from_secs(1);
        let last = RowTarget::Log(9999);
        let keys = [Key::RowHover(last), Key::RowPress(last)];
        model.advance(&mut Frame::at(now, false));
        model.mark_feedback(keys);
        assert!(!model.finish_feedback());
        for key in keys {
            assert!(model.feedback(key, false, now));
            assert!(!model.feedback(key, false, now));
        }
        model.advance(&mut Frame::at(now + Duration::from_secs(1), false));
        assert!(model.tracks.is_empty() && model.values.is_empty());
        assert!(!model.finish_feedback());
    }

    #[test]
    fn catalogue_replacement_invalidates_node_and_latency_targets() {
        let mut model = AppModel::new(true, true);
        let id = model.node_id(0);
        let keys = [
            Key::RowHover(RowTarget::Node(id)),
            Key::RowPress(RowTarget::Delay(id)),
        ];
        for key in keys {
            assert!(model.current_target(key));
            assert!(model.feedback(key, true, Instant::now()));
        }
        model.receive(Snapshot::empty(State::Running));
        model.advance(&mut Frame::new(false));
        assert!(!model.finish_feedback());
        for key in keys {
            assert!(!model.current_target(key));
            assert!(!model.has_feedback(key));
        }
    }

    #[test]
    fn every_page_settles_immediately_with_system_or_local_motion_disabled() {
        for system_motion in [false, true] {
            let mut model = AppModel::new(true, system_motion);
            model.appearance.motion = !system_motion;
            for page in Page::ALL {
                let mut frame = Frame::new(model.reduced());
                model.navigate(page, frame.now);
                model.advance(&mut frame);
                assert_eq!(model.page, page);
                assert!((model.value(Key::Page) - 1.).abs() < f32::EPSILON);
                assert!((model.value(Key::Navigation) - f32::from(page as u8)).abs() < 1e-6);
                assert!(!frame.is_active());
            }
        }
    }
    #[test]
    fn replacement_keeps_one_frame_and_releases_the_old_overlay() {
        let start = Instant::now();
        let mut m = AppModel::new(true, true);
        m.appearance.motion = true;
        m.open_overlay(Overlay::Providers);
        m.advance(&mut Frame::at(start, true));
        let width = m.drawer_motion.pixels;
        m.reset_overlay();
        m.advance(&mut Frame::at(start, false));
        assert!(m.blocks_page() && !m.drawer());
        let pivot = start + Pace::Control.duration() / 8;
        m.advance(&mut Frame::at(pivot, false));
        let q = m.drawer_motion.presence.value;
        assert!((q - 0.5).abs() < 1e-6);
        m.open_overlay(Overlay::Dns(crate::diagnostics::Lookup::default()));
        m.advance(&mut Frame::at(pivot, false));
        assert!(m.drawer_motion.outgoing.is_none());
        assert!((m.drawer_motion.presence.value - q).abs() < 1e-6);
        assert!((m.drawer_motion.pixels - width).abs() < 1e-6);
        m.advance(&mut Frame::at(pivot + Pace::Control.duration(), false));
        assert!((m.drawer_motion.pixels - ExitFace::Dns.width()).abs() < 1e-6);
        m.reset_overlay();
        m.advance(&mut Frame::at(pivot + Pace::Page.duration(), true));
        assert!(!m.blocks_page() && m.drawer_motion.presence.gone());
    }

    #[test]
    fn commands_wait_for_confirmed_state() {
        let mut m = AppModel::new(false, true);
        assert!(matches!(
            m.command(Action::Toggle(Setting::Tun)),
            Some(Command::Update(Edit::Tun(true)))
        ));
        assert!(!m.enabled(Setting::Tun));
        let mut s = Snapshot::empty(State::Running);
        s.port = Some(7890);
        s.settings.runtime.tun.enable = true;
        m.receive(s);
        assert!(m.enabled(Setting::Tun));
        m.notice = Some("已复制");
        m.receive(Snapshot::empty(State::Offline));
        assert!(m.notice.is_none() && m.snapshot.endpoint().is_none());
    }
}
