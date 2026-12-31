//! Analytic motion, with a shared hub between independent trajectories.
//! Inspired by the seam and hub transitions in sentacraft/corner-dots.
mod geometry;
#[cfg(test)]
mod tests;

use crate::{
    bridge::{Background, State},
    diagnostics::{Load, Source},
    model::{Action, AppModel, Form, Overlay, Page},
    motion::Frame,
    workspace::Task,
};
use geometry::Pose;
use gpui::Canvas;
use mihomo_backend::config::RoutingMode;
use std::time::{Duration, Instant};

const BEAT: Duration = Duration::from_millis(480);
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
    Breath,
    Sweep,
    Orbit,
    Star,
    Swap,
}

impl Symbol {
    fn looping(self) -> bool {
        matches!(
            self,
            Self::Breath | Self::Sweep | Self::Orbit | Self::Star | Self::Swap
        )
    }

    pub(crate) fn for_model(model: &AppModel) -> Self {
        match &model.overlay {
            Overlay::Dns(lookup) if matches!(lookup.data, Load::Loading) => return Self::Star,
            Overlay::Viewer(viewer)
                if viewer.source == Source::Effective && matches!(viewer.data, Load::Loading) =>
            {
                return Self::Swap;
            }
            _ => {}
        }
        match model.pending {
            Some(Action::Toggle(crate::model::Setting::Sniffer(_)))
                if model.snapshot.state == State::Running =>
            {
                return Self::Breath;
            }
            Some(
                Action::Collect
                | Action::Start
                | Action::Restart
                | Action::Reload
                | Action::Desk(Task::Activate(_)),
            ) => return Self::Breath,
            Some(
                Action::Maintain(crate::bridge::providers::Job::Health(_))
                | Action::Desk(Task::Single(_) | Task::Test),
            ) => return Self::Sweep,
            Some(Action::Desk(Task::Validate(_) | Task::SaveYaml | Task::ConfirmClear)) => {
                return Self::Swap;
            }
            Some(
                Action::Maintain(crate::bridge::providers::Job::Refresh(..))
                | Action::Desk(Task::RefreshAll | Task::Refresh(_))
                | Action::Save(Form::Mrs)
                | Action::UpdateCore
                | Action::UpdateGeoIp
                | Action::UpdateGeoSite
                | Action::UpdateCountry
                | Action::UpdateAsn,
            ) => return Self::Orbit,
            _ => {}
        }
        let snapshot = &model.snapshot;
        if model.background == Background::RefreshDue
            || (model.page == Page::Preferences && snapshot.updating())
        {
            return Self::Orbit;
        }
        match snapshot.state {
            State::Starting | State::Retrying | State::Reloading => Self::Breath,
            State::Stopped | State::Stopping => Self::Stopped,
            State::Offline | State::Connecting | State::Failed(_) => Self::Offline,
            State::Running => match snapshot.mode() {
                RoutingMode::Rule => Self::Rule,
                RoutingMode::Global => Self::Global,
                RoutingMode::Direct => Self::Direct,
            },
        }
    }

    // Every integer beat is a seam. Keep the phase small even after days of uptime.
    fn sample(self, elapsed: Duration) -> Pose {
        Pose::sample(
            self,
            remainder(elapsed, BEAT * 12).as_secs_f32() / BEAT.as_secs_f32(),
        )
    }
}

fn remainder(elapsed: Duration, period: Duration) -> Duration {
    // Both periods are shorter than six seconds, so the remainder fits u64.
    Duration::from_nanos(u64::try_from(elapsed.as_nanos() % period.as_nanos()).unwrap_or_default())
}

#[derive(Clone, Copy)]
enum Phase {
    Hold,
    Seam(Duration),
    Out(Pose),
    Hub,
    In,
}

#[derive(Clone, Copy)]
pub(crate) struct Mark {
    symbol: Symbol,
    phase: Phase,
    since: Option<Instant>,
    pose: Pose,
    pulse: bool,
}
impl Default for Mark {
    fn default() -> Self {
        Self::still(Symbol::Offline)
    }
}
impl Mark {
    fn still(symbol: Symbol) -> Self {
        Self {
            symbol,
            phase: Phase::Hold,
            since: None,
            pose: symbol.sample(Duration::ZERO),
            pulse: false,
        }
    }
    pub(crate) fn pulse(&mut self) {
        self.pulse = true;
    }
    pub(crate) fn hero(self, hover: f32, diameter: f32) -> Canvas<()> {
        self.pose.draw(diameter, hover, self.symbol)
    }
    pub(crate) fn logo(self, hover: f32) -> Canvas<()> {
        self.pose.draw(28., hover, self.symbol)
    }
    pub(crate) fn indicator(self) -> Canvas<()> {
        self.pose.draw(16., 0., self.symbol)
    }

    pub(crate) fn advance(&mut self, target: Symbol, frame: &mut Frame) {
        if frame.reduced {
            *self = Self::still(target);
            return;
        }
        let start = *self.since.get_or_insert(frame.now);
        let mut elapsed = frame.now.saturating_duration_since(start);
        // Consume whole phases first. A dropped frame must not extend a transition.
        loop {
            let (duration, next) = match self.phase {
                Phase::Hold if self.symbol == target && !self.pulse => {
                    self.pose = self.symbol.sample(elapsed);
                    frame.active |= self.symbol.looping();
                    return;
                }
                Phase::Hold => {
                    self.pulse = false;
                    let offset = remainder(elapsed, BEAT);
                    let end = if self.symbol.looping() && !offset.is_zero() {
                        elapsed.saturating_sub(offset) + BEAT
                    } else {
                        elapsed
                    };
                    self.phase = Phase::Seam(end);
                    continue;
                }
                Phase::Seam(end) => {
                    if elapsed < end {
                        self.pose = self.symbol.sample(elapsed);
                        break;
                    }
                    (end, Phase::Out(self.symbol.sample(end)))
                }
                Phase::Out(from) => {
                    if elapsed < OUT {
                        self.pose = from.toward(Pose::HUB, elapsed, OUT);
                        break;
                    }
                    (OUT, Phase::Hub)
                }
                Phase::Hub => {
                    if elapsed < HUB {
                        self.pose = Pose::HUB;
                        break;
                    }
                    // Collapse intermediate requests into the latest destination.
                    self.symbol = target;
                    (HUB, Phase::In)
                }
                Phase::In => {
                    if elapsed < IN {
                        self.pose =
                            Pose::HUB.toward(self.symbol.sample(Duration::ZERO), elapsed, IN);
                        break;
                    }
                    (IN, Phase::Hold)
                }
            };
            self.phase = next;
            elapsed = elapsed.saturating_sub(duration);
            self.since = frame.now.checked_sub(elapsed);
        }
        frame.active = true;
    }
}
