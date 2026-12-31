//! Little Blue Flower. All placements share a timeline, but sample hover independently.
mod geometry;
mod paint;
#[cfg(test)]
mod tests;

use crate::{
    bridge::{Background, State, providers::Job},
    diagnostics::{Load, Source},
    model::{Action, AppModel, Form, Overlay, Page, Setting},
    motion::Frame,
    workspace::Task,
};
use mihomo_backend::config::RoutingMode;
use std::{
    f32::consts::PI,
    time::{Duration, Instant},
};

const OUT: Duration = Duration::from_millis(165);
const HUB: Duration = Duration::from_millis(35);
const IN: Duration = Duration::from_millis(215);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Symbol {
    Rule,
    Global,
    Direct,
    Stopped,
    Offline,
    Error,
    Working,
    Probing,
    Syncing,
    Retrying,
}

impl Symbol {
    // Milliseconds per beat and beats per cycle.
    fn rhythm(self) -> (u16, u8) {
        match self {
            Self::Working | Self::Syncing => (440, 4),
            Self::Probing => (460, 4),
            Self::Retrying => (440, 6),
            Self::Rule
            | Self::Global
            | Self::Direct
            | Self::Stopped
            | Self::Offline
            | Self::Error => (0, 0),
        }
    }

    pub(crate) fn period_ms(self) -> u64 {
        let (beat, count) = self.rhythm();
        u64::from(beat) * u64::from(count)
    }

    pub(crate) fn for_model(model: &AppModel) -> Self {
        match &model.overlay {
            Overlay::Dns(lookup) if matches!(lookup.data, Load::Loading) => return Self::Probing,
            Overlay::Viewer(viewer)
                if viewer.source == Source::Effective && matches!(viewer.data, Load::Loading) =>
            {
                return Self::Syncing;
            }
            _ => {}
        }
        match model.pending {
            Some(Action::Toggle(Setting::Sniffer(_))) if model.snapshot.state == State::Running => {
                return Self::Working;
            }
            Some(
                Action::Collect
                | Action::Start
                | Action::Restart
                | Action::Reload
                | Action::Stop
                | Action::Desk(Task::Activate(_)),
            ) => return Self::Working,
            Some(Action::Maintain(Job::Health(_)) | Action::Desk(Task::Single(_) | Task::Test)) => {
                return Self::Probing;
            }
            Some(
                Action::Maintain(Job::Refresh(..))
                | Action::Desk(
                    Task::RefreshAll
                    | Task::Refresh(_)
                    | Task::Validate(_)
                    | Task::SaveYaml
                    | Task::ConfirmClear,
                )
                | Action::Save(Form::Mrs)
                | Action::UpdateCore
                | Action::UpdateGeoIp
                | Action::UpdateGeoSite
                | Action::UpdateCountry
                | Action::UpdateAsn,
            ) => return Self::Syncing,
            _ => {}
        }
        let snapshot = &model.snapshot;
        if model.background == Background::RefreshDue
            || (model.page == Page::Preferences && snapshot.updating())
        {
            return Self::Syncing;
        }
        match snapshot.state {
            State::Connecting | State::Starting | State::Reloading | State::Stopping => {
                Self::Working
            }
            State::Retrying => Self::Retrying,
            State::Stopped => Self::Stopped,
            State::Offline => Self::Offline,
            State::Failed(_) => Self::Error,
            State::Running => match snapshot.mode() {
                RoutingMode::Rule => Self::Rule,
                RoutingMode::Global => Self::Global,
                RoutingMode::Direct => Self::Direct,
            },
        }
    }
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn bump(t: f32, a: f32, b: f32) -> f32 {
    (PI * ((t - a) / (b - a)).clamp(0., 1.)).sin().powi(2)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    state: Symbol,
    t: f32,
    openness: f32,
    hover: f32,
    stretch: f32,
}

impl Pose {
    fn still(state: Symbol) -> Self {
        Self {
            state,
            t: 0.,
            openness: 1.,
            hover: 0.,
            stretch: 0.,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Loop,
    // Freeze the departing symbol at the exact beat, even for nonzero seams.
    Out(f32),
    Hub,
    In,
}

#[derive(Clone, Copy)]
pub(crate) struct Mark {
    symbol: Symbol,
    phase: Phase,
    elapsed: Duration,
    last: Option<Instant>,
    pulse: bool,
    reduced: bool,
}

impl Default for Mark {
    fn default() -> Self {
        Self::still(Symbol::Offline)
    }
}

impl Mark {
    pub(crate) fn still(symbol: Symbol) -> Self {
        Self {
            symbol,
            phase: Phase::Loop,
            elapsed: Duration::ZERO,
            last: None,
            pulse: false,
            reduced: false,
        }
    }

    pub(crate) fn pulse(&mut self) {
        // The next frame decides visibility and motion preference. The last
        // frame may have been drawn while the window was hidden.
        if self.phase == Phase::Loop {
            self.pulse = true;
        }
    }

    fn needs_frame(self) -> bool {
        !self.reduced && (self.phase != Phase::Loop || self.symbol.rhythm().1 > 0 || self.pulse)
    }

    pub(crate) fn advance(&mut self, target: Symbol, frame: &mut Frame) {
        if frame.reduced {
            *self = Self {
                reduced: true,
                ..Self::still(target)
            };
            return;
        }
        self.reduced = false;
        let dt = frame
            .now
            .saturating_duration_since(self.last.unwrap_or(frame.now));
        self.tick(target, dt);
        let active = self.needs_frame();
        self.last = active.then_some(frame.now);
        frame.active |= active;
    }

    // Consume whole phases before sampling. A late frame never lengthens a transition.
    fn tick(&mut self, target: Symbol, mut dt: Duration) {
        loop {
            let (duration, next) = match self.phase {
                Phase::Loop => {
                    let switching = self.symbol != target || self.pulse;
                    let period = self.symbol.period_ms();
                    if period == 0 {
                        if !switching {
                            return;
                        }
                        (Duration::ZERO, Phase::Out(0.))
                    } else {
                        let beat = u64::from(self.symbol.rhythm().0);
                        let left =
                            Duration::from_millis(beat).saturating_sub(wrap(self.elapsed, beat));
                        if !switching || dt < left {
                            self.elapsed = wrap(self.elapsed + dt, period);
                            return;
                        }
                        let seam = self.elapsed + left;
                        let frozen =
                            wrap(seam, period).div_duration_f32(Duration::from_millis(period));
                        (seam, Phase::Out(frozen))
                    }
                }
                Phase::Out(_) => (OUT, Phase::Hub),
                Phase::Hub => (HUB, Phase::In),
                Phase::In if self.symbol != target => (IN, Phase::Out(0.)),
                Phase::In => (IN, Phase::Loop),
            };
            let left = duration.saturating_sub(self.elapsed);
            if dt < left {
                self.elapsed += dt;
                return;
            }
            dt -= left;
            if self.phase == Phase::Hub {
                self.symbol = target;
            }
            self.phase = next;
            self.elapsed = Duration::ZERO;
            self.pulse = false;
        }
    }

    fn pose(self, hover: f32, size: f32) -> Pose {
        let mut pose = Pose::still(self.symbol);
        if self.reduced {
            return pose;
        }
        if size > 16. {
            pose.hover = hover.clamp(0., 1.);
        }
        match self.phase {
            Phase::Loop => {
                let period = self.symbol.period_ms();
                if period > 0 {
                    pose.t = self.elapsed.div_duration_f32(Duration::from_millis(period));
                }
            }
            Phase::Out(t) => {
                let q = self.elapsed.div_duration_f32(OUT);
                pose.t = t;
                pose.openness = 1. - smooth(q);
                pose.stretch = -0.067 * bump(q, 0.02, 0.83);
            }
            Phase::Hub => pose.openness = 0.,
            Phase::In => {
                let q = self.elapsed.div_duration_f32(IN);
                pose.openness = 1. - (1. - q).powi(3) * (1. + 3. * q);
                pose.stretch = 0.064 * bump(q, 0.05, 0.77) - 0.023 * bump(q, 0.61, 1.);
            }
        }
        pose
    }
}

// Reduce whole seconds before converting to nanoseconds, even after long suspensions.
fn wrap(age: Duration, period_ms: u64) -> Duration {
    if age < Duration::from_millis(period_ms) {
        return age;
    }
    let nanos = (age.as_secs() % period_ms) * 1_000_000_000 + u64::from(age.subsec_nanos());
    Duration::from_nanos(nanos % (period_ms * 1_000_000))
}
