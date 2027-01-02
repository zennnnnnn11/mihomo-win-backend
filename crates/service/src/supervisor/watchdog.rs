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
    pub budget: Budget,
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
            budget: Budget::default(),
            due: now + Duration::from_millis(delay_ms.into()),
        })
    }
}

const QUIET: Duration = Duration::from_secs(2);
const COOLDOWN: Duration = Duration::from_secs(120);
const WINDOW: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecoveryOutcome {
    Healthy,
    WaitOffline,
    Suppressed,
    Reload,
    Restart { fast_track: bool },
}

impl From<super::tun::TunHealth> for RecoveryOutcome {
    fn from(health: super::tun::TunHealth) -> Self {
        use super::tun::TunHealth;
        match health {
            TunHealth::NotApplicable | TunHealth::Healthy { .. } => Self::Healthy,
            TunHealth::WaitingOffline | TunHealth::Settling => Self::WaitOffline,
            TunHealth::Suppressed => Self::Suppressed,
            TunHealth::SoftStale => Self::Reload,
            TunHealth::StructuralBroken { fast_track } => Self::Restart { fast_track },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Intervention {
    None,
    Reload,
    Restart,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Episode {
    #[default]
    Fresh,
    Reloaded,
    Rebuilt,
    Degraded,
}

/// A reconstruction at B after A bars the next one until max(B+120, A+600).
/// This is a sliding limit. No timer fires merely because the limit expires.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Budget {
    episode: Episode,
    // Latest reconstruction and earliest permitted intervention.
    history: Option<(Instant, Instant)>,
}

impl Budget {
    pub(super) fn blocked(self, now: Instant) -> bool {
        self.history.is_some_and(|(_, until)| now < until)
    }

    pub(super) fn rebuilt(&mut self, now: Instant) {
        let mut until = now + COOLDOWN;
        if let Some((last, _)) = self.history {
            until = until.max(last + WINDOW);
        }
        self.history = Some((now, until));
        self.episode = Episode::Rebuilt;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Follow {
    Confirm,
    Verify,
    Offline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Burst { first: Instant, due: Instant },
    Follow(Follow, Instant),
}

impl Pending {
    fn due(self) -> Instant {
        match self {
            Self::Burst { due, .. } | Self::Follow(_, due) => due,
        }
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
    pending: Option<Pending>,
    pub budget: Budget,
}

impl Watchdog {
    pub(super) fn started(attempt: Option<Attempt>, now: Instant, budget: Budget) -> Self {
        let mut watch = Self {
            probation: attempt.map(|attempt| Probation {
                attempt,
                probe_at: now + PROBE,
                healthy_since: Some(now),
            }),
            pending: None,
            budget,
        };
        if budget.episode == Episode::Rebuilt {
            watch.verify(now);
        }
        watch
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
        self.pending = None;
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
        let first = match self.pending {
            Some(Pending::Burst { first, .. }) => first,
            // Child-generated notifications cannot advance or postpone confirmation.
            Some(Pending::Follow(Follow::Verify | Follow::Confirm, _)) => return,
            Some(Pending::Follow(Follow::Offline, _)) | None => now,
        };
        self.pending = Some(Pending::Burst {
            first,
            due: (now + QUIET).min(first + Duration::from_secs(10)),
        });
    }

    pub(super) fn recovery_due(&mut self, now: Instant) {
        if let Some(Pending::Burst { due, .. }) = &mut self.pending {
            *due = now;
        }
    }

    pub(super) fn inspection_due(&self, now: Instant) -> bool {
        self.pending.is_some_and(|pending| pending.due() <= now)
    }

    pub(super) fn reset_recovery(&mut self) {
        self.pending = None;
        self.budget = Budget::default();
    }

    pub(super) fn verify(&mut self, now: Instant) {
        self.pending = Some(Pending::Follow(Follow::Verify, now + QUIET));
    }

    pub(super) fn recover(&mut self, now: Instant, outcome: RecoveryOutcome) -> Intervention {
        let pending = self.pending.take();
        // Consume the post-launch check even when the network went offline or
        // another adapter took over. A later wake must not be mistaken for it.
        let verifying = self.budget.episode == Episode::Rebuilt;
        if verifying {
            self.budget.episode = Episode::Degraded;
        }
        match outcome {
            RecoveryOutcome::Healthy => {
                self.budget.episode = Episode::Fresh;
                Intervention::None
            }
            RecoveryOutcome::Suppressed => Intervention::None,
            RecoveryOutcome::WaitOffline => {
                if !matches!(pending, Some(Pending::Follow(Follow::Offline, _))) {
                    self.pending = Some(Pending::Follow(Follow::Offline, now + PROBE));
                }
                Intervention::None
            }
            RecoveryOutcome::Reload | RecoveryOutcome::Restart { .. } => {
                // A failed reload may require a mandatory rollback restart, so
                // admit it only when the reconstruction slot is also available.
                if verifying || self.budget.blocked(now) {
                    return Intervention::None;
                }
                if self.budget.episode == Episode::Degraded {
                    self.budget.episode = Episode::Fresh;
                }
                if outcome == RecoveryOutcome::Reload {
                    if self.budget.episode == Episode::Reloaded {
                        return Intervention::None;
                    }
                    self.budget.episode = Episode::Reloaded;
                    return Intervention::Reload;
                }
                if matches!(outcome, RecoveryOutcome::Restart { fast_track: false })
                    && !matches!(pending, Some(Pending::Follow(Follow::Confirm, _)))
                {
                    self.pending = Some(Pending::Follow(Follow::Confirm, now + QUIET));
                    return Intervention::None;
                }
                self.budget.rebuilt(now);
                Intervention::Restart
            }
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) struct BudgetRegion {
    episode: Episode,
    blocked: bool,
    recent: bool,
}

#[cfg(test)]
impl Budget {
    pub(super) fn check_charge(self, previous: Self, now: Instant) {
        assert!(!previous.blocked(now));
        assert_ne!(previous.episode, Episode::Rebuilt);
        assert_eq!(self.episode, Episode::Rebuilt);
        assert!(self.history.is_some_and(|(latest, until)| {
            latest == now
                && until >= now + COOLDOWN
                && previous
                    .history
                    .is_none_or(|(prior, _)| until >= prior + WINDOW)
        }));
    }

    pub(super) fn region(self, now: Instant) -> BudgetRegion {
        BudgetRegion {
            episode: self.episode,
            blocked: self.blocked(now),
            recent: self.history.is_some_and(|(last, _)| now < last + WINDOW),
        }
    }

    // Only two successive boundaries can affect future admissions. Translate the
    // actual timestamps back to the model origin, keeping their relative order.
    pub(super) fn advance(&mut self, now: Instant) -> bool {
        let Some((last, until)) = self.history else {
            return false;
        };
        let next = if now < until { until } else { last + WINDOW };
        if next <= now {
            return false;
        }
        let delta = next - now;
        self.history = Some((last - delta, until - delta));
        true
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) struct Region {
    pub healthy: bool,
    pub due: Option<bool>,
    follow: Option<Follow>,
    budget: BudgetRegion,
}

#[cfg(test)]
impl Region {
    pub(super) fn confirming(self) -> bool {
        self.follow == Some(Follow::Confirm)
    }

    pub(super) fn post_restart(self) -> bool {
        self.budget.episode == Episode::Rebuilt
    }

    pub(super) fn reloaded(self) -> bool {
        self.budget.episode == Episode::Reloaded
    }
}

#[cfg(test)]
impl Watchdog {
    // A restart can enter five crash retries (ranks 6..2) before verification (1).
    // The extra step in each earlier episode is the first non-fast strike.
    pub(super) fn remaining(&self) -> u32 {
        let Some(pending) = self.pending else {
            return 0;
        };
        let confirm = u32::from(matches!(pending, Pending::Follow(Follow::Confirm, _)));
        match self.budget.episode {
            Episode::Fresh | Episode::Degraded => 10 - confirm,
            Episode::Reloaded => 8 - confirm,
            Episode::Rebuilt => 1,
        }
    }

    pub(super) fn probe_now(&mut self, now: Instant) {
        if let Some(p) = &mut self.probation {
            p.probe_at = now;
            p.healthy_since = p.healthy_since.map(|_| now - PROBE);
        }
    }

    pub(super) fn region(&self, now: Instant) -> Region {
        Region {
            healthy: self
                .probation
                .as_ref()
                .is_some_and(|p| p.healthy_since.is_some()),
            due: self.pending.map(|pending| pending.due() <= now),
            follow: match self.pending {
                Some(Pending::Follow(kind, _)) => Some(kind),
                Some(Pending::Burst { .. }) | None => None,
            },
            budget: self.budget.region(now),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAST: RecoveryOutcome = RecoveryOutcome::Restart { fast_track: true };
    const SLOW: RecoveryOutcome = RecoveryOutcome::Restart { fast_track: false };

    #[test]
    fn health_verdicts_have_explicit_recovery_actions() {
        use crate::supervisor::tun::TunHealth;

        for (health, outcome) in [
            (TunHealth::NotApplicable, RecoveryOutcome::Healthy),
            (TunHealth::Healthy { luid: 1 }, RecoveryOutcome::Healthy),
            (TunHealth::Settling, RecoveryOutcome::WaitOffline),
            (TunHealth::WaitingOffline, RecoveryOutcome::WaitOffline),
            (TunHealth::Suppressed, RecoveryOutcome::Suppressed),
            (TunHealth::SoftStale, RecoveryOutcome::Reload),
            (TunHealth::StructuralBroken { fast_track: true }, FAST),
            (TunHealth::StructuralBroken { fast_track: false }, SLOW),
        ] {
            assert_eq!(RecoveryOutcome::from(health), outcome);
        }
    }

    #[test]
    fn two_strikes_must_be_consecutive_and_separated_by_quiet_time() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut watch = Watchdog::default();
        watch.debounce(start);
        assert!(watch.inspection_due(at(2)));
        assert_eq!(watch.recover(at(2), SLOW), Intervention::None);
        watch.recovery_due(at(2));
        watch.debounce(at(3));
        assert!(!watch.inspection_due(at(3)));
        assert!(watch.inspection_due(at(4)));
        assert_eq!(
            watch.recover(at(4), RecoveryOutcome::Healthy),
            Intervention::None
        );
        watch.debounce(at(5));
        assert_eq!(watch.recover(at(7), SLOW), Intervention::None);
        watch.suspend();
        assert!(!watch.inspection_due(at(20)));
        watch.resume(Duration::from_secs(13));
        watch.debounce(at(20));
        assert_eq!(watch.recover(at(22), SLOW), Intervention::None);
        assert!(watch.inspection_due(at(24)));
        assert_eq!(watch.recover(at(24), SLOW), Intervention::Restart);
    }

    #[test]
    fn offline_recheck_is_bounded_and_preemptible() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut watch = Watchdog::default();
        let offline = RecoveryOutcome::WaitOffline;
        watch.debounce(start);
        assert_eq!(watch.recover(at(2), offline), Intervention::None);
        assert!(!watch.inspection_due(at(11)));
        assert!(watch.inspection_due(at(12)));
        assert_eq!(watch.recover(at(12), offline), Intervention::None);
        assert!(!watch.inspection_due(at(100)));
        watch.debounce(at(101));
        assert_eq!(watch.recover(at(103), offline), Intervention::None);
        watch.debounce(at(104));
        assert!(watch.inspection_due(at(106)));
        assert_eq!(
            watch.recover(at(106), RecoveryOutcome::Suppressed),
            Intervention::None
        );
        assert!(!watch.inspection_due(at(114)));
    }

    #[test]
    fn reload_once_then_rebuild_once_despite_child_notifications() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut watch = Watchdog::default();
        watch.debounce(start);
        assert_eq!(
            watch.recover(at(2), RecoveryOutcome::Reload),
            Intervention::Reload
        );
        watch.verify(at(3));
        watch.recovery_due(at(3));
        watch.debounce(at(4));
        assert!(!watch.inspection_due(at(4)));
        assert!(watch.inspection_due(at(5)));
        assert_eq!(
            watch.recover(at(5), RecoveryOutcome::Reload),
            Intervention::None
        );
        watch.debounce(at(6));
        assert_eq!(watch.recover(at(8), FAST), Intervention::Restart);
        let mut child = Watchdog::started(None, at(10), watch.budget);
        child.debounce(at(11));
        assert!(child.inspection_due(at(12)));
        assert_eq!(child.recover(at(12), FAST), Intervention::None);
        assert_eq!(child.budget.episode, Episode::Degraded);
        for second in 13..126 {
            child.debounce(at(second));
            child.recovery_due(at(second));
            assert_eq!(child.recover(at(second), FAST), Intervention::None);
        }
        assert!(!child.inspection_due(at(128)));
        child.debounce(at(126));
        assert_eq!(child.recover(at(128), FAST), Intervention::Restart);
    }

    #[test]
    fn sliding_window_survives_healthy_episodes_and_expires_at_exact_edges() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut watch = Watchdog::default();
        for (second, allowed) in [
            (2, true),
            (121, false),
            (122, true),
            (242, false),
            (601, false),
            (602, true),
            (721, false),
            (722, true),
            (1201, false),
            (1202, true),
        ] {
            watch.debounce(at(second));
            watch.recovery_due(at(second));
            let decision = watch.recover(at(second), FAST);
            if allowed {
                assert_eq!(decision, Intervention::Restart);
                watch = Watchdog::started(None, at(second), watch.budget);
                assert_eq!(
                    watch.recover(at(second + 2), RecoveryOutcome::Healthy),
                    Intervention::None
                );
            } else {
                assert_eq!(decision, Intervention::None);
            }
        }
        watch.reset_recovery();
        assert_eq!(watch, Watchdog::default());
    }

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
        let attempt = Retry::next(None, start, 0).map(|retry| retry.attempt);
        let mut w = Watchdog::started(attempt, start, Budget::default());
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
            assert!(!w.inspection_due(at(second)));
        }
        assert!(w.inspection_due(at(10)));
        assert_eq!(
            w.recover(at(10), RecoveryOutcome::Healthy),
            Intervention::None
        );
        assert!(!w.inspection_due(at(10)));
        w.debounce(at(11));
        assert!(!w.inspection_due(at(12)));
        assert!(w.inspection_due(at(13)));
        w.debounce(at(14));
        w.suspend();
        assert!(!w.inspection_due(at(20)));
    }
}
