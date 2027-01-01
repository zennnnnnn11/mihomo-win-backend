//! One time sample and at most one frame request per render, regardless of track count.
use gpui::Window;
use std::time::{Duration, Instant};

/// One-shot text feedback, independent of the animation clock.
pub(crate) const NOTICE_LIFETIME: Duration = Duration::from_millis(1600);

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Countdown {
    #[default]
    Off,
    Paused(Duration),
    Running(Instant),
}

impl Countdown {
    pub(crate) fn deadline(&mut self, running: bool, now: Instant) -> Option<Instant> {
        match (*self, running) {
            (Self::Paused(remaining), true) => *self = Self::Running(now + remaining),
            (Self::Running(end), false) => *self = Self::Paused(end.saturating_duration_since(now)),
            (Self::Off, _) | (Self::Paused(_), false) | (Self::Running(_), true) => {}
        }
        if let Self::Running(end) = *self {
            Some(end)
        } else {
            None
        }
    }

    pub(crate) fn expired(&mut self, now: Instant) -> bool {
        if matches!(*self, Self::Running(end) if end <= now) {
            *self = Self::Off;
            return true;
        }
        false
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Pace {
    Micro,
    Scroll,
    Control,
    Page,
    Ambient,
}

impl Pace {
    pub(crate) fn duration(self) -> Duration {
        Duration::from_millis(match self {
            Self::Micro => 83,
            Self::Scroll | Self::Control => 167,
            Self::Page | Self::Ambient => 250,
        })
    }

    fn sample(t: f32, exiting: bool) -> f32 {
        let t = t.min(1.);
        // WinUI cubic-bezier(0,0,0,1) has x = u³. Its time reversal
        // cubic-bezier(1,0,1,1) accelerates departing feedback.
        let u = if exiting {
            1. - (1. - t).cbrt()
        } else {
            t.cbrt()
        };
        u * u * (3. - 2. * u)
    }
}

pub(crate) struct Track {
    pace: Pace,
    from: f32,
    goal: f32,
    start: Option<(Instant, Duration)>,
}

impl Track {
    pub(crate) const fn new(pace: Pace, value: f32) -> Self {
        Self {
            pace,
            from: value,
            goal: value,
            start: None,
        }
    }

    fn at(&self, now: Instant) -> f32 {
        let Some((start, duration)) = self.start else {
            return self.goal;
        };
        let t = Pace::sample(
            now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32(),
            matches!(self.pace, Pace::Micro) && self.goal < self.from,
        );
        self.from + (self.goal - self.from) * t
    }

    pub(crate) fn to(&mut self, goal: f32, now: Instant) {
        self.retarget(goal, self.pace, now, false);
    }

    fn retarget(&mut self, goal: f32, pace: Pace, now: Instant, proportional: bool) {
        if self.targets(goal) {
            return;
        }
        // Sample with the old pace before reversing. Only normalized presence
        // tracks shorten the new leg in proportion to the remaining distance.
        self.from = self.at(now);
        self.pace = pace;
        self.goal = goal;
        let duration = if proportional {
            pace.duration().mul_f32((goal - self.from).abs())
        } else {
            pace.duration()
        };
        self.start = (!duration.is_zero()).then_some((now, duration));
    }

    pub(crate) fn targets(&self, goal: f32) -> bool {
        (self.goal - goal).abs() <= f32::EPSILON
    }

    pub(crate) fn at_rest_off(&self) -> bool {
        self.start.is_none() && self.targets(0.)
    }

    pub(crate) fn read(&mut self, frame: &mut Frame) -> f32 {
        let Some((start, duration)) = self.start else {
            return self.goal;
        };
        let elapsed = frame.now.saturating_duration_since(start);
        if frame.reduced || elapsed >= duration {
            self.start = None;
            return self.goal;
        }
        frame.active = true;
        self.at(frame.now)
    }
}

/// Retarget once per render so replacements in one update share a timestamp.
pub(crate) struct Presence {
    track: Track,
    pub(crate) value: f32,
}

impl Default for Presence {
    fn default() -> Self {
        Self {
            track: Track::new(Pace::Control, 0.),
            value: 0.,
        }
    }
}

impl Presence {
    pub(crate) fn advance(&mut self, open: bool, enter: Pace, frame: &mut Frame) {
        let pace = if open { enter } else { Pace::Control };
        self.track.retarget(f32::from(open), pace, frame.now, true);
        self.value = self.track.read(frame);
    }

    pub(crate) fn shown(&self) -> bool {
        self.track.start.is_none() && self.track.goal > 0.
    }

    pub(crate) fn gone(&self) -> bool {
        self.track.at_rest_off()
    }
}

pub(crate) struct Frame {
    pub(crate) now: Instant,
    pub(crate) reduced: bool,
    pub(crate) active: bool,
}

impl Frame {
    pub(crate) fn new(reduced: bool) -> Self {
        Self {
            now: Instant::now(),
            reduced,
            active: false,
        }
    }

    pub(crate) fn schedule(self, window: &Window) {
        if self.active {
            window.request_animation_frame();
        }
    }

    pub(crate) const fn at(now: Instant, reduced: bool) -> Self {
        Self {
            now,
            reduced,
            active: false,
        }
    }

    #[cfg(test)]
    pub(crate) const fn is_active(&self) -> bool {
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_reverses_from_every_entry_sample_and_settles() {
        let start = Instant::now();
        for ms in 0..=250 {
            let mut p = Presence::default();
            p.advance(true, Pace::Page, &mut Frame::at(start, false));
            let pivot = start + Duration::from_millis(ms);
            p.advance(true, Pace::Page, &mut Frame::at(pivot, false));
            let before = p.value;
            p.advance(false, Pace::Page, &mut Frame::at(pivot, false));
            assert!((p.value - before).abs() < 1e-6);
            let end = pivot + Pace::Control.duration().mul_f32(before);
            let mut frame = Frame::at(end, false);
            p.advance(false, Pace::Page, &mut frame);
            assert!(p.gone() && !frame.is_active());
        }
    }

    #[test]
    fn exit_has_immediate_response_and_can_reverse_or_reduce() {
        let start = Instant::now();
        let mut p = Presence::default();
        p.advance(true, Pace::Page, &mut Frame::at(start, true));
        p.advance(false, Pace::Page, &mut Frame::at(start, false));
        let pivot = start + Pace::Control.duration() / 8;
        p.advance(false, Pace::Page, &mut Frame::at(pivot, false));
        assert!((p.value - 0.5).abs() < 1e-6);
        p.advance(true, Pace::Page, &mut Frame::at(pivot, false));
        assert!((p.value - 0.5).abs() < 1e-6);
        let mut frame = Frame::at(pivot, true);
        p.advance(true, Pace::Page, &mut frame);
        assert!(p.shown() && !frame.is_active());
        p.advance(false, Pace::Page, &mut frame);
        assert!(p.gone() && !frame.is_active());
    }

    #[test]
    fn paused_countdown_neither_ages_nor_restarts() {
        let start = Instant::now();
        let mut timer = Countdown::Paused(NOTICE_LIFETIME);
        let end = start + NOTICE_LIFETIME;
        assert_eq!(timer.deadline(true, start), Some(end));
        assert_eq!(
            timer.deadline(false, start + Duration::from_millis(600)),
            None
        );
        let resume = start + Duration::from_secs(15);
        assert!(!timer.expired(resume));
        assert_eq!(
            timer.deadline(true, resume),
            Some(resume + Duration::from_secs(1))
        );
        assert!(!timer.expired(resume + Duration::from_millis(999)));
        assert!(timer.expired(resume + Duration::from_secs(1)));
        assert_eq!(timer, Countdown::Off);
    }

    #[test]
    fn fluent_curves_are_time_reversals() {
        let pace = Pace::Control;
        let sample = |dt: Duration, exit| {
            Pace::sample(dt.as_secs_f32() / pace.duration().as_secs_f32(), exit)
        };
        let dt = pace.duration() / 8;
        assert!((sample(dt, false) - 0.5).abs() < 1e-6);
        for ms in 0..=167 {
            let elapsed = Duration::from_millis(ms);
            let sum =
                sample(elapsed, true) + sample(pace.duration().saturating_sub(elapsed), false);
            assert!((sum - 1.).abs() < 1e-5);
        }
    }

    #[test]
    fn bounded_monotonic_and_quiet_at_deadline() {
        for pace in [
            Pace::Micro,
            Pace::Scroll,
            Pace::Control,
            Pace::Page,
            Pace::Ambient,
        ] {
            let start = Instant::now();
            let mut track = Track::new(pace, 0.);
            track.to(1., start);
            let mut last = 0.;
            for ms in 0..=500 {
                let dt = Duration::from_millis(ms);
                let mut frame = Frame {
                    now: start + dt,
                    ..Frame::new(false)
                };
                let x = track.read(&mut frame);
                assert!((last..=1.).contains(&x));
                assert_eq!(frame.active, dt < pace.duration());
                last = x;
            }
            assert!((last - 1.).abs() < f32::EPSILON);
        }
    }

    #[test]
    fn retarget_without_jumping_and_reduce_mid_flight() {
        let start = Instant::now();
        let mut x = Track::new(Pace::Control, 0.);
        x.to(5., start);
        let now = start + Duration::from_millis(90);
        let before = x.at(now);
        x.to(1., now);
        assert!((x.at(now) - before).abs() < f32::EPSILON);
        let mut frame = Frame::new(true);
        assert!((x.read(&mut frame) - 1.).abs() < f32::EPSILON);
        assert!(!frame.active);
        assert!(x.start.is_none());
    }
}
