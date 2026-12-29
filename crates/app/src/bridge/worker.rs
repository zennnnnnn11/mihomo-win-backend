//! The request loop owns both deadlines. Neither clock has a producer task
//! that can queue stale work while a foreground command is in progress.
use super::{Background, Command, Event, Outcome, Session, Snapshot, UpdateProgress};

use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::{Instant, sleep_until};

const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);
const RETRY_MS: u64 = 15 * 60 * 1000;

pub(super) fn unix_ms() -> u64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Default)]
pub(super) struct Schedule {
    pub(super) next: Option<u64>,
    retry: Option<(u64, u64)>,
}
impl Schedule {
    pub(super) fn plan(&mut self, deadlines: impl Iterator<Item = u64>) {
        self.next = deadlines
            .map(|due| {
                // A failed fetch retains its old last-success timestamp. Only
                // defer deadlines covered by that batch, never later sources.
                match self.retry {
                    Some((through, retry)) if due <= through => retry,
                    _ => due,
                }
            })
            .min();
        if self.next.is_none() {
            self.retry = None;
        }
    }

    pub(super) fn retry(&mut self, through: u64) {
        self.retry = Some((through, unix_ms().saturating_add(RETRY_MS)));
    }

    pub(super) fn unavailable(&mut self) {
        self.next = Some(unix_ms().saturating_add(RETRY_MS));
    }
}

pub(super) type Progress = Result<Option<UpdateProgress>, &'static str>;

pub(super) trait Service {
    async fn execute(&mut self, command: Command) -> Outcome;
    async fn snapshot(&mut self) -> Snapshot;
    fn catalogues(&self) -> Option<super::Catalogues> {
        None
    }
    async fn changed(&mut self);
    async fn progress(&mut self) -> Progress;
    fn next_due(&self) -> Option<u64> {
        None
    }
}

pub(super) fn next_check(progress: Option<&UpdateProgress>) -> Option<Instant> {
    super::updating(progress).then(|| Instant::now() + PROGRESS_INTERVAL)
}

async fn wait(deadline: Option<Instant>) {
    match deadline {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await,
    }
}

struct Updates {
    last: Option<UpdateProgress>,
    check: Option<Instant>,
}

impl Updates {
    async fn publish(service: &mut impl Service, session: &Session) -> Self {
        let snapshot = service.snapshot().await;
        let last = snapshot.update.clone();
        session.publish(snapshot);
        Self {
            check: next_check(last.as_ref()),
            last,
        }
    }

    fn receive(&mut self, result: Progress, session: &Session, automatic: bool) {
        match result {
            Ok(value) => {
                self.check = next_check(value.as_ref());
                if !automatic || self.last != value {
                    self.last.clone_from(&value);
                    session.send(Event::Progress(value));
                }
                if !automatic {
                    session.send(Event::Done(Ok("进度已刷新")));
                }
            }
            Err(error) => {
                // A transport failure isn't an update stage. Back off only
                // while the last confirmed job is still in progress.
                self.check = self.check.map(|_| Instant::now() + Duration::from_secs(5));
                if !automatic {
                    session.send(Event::Done(Err(error)));
                }
            }
        }
    }
}

pub(super) async fn serve(service: &mut impl Service, session: &mut Session) {
    let mut updates = Updates::publish(service, session).await;
    loop {
        let inspect = *session.inspect.borrow_and_update();
        let due = service.next_due().and_then(|ms| {
            Instant::now().checked_add(Duration::from_millis(ms.saturating_sub(unix_ms())))
        });
        let (command, poll) = tokio::select! {
            biased;
            request = session.requests.recv() => {
                let Some(Some(command)) = request else { break };
                (command, false)
            }
            change = session.inspect.changed() => {
                if change.is_err() { break; }
                continue;
            }
            () = service.changed() => (Command::Observe, false),
            () = wait(due) => (Command::RefreshDue, false),
            () = wait(updates.check), if inspect => (Command::RefreshUpdateStatus, true),
        };
        if matches!(command, Command::Inspect(_)) {
            // The drawer owns a typed one-shot. No global pending action,
            // snapshot reload, completion banner or retained document.
            let _ = service.execute(command).await;
            continue;
        }
        if matches!(command, Command::RefreshUpdateStatus) {
            let result = tokio::select! {
                biased;
                _ = session.inspect.changed(), if poll => continue,
                result = service.progress() => result,
            };
            updates.receive(result, session, poll);
            continue;
        }
        if matches!(command, Command::Observe) {
            updates = Updates::publish(service, session).await;
            continue;
        }
        if matches!(command, Command::StopCore | Command::RestartCore) {
            session.running(false);
            tokio::task::yield_now().await;
        }
        let incremental = controller_only(&command);
        let save = matches!(command, Command::Save(_));
        let closed = match &command {
            Command::CloseConnection(id) => Some(Some(*id)),
            Command::CloseAllConnections => Some(None),
            _ => None,
        };
        let collect = matches!(command, Command::Collect);
        let automatic = matches!(
            command,
            Command::LoadRules | Command::RefreshDue | Command::LoadProviders(_)
        );
        let result = if matches!(command, Command::RefreshDue) {
            session.send(Event::Background(Background::RefreshDue));
            let outcome = tokio::select! {
                biased;
                _ = &mut session.shutdown => continue,
                result = service.execute(command) => result,
            };
            session.send(Event::Background(Background::Idle));
            outcome
        } else {
            service.execute(command).await
        };
        if collect && result.is_ok() {
            session.samples.send_if_modified(super::Metrics::collected);
        }
        if result.is_ok()
            && let Some(id) = closed
        {
            session.samples.send_modify(|data| data.closed(id));
        }
        if save {
            session.send(Event::Saved(result));
            continue;
        }
        // Preserve the progress deadline across controller operations.
        // On failure, refresh everything in case the core disconnected.
        if incremental
            && result.is_ok()
            && let Some(data) = service.catalogues()
        {
            if closed.is_none() {
                session.send(Event::Catalogues(data));
            }
        } else {
            updates = Updates::publish(service, session).await;
        }
        // Background updates must never acknowledge an unrelated pending write.
        if automatic {
            if let Err(error) = result {
                session.send(Event::Warning(error));
            }
        } else {
            session.send(Event::Done(result));
        }
    }
}

fn controller_only(command: &Command) -> bool {
    matches!(
        command,
        Command::Nodes(_)
            | Command::LoadRules
            | Command::RefreshRules
            | Command::SetRulesDisabled { .. }
            | Command::LoadProviders(_)
            | Command::Maintain(..)
            | Command::CloseConnection(_)
            | Command::CloseAllConnections
    )
}
