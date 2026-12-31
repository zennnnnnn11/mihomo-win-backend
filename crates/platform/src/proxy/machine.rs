//! One linear transaction. Only the shell interprets effects. The journal DTO
//! exists at the serialization boundary, never as the manager's state.
use super::{
    Error, ProxyJournal, ProxyOwnership as Ownership, ProxySettings as Settings, Result,
    Unverified, bypass,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Clear {
    Unowned,
    External,
    Preserved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lease {
    Local,
    HandedOff,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Stage {
    Pending(Option<Unverified>),
    Owned(Lease),
    Restoring(Option<Unverified>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Endpoints {
    previous: Settings,
    intended: Settings,
    replacing: Option<Settings>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Journal {
    endpoints: Endpoints,
    stage: Stage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Machine {
    Clear(Clear),
    Active(Box<Journal>),
    Releasing(Clear),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Enable,
    Replace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Query {
    Snapshot(Clear, Settings),
    Check(Box<Journal>),
    Before(Box<Journal>, Machine),
    Readback(Box<Journal>),
    Inspect(Box<Journal>, bool),
    Recheck(Replay),
    Verify(Replay),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Saved {
    Begin(Machine),
    Commit,
    Reinstate,
    Inspect(bool),
    Recheck(Box<Settings>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Replay {
    journal: Box<Journal>,
    pub current: Settings,
    pub target: Settings,
    outcome: Clear,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Write {
    Commit(Box<Journal>),
    Restore(Replay),
}

#[derive(Debug)]
pub(super) enum Step {
    Done(Machine),
    Failed(Machine, Error),
    // Cleanup must complete even when the caller will receive an error.
    Abort(Error, Box<Step>),
    Query(Query),
    Save(Box<Journal>, Saved),
    Apply(Write),
    Record(Clear),
    Remove(Clear),
}

fn conflict() -> Error {
    Error::Conflict("recover or disable current proxy transaction first")
}

impl Machine {
    pub(super) fn load(record: Option<ProxyJournal>, connection: Option<&str>) -> Result<Self> {
        let Some(record) = record else {
            return Ok(Self::Clear(Clear::Unowned));
        };
        let invalid = Error::Invalid("proxy journal state or connection");
        if record.connection.as_deref() != connection {
            return Err(invalid);
        }
        let stage = match record.state {
            Ownership::Pending => Stage::Pending(record.unverified),
            Ownership::Owned if record.unverified.is_none() => Stage::Owned(Lease::HandedOff),
            Ownership::RestorePending => Stage::Restoring(record.unverified),
            Ownership::Owned | Ownership::Unowned | Ownership::ExternallyChanged => {
                return Err(invalid);
            }
        };
        let endpoints = Endpoints {
            previous: record.previous,
            intended: record.intended,
            replacing: record.replacing,
        };
        Ok(Self::Active(Box::new(Journal { endpoints, stage })))
    }

    pub(super) fn ownership(&self) -> Ownership {
        match self {
            Self::Clear(Clear::Unowned | Clear::Preserved) => Ownership::Unowned,
            Self::Clear(Clear::External) => Ownership::ExternallyChanged,
            Self::Active(j) => j.ownership(),
            Self::Releasing(_) => Ownership::RestorePending,
        }
    }

    pub(super) fn requires_confirmation(&self) -> bool {
        match self {
            Self::Clear(outcome) | Self::Releasing(outcome) => *outcome != Clear::Unowned,
            Self::Active(j) => {
                matches!(&j.stage, Stage::Restoring(Some(Unverified::Mismatch(first)))
                if !j.endpoints.exact(first) && first != &j.endpoints.previous)
            }
        }
    }

    pub(super) fn status(&self, query: Result<Settings>) -> Result<(Settings, Ownership)> {
        let current = query?;
        let ownership = match self {
            Self::Active(j)
                if matches!(j.stage, Stage::Owned(_)) && current != j.endpoints.intended =>
            {
                Ownership::ExternallyChanged
            }
            Self::Active(_) | Self::Clear(_) | Self::Releasing(_) => self.ownership(),
        };
        Ok((current, ownership))
    }

    pub(super) fn local(&self) -> bool {
        matches!(self, Self::Active(j) if j.stage == Stage::Owned(Lease::Local))
    }

    pub(super) fn handoff(&mut self) {
        if let Self::Active(j) = self
            && let Stage::Owned(lease) = &mut j.stage
        {
            *lease = Lease::HandedOff;
        }
    }

    pub(super) fn begin(self, op: Operation, intended: Settings) -> Step {
        let intended = match bypass::for_write(intended) {
            Ok(value) => value,
            Err(error) => return Step::Failed(self, error),
        };
        if let Self::Active(j) = &self
            && matches!(j.stage, Stage::Owned(_))
        {
            if intended == j.endpoints.intended {
                return Step::Query(Query::Check(j.clone()));
            }
            if op == Operation::Replace {
                let endpoints = Endpoints {
                    previous: j.endpoints.previous.clone(),
                    intended,
                    replacing: Some(j.endpoints.intended.clone()),
                };
                return endpoints.begin(self);
            }
        }
        match (op, self) {
            (Operation::Enable, Self::Clear(outcome)) => {
                Step::Query(Query::Snapshot(outcome, intended))
            }
            (Operation::Enable, state) => Step::Failed(state, conflict()),
            (Operation::Replace, state) => {
                Step::Failed(state, Error::Conflict("proxy is not owned"))
            }
        }
    }

    pub(super) fn recover(self) -> Step {
        match self {
            Self::Clear(_) => Step::Done(self),
            Self::Releasing(outcome) => outcome.release(),
            Self::Active(mut j) => {
                let retry = matches!(j.stage, Stage::Restoring(_));
                j.stage = Stage::Restoring(match j.stage {
                    Stage::Pending(marker) | Stage::Restoring(marker) => marker,
                    Stage::Owned(_) => None,
                });
                Step::Save(j, Saved::Inspect(retry))
            }
        }
    }
}

impl Clear {
    fn release(self) -> Step {
        match self {
            Self::Unowned => Step::Remove(self),
            Self::Preserved | Self::External => Step::Record(self),
        }
    }

    pub(super) fn removed(self, success: bool) -> Machine {
        if success {
            Machine::Clear(self)
        } else {
            Machine::Releasing(self)
        }
    }
}

impl Endpoints {
    fn begin(self, before: Machine) -> Step {
        if let Some(raw) = &self.previous.bypass
            && let Err(error) = bypass::normalize_bypass(raw)
        {
            return Step::Failed(before, error);
        }
        let stage = Stage::Pending(Some(Unverified::AwaitingReadback));
        Step::Save(
            Box::new(Journal {
                endpoints: self,
                stage,
            }),
            Saved::Begin(before),
        )
    }

    fn before(&self) -> &Settings {
        self.replacing.as_ref().unwrap_or(&self.previous)
    }

    fn exact(&self, live: &Settings) -> bool {
        *live == self.intended || self.replacing.as_ref() == Some(live)
    }

    // Outside values are never normalized. A mix of the two endpoints
    // alone can also be the result of an interrupted replacement.
    fn target(&self, first: &Settings, mut restore: Settings) -> (Settings, Clear) {
        if self.exact(first) {
            return (restore, Clear::Unowned);
        }
        if self.replacing.is_none() || !between(self.before(), first, &self.intended) {
            if first.flags != self.intended.flags {
                restore.flags = first.flags;
            }
            if first.bypass != self.intended.bypass {
                restore.bypass.clone_from(&first.bypass);
            }
            if first.auto_config_url != self.intended.auto_config_url {
                restore.auto_config_url.clone_from(&first.auto_config_url);
            }
        }
        (restore, Clear::Preserved)
    }
}

impl Journal {
    fn ownership(&self) -> Ownership {
        match self.stage {
            Stage::Pending(_) => Ownership::Pending,
            Stage::Owned(_) => Ownership::Owned,
            Stage::Restoring(_) => Ownership::RestorePending,
        }
    }

    pub(super) fn record(&self, connection: Option<String>) -> ProxyJournal {
        ProxyJournal {
            connection,
            state: self.ownership(),
            previous: self.endpoints.previous.clone(),
            intended: self.endpoints.intended.clone(),
            replacing: self.endpoints.replacing.clone(),
            unverified: match &self.stage {
                Stage::Owned(_) => None,
                Stage::Pending(marker) | Stage::Restoring(marker) => marker.clone(),
            },
        }
    }

    fn inspect(mut self: Box<Self>, current: Settings, retry: bool) -> Step {
        let endpoints = &self.endpoints;
        let restore = bypass::for_write(endpoints.previous.clone());
        let pinned = match &self.stage {
            Stage::Restoring(Some(Unverified::Mismatch(first))) => Some(first),
            Stage::Restoring(None | Some(Unverified::AwaitingReadback))
            | Stage::Pending(_)
            | Stage::Owned(_) => None,
        };
        if current == endpoints.previous
            || retry && restore.as_ref().is_ok_and(|target| target == &current)
        {
            return if pinned
                .is_some_and(|first| first != &endpoints.previous && !endpoints.exact(first))
            {
                Clear::Preserved.release()
            } else {
                Clear::Unowned.release()
            };
        }
        let first = pinned.unwrap_or(&current);
        // Legacy and verified ownership require an exact match. Before
        // verification the server may itself be the option that never took.
        if !endpoints.exact(first) {
            let unverified = matches!(self.stage, Stage::Restoring(Some(_)));
            let same_server =
                endpoints.intended.server.is_some() && first.server == endpoints.intended.server;
            if !unverified
                || !(same_server || between(endpoints.before(), first, &endpoints.intended))
            {
                return Clear::External.release();
            }
        }
        let restore = match restore {
            Ok(value) => value,
            Err(error) => return Step::Failed(Machine::Active(self), error),
        };
        let (target, outcome) = endpoints.target(first, restore);
        if first != &current && (!retry || !between(first, &current, &target)) {
            return Clear::External.release();
        }
        if current == target {
            return outcome.release();
        }
        if pinned.is_none() {
            // Pin the exact source of the undo before submitting any options.
            // A retry may see a subset of the requested changes already applied.
            self.stage = Stage::Restoring(Some(Unverified::Mismatch(current.clone())));
            return Step::Save(self, Saved::Recheck(Box::new(current)));
        }
        Step::Query(Query::Recheck(Replay {
            journal: self,
            current,
            target,
            outcome,
        }))
    }
}

fn between(first: &Settings, live: &Settings, target: &Settings) -> bool {
    (live.flags == first.flags || live.flags == target.flags)
        && (live.server == first.server || live.server == target.server)
        && (live.bypass == first.bypass || live.bypass == target.bypass)
        && (live.auto_config_url == first.auto_config_url
            || live.auto_config_url == target.auto_config_url)
}

impl Saved {
    pub(super) fn complete(self, mut journal: Box<Journal>, result: Result<()>) -> Step {
        match (self, result) {
            (Self::Begin(before), Ok(())) => Step::Query(Query::Before(journal, before)),
            (Self::Begin(before), Err(e)) => Step::Failed(before, e),
            (Self::Commit | Self::Reinstate, Ok(())) => Step::Done(Machine::Active(journal)),
            (Self::Commit, Err(e)) => Machine::Active(journal).abort(e),
            (Self::Reinstate, Err(e)) => {
                journal.stage = Stage::Restoring(None);
                Step::Failed(Machine::Active(journal), e)
            }
            (Self::Inspect(retry), Ok(())) => Step::Query(Query::Inspect(journal, retry)),
            (Self::Recheck(current), Ok(())) => journal.inspect(*current, false),
            (Self::Inspect(_) | Self::Recheck(_), Err(e)) => {
                Step::Failed(Machine::Active(journal), e)
            }
        }
    }
}

impl Machine {
    fn abort(self, error: Error) -> Step {
        Step::Abort(error, Box::new(self.recover()))
    }
}

impl Query {
    pub(super) fn complete(self, result: Result<Settings>) -> Step {
        match self {
            Self::Snapshot(outcome, intended) => {
                let before = Machine::Clear(outcome);
                match result {
                    Ok(previous) => Endpoints {
                        previous,
                        intended,
                        replacing: None,
                    }
                    .begin(before),
                    Err(error) => Step::Failed(before, error),
                }
            }
            Self::Check(j) => match result {
                Ok(current) if current == j.endpoints.intended => Step::Done(Machine::Active(j)),
                Ok(_) => Step::Failed(Machine::Active(j), conflict()),
                Err(e) => Step::Failed(Machine::Active(j), e),
            },
            Self::Before(j, before) => match result {
                Ok(current) if &current == j.endpoints.before() => Step::Apply(Write::Commit(j)),
                Ok(_) => Step::Abort(
                    Error::Conflict("proxy changed before apply"),
                    Box::new(Clear::External.release()),
                ),
                Err(e) => {
                    let cleanup = match before {
                        Machine::Active(old) => Step::Save(old, Saved::Reinstate),
                        Machine::Clear(outcome) | Machine::Releasing(outcome) => {
                            Step::Remove(outcome)
                        }
                    };
                    Step::Abort(e, Box::new(cleanup))
                }
            },
            Self::Readback(mut j) => match result {
                Ok(actual) if actual == j.endpoints.intended => {
                    j.stage = Stage::Owned(Lease::Local);
                    j.endpoints.replacing = None;
                    Step::Save(j, Saved::Commit)
                }
                Ok(actual) => {
                    j.stage = Stage::Pending(Some(Unverified::Mismatch(actual)));
                    Machine::Active(j).abort(Error::Verification("proxy apply"))
                }
                Err(e) => Machine::Active(j).abort(e),
            },
            Self::Inspect(j, retry) => match result {
                Ok(current) => j.inspect(current, retry),
                Err(e) => Step::Failed(Machine::Active(j), e),
            },
            Self::Recheck(replay) => match result {
                Ok(current) if current == replay.current => Step::Apply(Write::Restore(replay)),
                Ok(_) => Step::Failed(
                    Machine::Active(replay.journal),
                    Error::Conflict("proxy changed during rollback"),
                ),
                Err(e) => Step::Failed(Machine::Active(replay.journal), e),
            },
            Self::Verify(replay) => match result {
                Ok(actual) if actual == replay.target => replay.outcome.release(),
                Ok(actual) if between(&replay.current, &actual, &replay.target) => Step::Failed(
                    Machine::Active(replay.journal),
                    Error::Verification("proxy restore"),
                ),
                Ok(_) => Clear::External.release(),
                Err(e) => Step::Failed(Machine::Active(replay.journal), e),
            },
        }
    }
}

impl Write {
    pub(super) fn target(&self) -> &Settings {
        match self {
            Self::Commit(j) => &j.endpoints.intended,
            Self::Restore(replay) => &replay.target,
        }
    }

    pub(super) fn complete(self, result: Result<()>) -> Step {
        match (self, result) {
            (Self::Commit(j), Ok(())) => Step::Query(Query::Readback(j)),
            (Self::Commit(j), Err(e)) => Machine::Active(j).abort(e),
            (Self::Restore(replay), Ok(())) => Step::Query(Query::Verify(replay)),
            (Self::Restore(replay), Err(e)) => Step::Failed(Machine::Active(replay.journal), e),
        }
    }
}
