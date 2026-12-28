/// A refresh deadline computed entirely from caller-supplied UTC timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionSchedule {
    next_due_unix_ms: u64,
}

impl SubscriptionSchedule {
    pub const MIN_INTERVAL_MINUTES: u64 = 15;

    /// Intervals below the floor are clamped. Unrepresentable deadlines
    /// saturate at the last timestamp instead of becoming immediately due.
    #[must_use]
    pub fn new(last_refresh_unix_ms: u64, interval_minutes: u64) -> Self {
        let delay = interval_minutes
            .max(Self::MIN_INTERVAL_MINUTES)
            .saturating_mul(60_000);
        Self {
            next_due_unix_ms: last_refresh_unix_ms.saturating_add(delay),
        }
    }

    #[must_use]
    pub fn next_due_unix_ms(self) -> u64 {
        self.next_due_unix_ms
    }

    #[must_use]
    pub fn is_due(self, now_unix_ms: u64) -> bool {
        now_unix_ms >= self.next_due_unix_ms
    }
}

#[test]
fn deadline_is_inclusive_and_never_wraps() {
    let schedule = SubscriptionSchedule::new(123, 0);
    assert_eq!(schedule.next_due_unix_ms(), 900_123);
    assert!(!schedule.is_due(900_122));
    assert!(schedule.is_due(900_123));
    assert_eq!(
        SubscriptionSchedule::new(1, 60).next_due_unix_ms(),
        3_600_001
    );
    for schedule in [
        SubscriptionSchedule::new(1, u64::MAX),
        SubscriptionSchedule::new(u64::MAX - 1, 15),
    ] {
        assert_eq!(schedule.next_due_unix_ms(), u64::MAX);
        assert!(!schedule.is_due(u64::MAX - 1));
    }
}
