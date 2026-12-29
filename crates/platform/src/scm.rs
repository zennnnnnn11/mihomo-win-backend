//! Bounded shutdown shared by manual and packaged maintenance.

use std::{
    io, thread,
    time::{Duration, Instant},
};
use windows_service::service::{
    Service, ServiceAction, ServiceActionType, ServiceFailureActions, ServiceFailureResetPeriod,
    ServiceState,
};

/// Shared crash recovery schedule for the manual and MSI installation paths.
#[must_use]
pub fn recovery() -> ServiceFailureActions {
    ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_hours(24)),
        reboot_msg: None,
        command: None,
        actions: Some(
            [5, 15, 60]
                .map(|s| ServiceAction {
                    action_type: ServiceActionType::Restart,
                    delay: Duration::from_secs(s),
                })
                .into(),
        ),
    }
}

const LIMIT: Duration = Duration::from_secs(120);

#[derive(Default)]
struct Progress {
    last: Option<(ServiceState, u32)>,
    deadline: Duration,
}

impl Progress {
    fn delay(
        &mut self,
        elapsed: Duration,
        state: ServiceState,
        checkpoint: u32,
        hint: Duration,
    ) -> Option<Duration> {
        let hint = if hint.is_zero() {
            Duration::from_secs(30)
        } else {
            hint
        };
        if self
            .last
            .is_none_or(|(old, n)| old != state || checkpoint > n)
        {
            self.last = Some((state, checkpoint));
            self.deadline = LIMIT.min(elapsed.saturating_add(hint));
        }
        let remaining = self.deadline.checked_sub(elapsed)?;
        let poll = (hint / 10).clamp(Duration::from_secs(1), Duration::from_secs(10));
        (!remaining.is_zero()).then_some(poll.min(remaining))
    }
}

/// Send STOP at most once and allow progress within a two-minute budget.
///
/// # Errors
/// Propagates SCM failures and times out if checkpoints stall.
pub fn stop_and_wait(service: &Service) -> windows_service::Result<()> {
    let start = Instant::now();
    let mut progress = Progress::default();
    let mut stopping = false;
    loop {
        let status = service.query_status()?;
        match status.current_state {
            ServiceState::Stopped => return Ok(()),
            ServiceState::StopPending => stopping = true,
            state if state != ServiceState::StartPending && !stopping => {
                service.stop()?;
                stopping = true;
                continue;
            }
            _ => {}
        }
        let delay = progress
            .delay(
                start.elapsed(),
                status.current_state,
                status.checkpoint,
                status.wait_hint,
            )
            .ok_or_else(|| windows_service::Error::Winapi(io::ErrorKind::TimedOut.into()))?;
        thread::sleep(delay);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_changes_do_not_extend_a_stalled_checkpoint() {
        let mut wait = Progress::default();
        let delay = |wait: &mut Progress, t, checkpoint, hint| {
            wait.delay(
                Duration::from_secs(t),
                ServiceState::StopPending,
                checkpoint,
                Duration::from_secs(hint),
            )
        };
        assert_eq!(delay(&mut wait, 0, 1, 30), Some(Duration::from_secs(3)));
        assert_eq!(delay(&mut wait, 25, 2, 30), Some(Duration::from_secs(3)));
        assert_eq!(delay(&mut wait, 54, 2, 100), Some(Duration::from_secs(1)));
        assert_eq!(delay(&mut wait, 55, 2, 100), None);
        assert_eq!(delay(&mut wait, 119, 3, 0), Some(Duration::from_secs(1)));
        assert_eq!(delay(&mut wait, 120, 4, 30), None);
    }
}
