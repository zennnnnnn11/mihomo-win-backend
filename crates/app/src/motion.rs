//! One time sample and at most one frame request per render, regardless of track count.
use gpui::{SpringConfig, SpringState, Window};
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
            Self::Micro => 180,
            Self::Scroll | Self::Control => 280,
            Self::Page => 360,
            Self::Ambient => 480,
        })
    }

    fn progress(self, elapsed: Duration) -> f32 {
        let t = (elapsed.as_secs_f32() / self.duration().as_secs_f32()).min(1.);
        if t >= 1. {
            return 1.;
        }
        match self {
            Self::Scroll => 1. - (1. - t).powi(4),
            Self::Control => {
                // Critical damping in normalized time. Normalize the residual so
                // the endpoint is exact, even on a low refresh rate display.
                const SPRING: SpringConfig = SpringConfig::new(64., 16., 1.);
                let state = SpringState {
                    position: 0.,
                    velocity: 0.,
                };
                SPRING.step(state, 1., t).position / SPRING.step(state, 1., 1.).position
            }
            Self::Page => t * t * t * (10. + t * (-15. + 6. * t)),
            Self::Micro | Self::Ambient => 1. - (1. - t).powi(5),
        }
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
        let t = self.pace.progress(now.saturating_duration_since(start));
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
        if let Some(start) = self.start {
            if frame.reduced || frame.now.saturating_duration_since(start) >= self.pace.duration() {
                self.start = None;
            } else {
                frame.active = true;
            }
        }
        self.at(frame.now)
    }
}

pub(crate) struct Frame {
    now: Instant,
    reduced: bool,
    active: bool,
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
