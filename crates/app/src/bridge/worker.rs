//! The request loop owns both deadlines. Neither clock has a producer task
//! that can queue stale work while a foreground command is in progress.
use super::{
    Background, Command, CommandError, CommandResult, Event, Request, Session, Snapshot,
    UpdateProgress,
};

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
    async fn execute(&mut self, command: Command) -> CommandResult;
    async fn snapshot(&mut self) -> Snapshot;
    fn catalogues(&self) -> Option<super::Catalogues> {
        None
    }
    async fn changed(&mut self) -> Command {
        std::future::pending().await
    }
    fn refreshing(&self) -> bool {
        false
    }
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

fn permitted(command: &Command, caps: Option<&mihomo_backend::Capabilities>) -> bool {
    match command {
        Command::TriggerUpdate(asset) => caps.is_some_and(|c| c.assets.contains(asset)),
        Command::RefreshUpdateStatus => caps.is_some_and(|c| !c.assets.is_empty()),
        Command::ListUwpLoopback | Command::SetUwpLoopback(..) => {
            caps.is_some_and(|c| c.allow_uwp_loopback)
        }
        Command::ApplyFirewall | Command::RemoveFirewall => caps.is_some_and(|c| c.allow_firewall),
        _ => true,
    }
}

struct Updates {
    capabilities: Option<std::sync::Arc<mihomo_backend::Capabilities>>,
    last: Option<UpdateProgress>,
    check: Option<Instant>,
}

impl Updates {
    async fn publish(service: &mut impl Service, session: &Session) -> Self {
        let snapshot = service.snapshot().await;
        let updates = Self::from_snapshot(&snapshot);
        session.publish(snapshot);
        updates
    }

    fn from_snapshot(snapshot: &Snapshot) -> Self {
        let last = snapshot
            .update
            .as_ref()
            .filter(|_| snapshot.has_catalog())
            .cloned();
        Self {
            capabilities: snapshot.capabilities.clone(),
            check: next_check(last.as_ref()),
            last,
        }
    }

    async fn refresh(&mut self, service: &mut impl Service, session: &mut Session, poll: bool) {
        let result = tokio::select! {
            biased;
            _ = session.inspect.changed(), if poll => return,
            result = service.progress() => result,
        };
        self.receive(result, session, poll);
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
                    session.send(Event::Done(Err(error.into())));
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
            request = session.requests.recv() => match request {
                Some(Request::Run(command)) => (command, false),
                Some(Request::Exit) | None => break,
                Some(Request::StopAndExit) => {
                    session.running(false);
                    tokio::task::yield_now().await;
                    let result = service.execute(Command::StopCore).await
                        .map(|_| ()).map_err(CommandError::message);
                    if result.is_err() {
                        updates = Updates::publish(service, session).await;
                    }
                    // Earlier foreground replies and any refreshed snapshot
                    // reach the desktop before it can reopen command admission.
                    session.send(Event::StopReply(result));
                    if result.is_ok() { break; }
                    continue;
                }
            },
            change = session.inspect.changed() => {
                if change.is_err() { break; }
                continue;
            }
            command = service.changed() => (command, false),
            () = wait(due), if !service.refreshing() => {
                session.send(Event::Background(Background::RefreshDue));
                (Command::RefreshDue, false)
            },
            () = wait(updates.check), if inspect => (Command::RefreshUpdateStatus, true),
        };
        if !permitted(&command, updates.capabilities.as_deref()) {
            session.send(Event::Done(Err(
                "当前服务策略未提供此操作，请刷新状态或核对资产名称".into(),
            )));
            continue;
        }
        match command {
            Command::Inspect(_) => {
                // The drawer owns its one-shot, with no global completion.
                let _ = service.execute(command).await;
            }
            Command::Save(_) => session.send(Event::Saved(
                service
                    .execute(command)
                    .await
                    .map_err(CommandError::message),
            )),
            Command::RefreshUpdateStatus => updates.refresh(service, session, poll).await,
            Command::Observe => updates = Updates::publish(service, session).await,
            _ => updates.dispatch(service, session, command).await,
        }
    }
}

// Decide what to publish before moving the command into the service.
// Background loads must never acknowledge a pending foreground action.
enum Effect {
    Snapshot,
    Catalogues,
    Load,
    Due,
    Collected,
    Closed(std::collections::HashSet<super::ConnectionId>),
}

impl Updates {
    async fn dispatch(
        &mut self,
        service: &mut impl Service,
        session: &mut Session,
        command: Command,
    ) {
        let effect = match &command {
            Command::RefreshDue => Effect::Due,
            Command::Collect => Effect::Collected,
            Command::CloseConnection(id) => Effect::Closed([*id].into()),
            Command::CloseConnections(ids) => Effect::Closed(ids.iter().copied().collect()),
            // Connections arriving after dispatch can outlive the global DELETE.
            Command::CloseAllConnections => Effect::Closed(
                session
                    .samples
                    .borrow()
                    .active()
                    .iter()
                    .map(|f| f.id)
                    .collect(),
            ),
            Command::LoadRules | Command::LoadProviders(_) => Effect::Load,
            Command::Nodes(_)
            | Command::RefreshRules
            | Command::SetRulesDisabled { .. }
            | Command::Maintain(..) => Effect::Catalogues,
            Command::StopCore | Command::RestartCore => {
                session.running(false);
                tokio::task::yield_now().await;
                Effect::Snapshot
            }
            _ => Effect::Snapshot,
        };
        let result = service.execute(command).await;
        if matches!(effect, Effect::Due) {
            if service.refreshing() {
                return;
            }
            session.send(Event::Background(Background::Idle));
        }

        // Successful incremental operations preserve the progress deadline.
        // Refresh everything after a failure in case the core disconnected.
        match effect {
            Effect::Closed(ref ids) if result.is_ok() => {
                session
                    .samples
                    .send_if_modified(|data| data.retire(ids, unix_ms()));
            }
            Effect::Load | Effect::Catalogues
                if result.is_ok()
                    && let Some(data) = service.catalogues() =>
            {
                session.send(Event::Catalogues(data));
            }
            _ => {
                if matches!(effect, Effect::Collected) && result.is_ok() {
                    session.samples.send_if_modified(super::Metrics::collected);
                }
                *self = Self::publish(service, session).await;
            }
        }
        if matches!(effect, Effect::Load | Effect::Due) {
            if let Err(error) = result {
                session.send(Event::Warning(error.message()));
            }
        } else {
            session.send(Event::Done(result));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mihomo_backend::{Capabilities, update::Asset};

    #[test]
    fn empty_unknown_and_scoped_catalogs_are_distinct() {
        let mut snapshot = Snapshot::empty(super::super::State::Running);
        snapshot.update = Some(UpdateProgress {
            asset: Asset::Core,
            stage: mihomo_backend::update::UpdateStage::Downloading {
                received_bytes: 1,
                total_bytes: std::num::NonZeroU64::new(2).unwrap(),
            },
        });
        assert!(!snapshot.has_catalog());
        assert!(snapshot.capabilities.is_none());
        assert!(Updates::from_snapshot(&snapshot).check.is_none());
        let mut caps = Capabilities::default();
        snapshot.capabilities = Some(caps.clone().into());
        assert!(!snapshot.has_catalog());
        assert!(!snapshot.updating());
        assert!(Updates::from_snapshot(&snapshot).check.is_none());
        for command in [
            Command::ApplyFirewall,
            Command::ListUwpLoopback,
            Command::RefreshUpdateStatus,
            Command::TriggerUpdate(Asset::Core),
        ] {
            assert!(!permitted(&command, None));
            assert!(!permitted(&command, Some(&caps)));
        }
        let asset = Asset::Mrs {
            key: "geo-cn".parse().unwrap(),
        };
        caps.assets.push(asset.clone());
        caps.allow_firewall = true;
        snapshot.capabilities = Some(caps.clone().into());
        assert!(snapshot.has_catalog());
        assert!(permitted(&Command::TriggerUpdate(asset), Some(&caps)));
        assert!(permitted(&Command::RefreshUpdateStatus, Some(&caps)));
        assert!(!permitted(
            &Command::TriggerUpdate(Asset::Core),
            Some(&caps)
        ));
        assert!(permitted(&Command::ApplyFirewall, Some(&caps)));
        assert!(!permitted(&Command::ListUwpLoopback, Some(&caps)));
    }
}
