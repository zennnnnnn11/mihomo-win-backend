use super::{Failure, State};
use std::{num::NonZeroU32, time::Duration};
use tokio::time::Instant;

#[derive(Default)]
pub(super) struct Watchdog {
    attempts: u32,
    retry_at: Option<Instant>,
    healthy_since: Option<Instant>,
    probe_at: Option<Instant>,
    paused_at: Option<Instant>,
    burst: Option<(Instant, Instant)>,
}

impl Watchdog {
    pub(super) fn reset(&mut self) {
        *self = Self {
            paused_at: self.paused_at,
            ..Self::default()
        };
    }

    pub(super) fn started(&mut self) {
        self.retry_at = None;
        self.healthy_since = Some(Instant::now());
        self.schedule_probe();
        self.burst = None;
    }

    fn schedule_probe(&mut self) {
        self.probe_at = (self.attempts > 0).then(|| Instant::now() + Duration::from_secs(10));
    }

    pub(super) fn probe_due(&self) -> bool {
        self.probe_at.is_some_and(|due| due <= Instant::now())
    }

    pub(super) fn health_sample(&mut self, now: Instant, healthy: bool) {
        if !healthy {
            self.healthy_since = None;
        } else if now.saturating_duration_since(*self.healthy_since.get_or_insert(now))
            >= Duration::from_secs(60)
        {
            self.attempts = 0;
        }
        self.schedule_probe();
    }

    pub(super) fn retry(&mut self) -> State {
        self.healthy_since = None;
        self.probe_at = None;
        self.burst = None;
        if self.attempts >= 5 {
            self.retry_at = None;
            return State::Failed {
                reason: Failure::CrashLoop,
            };
        }
        let base = 1000_u32 << self.attempts;
        let jitter = getrandom::u32().unwrap_or_default() % (base / 5 + 1);
        let retry_after_ms = base - base / 10 + jitter;
        self.attempts += 1;
        self.retry_at = Some(Instant::now() + Duration::from_millis(retry_after_ms.into()));
        State::Backoff {
            attempt: NonZeroU32::new(self.attempts).unwrap_or(NonZeroU32::MIN),
            retry_after_ms,
        }
    }

    pub(super) fn take_retry(&mut self) -> bool {
        !self.suspended()
            && self
                .retry_at
                .take_if(|deadline| *deadline <= Instant::now())
                .is_some()
    }

    pub(super) fn suspended(&self) -> bool {
        self.paused_at.is_some()
    }

    pub(super) fn on_suspend(&mut self) {
        self.paused_at.get_or_insert_with(Instant::now);
        self.burst = None;
    }

    pub(super) fn on_resume(&mut self) {
        if let Some(start) = self.paused_at.take() {
            let pause = start.elapsed();
            for due in [
                &mut self.retry_at,
                &mut self.healthy_since,
                &mut self.probe_at,
            ]
            .into_iter()
            .flatten()
            {
                *due += pause;
            }
        }
        self.debounce();
    }

    pub(super) fn debounce(&mut self) {
        if self.suspended() {
            return;
        }
        let now = Instant::now();
        let first = self.burst.map_or(now, |(start, _)| start);
        self.burst = Some((
            first,
            (now + Duration::from_secs(2)).min(first + Duration::from_secs(10)),
        ));
    }

    pub(super) fn recovery_due(&mut self) {
        if let Some((_, due)) = &mut self.burst {
            *due = Instant::now();
        }
    }

    pub(super) fn take_recovery(&mut self) -> bool {
        !self.suspended()
            && self
                .burst
                .take_if(|(_, due)| *due <= Instant::now())
                .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn pause_preserves_the_remaining_backoff_and_stop_cancels_it() {
        let mut w = Watchdog::default();
        let State::Backoff { retry_after_ms, .. } = w.retry() else {
            panic!("expected retry")
        };
        tokio::time::advance(Duration::from_millis(400)).await;
        w.on_suspend();
        tokio::time::advance(Duration::from_secs(100)).await;
        assert!(!w.take_retry());
        w.on_resume();
        assert!(!w.take_retry());
        tokio::time::advance(Duration::from_millis(u64::from(retry_after_ms) - 400)).await;
        assert!(w.take_retry());
        assert!(!w.take_retry());
        w.retry();
        w.reset();
        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(!w.take_retry());
        assert!(!w.take_recovery());
    }

    #[test]
    fn jitter_backoff_exhaustion_and_reset() {
        let mut w = Watchdog::default();
        for (n, base) in (1..=5).zip([1000, 2000, 4000, 8000, 16000]) {
            let State::Backoff {
                attempt,
                retry_after_ms,
            } = w.retry()
            else {
                panic!("expected retry")
            };
            assert_eq!(attempt.get(), n);
            assert!((base * 9 / 10..=base * 11 / 10).contains(&retry_after_ms));
            w.started();
            w.health_sample(Instant::now() + Duration::from_secs(59), true);
        }
        assert_eq!(
            w.retry(),
            State::Failed {
                reason: Failure::CrashLoop
            }
        );
        w.reset();
        w.retry();
        w.started();
        w.health_sample(Instant::now() + Duration::from_secs(60), false);
        assert_eq!(w.attempts, 1);
        let now = Instant::now();
        w.health_sample(now, true);
        w.health_sample(now + Duration::from_secs(60), true);
        assert_eq!(w.attempts, 0);
        w.on_suspend();
        w.debounce();
        assert!(!w.take_recovery());
        w.on_resume();
        w.recovery_due();
        assert!(w.take_recovery());
        assert!(!w.take_recovery());
    }
}
