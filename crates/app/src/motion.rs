//! One time sample and at most one frame request per render, regardless of track count.
use gpui::Window;
use std::time::{Duration, Instant};

/// One-shot text feedback, independent of the animation clock.
pub(crate) const NOTICE_LIFETIME: Duration = Duration::from_millis(1600);

#[derive(Clone, Copy)]
pub(crate) enum Pace {
    Micro,
    Scroll,
    Control,
    Page,
    Ambient,
}

impl Pace {
    fn duration(self) -> Duration {
        Duration::from_millis(match self {
            Self::Micro => 83,
            Self::Scroll | Self::Control => 167,
            Self::Page | Self::Ambient => 250,
        })
    }

    fn sample(self, elapsed: Duration, exiting: bool) -> f32 {
        let t = (elapsed.as_secs_f32() / self.duration().as_secs_f32()).min(1.);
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
    start: Option<Instant>,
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
        let Some(start) = self.start else {
            return self.goal;
        };
        let t = self.pace.sample(
            now.saturating_duration_since(start),
            matches!(self.pace, Pace::Micro) && self.goal < self.from,
        );
        self.from + (self.goal - self.from) * t
    }

    pub(crate) fn to(&mut self, goal: f32, now: Instant) {
        if (self.goal - goal).abs() <= f32::EPSILON {
            return;
        }
        self.from = self.at(now);
        self.goal = goal;
        self.start = Some(now);
    }

    pub(crate) fn at_rest_off(&self) -> bool {
        self.start.is_none() && self.goal.abs() <= f32::EPSILON
    }

    pub(crate) fn read(&mut self, frame: &mut Frame) -> f32 {
        let Some(start) = self.start else {
            return self.goal;
        };
        let elapsed = frame.now.saturating_duration_since(start);
        if frame.reduced || elapsed >= self.pace.duration() {
            self.start = None;
            return self.goal;
        }
        frame.active = true;
        self.at(frame.now)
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

    #[cfg(test)]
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
    fn fluent_curves_are_time_reversals() {
        let pace = Pace::Control;
        let dt = pace.duration() / 8;
        assert!((pace.sample(dt, false) - 0.5).abs() < 1e-6);
        for ms in 0..=167 {
            let elapsed = Duration::from_millis(ms);
            let sum = pace.sample(elapsed, true)
                + pace.sample(pace.duration().saturating_sub(elapsed), false);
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
