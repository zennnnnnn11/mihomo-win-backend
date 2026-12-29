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

const SPRING: SpringConfig = SpringConfig::new(64., 16., 1.);
const INITIAL: SpringState = SpringState {
    position: 0.,
    velocity: 0.,
};

impl Pace {
    fn duration(self) -> Duration {
        Duration::from_millis(match self {
            Self::Micro => 180,
            Self::Scroll | Self::Control => 280,
            Self::Page => 360,
            Self::Ambient => 480,
        })
    }

    // Sample position and normalized velocity together. Only sliding controls
    // use speed for deformation, other curves affect position alone.
    fn sample(self, elapsed: Duration) -> SpringState {
        let t = (elapsed.as_secs_f32() / self.duration().as_secs_f32()).min(1.);
        if t >= 1. {
            return SpringState {
                position: 1.,
                velocity: 0.,
            };
        }
        let position = match self {
            Self::Scroll => 1. - (1. - t).powi(4),
            Self::Control => {
                // Critical damping in normalized time. Normalize the residual so
                // the endpoint is exact, even on a low refresh rate display.
                let sample = SPRING.step(INITIAL, 1., t);
                let end = SPRING.step(INITIAL, 1., 1.).position;
                return SpringState {
                    position: sample.position / end,
                    velocity: sample.velocity / end,
                };
            }
            Self::Page => t * t * t * (10. + t * (-15. + 6. * t)),
            Self::Micro | Self::Ambient => 1. - (1. - t).powi(5),
        };
        SpringState {
            position,
            velocity: 0.,
        }
    }
}

pub(crate) struct Track {
    pace: Pace,
    from: f32,
    goal: f32,
    start: Option<Instant>,
    stretch: f32,
}

impl Track {
    pub(crate) const fn new(pace: Pace, value: f32) -> Self {
        Self {
            pace,
            from: value,
            goal: value,
            start: None,
            stretch: 0.,
        }
    }

    fn at(&self, now: Instant) -> f32 {
        let Some(start) = self.start else {
            return self.goal;
        };
        let t = self
            .pace
            .sample(now.saturating_duration_since(start))
            .position;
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

    pub(crate) fn stretch(&self) -> f32 {
        self.stretch
    }

    pub(crate) fn read(&mut self, frame: &mut Frame) -> f32 {
        self.stretch = 0.;
        let Some(start) = self.start else {
            return self.goal;
        };
        let elapsed = frame.now.saturating_duration_since(start);
        if frame.reduced || elapsed >= self.pace.duration() {
            self.start = None;
            return self.goal;
        }
        frame.active = true;
        let delta = self.goal - self.from;
        let sample = self.pace.sample(elapsed);
        if matches!(self.pace, Pace::Control) {
            let speed = (sample.velocity * delta).abs();
            self.stretch = 0.055 * (speed / 4.).tanh();
        }
        self.from + delta * sample.position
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
    fn stretch_follows_control_speed_and_stops_exactly() {
        let now = Instant::now();
        let mut track = Track::new(Pace::Control, 0.);
        track.to(1., now);
        for ms in [0, 40, 280] {
            track.read(&mut Frame::at(now + Duration::from_millis(ms), false));
            assert_eq!(track.stretch() > 0., ms == 40);
            assert!(track.stretch() <= 0.055);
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
