//! Timer arithmetic only. The shell supplies monotonic time and entropy.
use std::{num::NonZeroU32, time::Duration};
use tokio::time::Instant;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Attempt(NonZeroU32);

impl Attempt {
    pub(super) fn number(self) -> NonZeroU32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Retry {
    pub attempt: Attempt,
    pub delay_ms: u32,
    pub due: Instant,
}

impl Retry {
    pub(super) fn next(previous: Option<Attempt>, now: Instant, entropy: u32) -> Option<Self> {
        let used = previous.map_or(0, |n| n.0.get());
        if used == 5 {
            return None;
        }
        let base = 1000 << used;
        let delay_ms = base - base / 10 + entropy % (base / 5 + 1);
        Some(Self {
            attempt: Attempt(NonZeroU32::MIN.saturating_add(used)),
            delay_ms,
            due: now + Duration::from_millis(delay_ms.into()),
        })
    }
}

const PROBE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Eq, PartialEq)]
struct Probation {
    attempt: Attempt,
    probe_at: Instant,
    healthy_since: Option<Instant>,
}

/// Only a running child can own probe and recovery deadlines.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Watchdog {
    probation: Option<Probation>,
    burst: Option<(Instant, Instant)>,
}

impl Watchdog {
    pub(super) fn started(attempt: Option<Attempt>, now: Instant) -> Self {
        Self {
            probation: attempt.map(|attempt| Probation {
                attempt,
                probe_at: now + PROBE,
                healthy_since: Some(now),
            }),
            burst: None,
        }
    }

    pub(super) fn attempt(&self) -> Option<Attempt> {
        self.probation.as_ref().map(|p| p.attempt)
    }

    pub(super) fn probe_due(&self, now: Instant) -> bool {
        self.probation.as_ref().is_some_and(|p| p.probe_at <= now)
    }

    pub(super) fn health_sample(&mut self, now: Instant, healthy: bool) {
        if let Some(p) = &mut self.probation {
            p.probe_at = now + PROBE;
            if !healthy {
                p.healthy_since = None;
            } else if now.duration_since(*p.healthy_since.get_or_insert(now))
                >= Duration::from_secs(60)
            {
                self.probation = None;
            }
        }
    }

    pub(super) fn suspend(&mut self) {
        self.burst = None;
    }

    pub(super) fn resume(&mut self, pause: Duration) {
        if let Some(p) = &mut self.probation {
            p.probe_at += pause;
            if let Some(start) = &mut p.healthy_since {
                *start += pause;
            }
        }
    }

    pub(super) fn debounce(&mut self, now: Instant) {
        let first = self.burst.map_or(now, |(start, _)| start);
        self.burst = Some((
            first,
            (now + Duration::from_secs(2)).min(first + Duration::from_secs(10)),
        ));
    }

    pub(super) fn recovery_due(&mut self, now: Instant) {
        if let Some((_, due)) = &mut self.burst {
            *due = now;
        }
    }

    pub(super) fn take_recovery(&mut self, now: Instant) -> bool {
        self.burst.take_if(|(_, due)| *due <= now).is_some()
    }
}

#[cfg(test)]
impl Watchdog {
    // Choose the representative where a probe is due before the next burst
    // deadline. This preserves the region, including a broken health streak.
    pub(super) fn probe_now(&mut self, now: Instant) {
        if let Some(p) = &mut self.probation {
            p.probe_at = now;
            p.healthy_since = p.healthy_since.map(|_| now - PROBE);
        }
    }

    // Quotient the unbounded clock for the graph. A pending burst can lose to
    // a probe, an expired one cannot. A continuous healthy streak may mature.
    pub(super) fn region(&self, now: Instant) -> (bool, Option<bool>) {
        (
            self.probation
                .as_ref()
                .is_some_and(|p| p.healthy_since.is_some()),
            self.burst.map(|(_, due)| due <= now),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_and_five_attempt_limit() {
        let now = Instant::now();
        let mut attempt = None;
        for (n, base) in (1..=5).zip([1000, 2000, 4000, 8000, 16000]) {
            let low = Retry::next(attempt, now, 0).unwrap();
            let high = Retry::next(attempt, now, base / 5).unwrap();
            let wrapped = Retry::next(attempt, now, base / 5 + 1).unwrap();
            let max = Retry::next(attempt, now, u32::MAX).unwrap();
            assert_eq!(low.attempt.number().get(), n);
            assert_eq!(
                (low.delay_ms, high.delay_ms, wrapped.delay_ms),
                (base * 9 / 10, base * 11 / 10, base * 9 / 10)
            );
            assert!((base * 9 / 10..=base * 11 / 10).contains(&max.delay_ms));
            attempt = Some(low.attempt);
        }
        assert_eq!(Retry::next(attempt, now, 0), None);
    }

    #[test]
    fn only_continuous_awake_health_clears_probation() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut w = Watchdog::started(Some(Retry::next(None, start, 0).unwrap().attempt), start);
        assert!(!w.probe_due(at(9)));
        assert!(w.probe_due(at(10)));
        w.health_sample(at(10), false);
        w.health_sample(at(20), true);
        w.suspend();
        w.resume(Duration::from_secs(100));
        assert!(!w.probe_due(at(129)));
        assert!(w.probe_due(at(130)));
        w.health_sample(at(179), true);
        assert!(w.attempt().is_some());
        w.health_sample(at(180), true);
        assert!(w.attempt().is_none());
        assert!(!w.probe_due(at(200)));
    }

    #[test]
    fn bursts_wait_two_seconds_but_never_more_than_ten() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut w = Watchdog::default();
        for second in 0..10 {
            w.debounce(at(second));
            assert!(!w.take_recovery(at(second)));
        }
        assert!(w.take_recovery(at(10)));
        assert!(!w.take_recovery(at(10)));
        w.debounce(at(11));
        assert!(!w.take_recovery(at(12)));
        assert!(w.take_recovery(at(13)));
        w.debounce(at(14));
        w.suspend();
        assert!(!w.take_recovery(at(20)));
    }
}
