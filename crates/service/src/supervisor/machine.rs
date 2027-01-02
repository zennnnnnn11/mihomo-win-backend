//! One input runs to completion. Each effect owns the resources needed by its
//! continuation, so an outcome cannot be delivered to an unrelated phase.
use super::{
    Error, Failure,
    watchdog::{Attempt, Budget, Intervention, RecoveryOutcome, Retry, Watchdog},
};
use mihomo_contract::config::{ConfigName, RoutingMode};
use mihomo_platform::monitor::Event;
use tokio::time::Instant;

pub(super) trait Child {
    type Saved: Clone;
    fn saved(&self) -> Self::Saved;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Running<L> {
    pub child: L,
    pub watch: Watchdog,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Phase<L: Child> {
    Stopped,
    Failed(Failure),
    Retained(L),
    Backoff(L::Saved, Retry),
    Running(Running<L>),
}

#[derive(Clone)]
pub(super) struct Machine<L: Child> {
    pub phase: Phase<L>,
    paused_at: Option<Instant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Request {
    Start(ConfigName),
    Restart,
    Reload(ConfigName),
    SetRoutingMode(RoutingMode),
    Validate(ConfigName),
    Stop,
}

pub(super) enum Change<C> {
    Reload(ConfigName),
    Route(C, RoutingMode),
    Recover(C),
}

#[derive(Clone)]
pub(super) struct Plan<C> {
    pub saved: C,
    pub attempt: Option<Attempt>,
    pub budget: Budget,
}

#[derive(Clone)]
pub(super) enum Launch<C> {
    Start(ConfigName),
    Restart(Plan<C>),
    // A successful restart repairs the process, but the original PUT/PATCH failed.
    Restore(Plan<C>),
}

#[derive(Clone)]
pub(super) enum AfterStop<C> {
    Stop { paused_at: Option<Instant> },
    Crash(Plan<C>),
    Restart(Plan<C>),
    Restore(Plan<C>),
}

pub(super) enum Started<L> {
    Ready(L),
    Failed(Failure),
    Retained(L),
}

impl<L> Started<L> {
    /// A failed check returns the child for a mandatory drain.
    pub(super) fn checked(child: L, ready: bool) -> Result<Self, L> {
        if ready {
            Ok(Self::Ready(child))
        } else {
            Err(child)
        }
    }

    pub(super) fn drained(child: L, stopped: bool) -> Self {
        if stopped {
            Self::Failed(Failure::HealthCheck)
        } else {
            Self::Retained(child)
        }
    }
}

pub(super) type Reply = Result<(), Error>;

pub(super) enum Step<L: Child> {
    Done(Machine<L>, Reply),
    Publish(Machine<L>, Reply),
    Validate(ConfigName, Machine<L>),
    Stop(L, AfterStop<L::Saved>),
    Launch(Launch<L::Saved>),
    Reload(Running<L>, Change<L::Saved>),
    Recover(Running<L>),
    CheckExit(Running<L>),
    Probe(Running<L>),
    Retry(Plan<L::Saved>, Reply),
}

pub(super) enum UpdateAdmission<L: Child> {
    Ready(Installation<L>),
    Deferred(Machine<L>),
}

impl<L: Child> Machine<L> {
    pub(super) fn awake(phase: Phase<L>) -> Self {
        Self {
            phase,
            paused_at: None,
        }
    }

    pub(super) fn suspended(&self) -> bool {
        self.paused_at.is_some()
    }

    pub(super) fn running(&self) -> Option<&L> {
        match &self.phase {
            Phase::Running(active) => Some(&active.child),
            Phase::Stopped | Phase::Failed(_) | Phase::Retained(_) | Phase::Backoff(..) => None,
        }
    }

    pub(super) fn signal(&mut self, event: Event, now: Instant) {
        match event {
            Event::Suspended => {
                self.paused_at.get_or_insert(now);
                if let Phase::Running(active) = &mut self.phase {
                    active.watch.suspend();
                }
            }
            Event::Resumed => {
                let pause = self
                    .paused_at
                    .take()
                    .map_or(std::time::Duration::ZERO, |start| now - start);
                match &mut self.phase {
                    Phase::Running(active) => {
                        active.watch.resume(pause);
                        active.watch.debounce(now);
                    }
                    Phase::Backoff(_, retry) => retry.due += pause,
                    Phase::Stopped | Phase::Failed(_) | Phase::Retained(_) => {}
                }
            }
            Event::NetworkChanged => {
                if !self.suspended()
                    && let Phase::Running(active) = &mut self.phase
                {
                    active.watch.debounce(now);
                }
            }
            Event::RecoveryDue => {
                if let Phase::Running(active) = &mut self.phase {
                    active.watch.recovery_due(now);
                }
            }
        }
    }

    pub(super) fn request(self, request: Request, exited: bool) -> Step<L> {
        if self.suspended() && request != Request::Stop {
            return Step::Done(self, Err(Error::Busy));
        }
        match request {
            Request::Stop => {
                let next = AfterStop::Stop {
                    paused_at: self.paused_at,
                };
                match self.phase {
                    Phase::Running(Running { child, .. }) | Phase::Retained(child) => {
                        Step::Stop(child, next)
                    }
                    Phase::Stopped | Phase::Failed(_) | Phase::Backoff(..) => Step::Publish(
                        Self {
                            phase: Phase::Stopped,
                            ..self
                        },
                        Ok(()),
                    ),
                }
            }
            Request::Validate(name) => Step::Validate(name, self),
            Request::Start(name) => match self.phase {
                // Dropping Backoff here supersedes the snapshot before preflight.
                Phase::Backoff(..) | Phase::Stopped | Phase::Failed(_) => {
                    Step::Launch(Launch::Start(name))
                }
                Phase::Running(_) | Phase::Retained(_) => {
                    Step::Done(self, Err(Error::InvalidState))
                }
            },
            Request::Restart => match self.phase {
                Phase::Running(active) => {
                    let plan = Plan {
                        saved: active.child.saved(),
                        attempt: None,
                        budget: Budget::default(),
                    };
                    Step::Stop(active.child, AfterStop::Restart(plan))
                }
                Phase::Backoff(saved, _) => Step::Launch(Launch::Restart(Plan {
                    saved,
                    attempt: None,
                    budget: Budget::default(),
                })),
                Phase::Stopped | Phase::Failed(_) | Phase::Retained(_) => {
                    Step::Done(self, Err(Error::InvalidState))
                }
            },
            Request::Reload(name) => self.change(exited, |_| Change::Reload(name)),
            Request::SetRoutingMode(mode) => {
                self.change(exited, |child| Change::Route(child.saved(), mode))
            }
        }
    }

    fn change(self, exited: bool, change: impl FnOnce(&L) -> Change<L::Saved>) -> Step<L> {
        if !exited && let Phase::Running(mut active) = self.phase {
            let source = change(&active.child);
            if matches!(source, Change::Reload(_)) {
                active.watch.reset_recovery();
            }
            Step::Reload(active, source)
        } else {
            Step::Done(self, Err(Error::InvalidState))
        }
    }

    pub(super) fn validated(self, result: Result<(), Failure>) -> Step<L> {
        Step::Publish(self, result.map_err(super::rpc_error))
    }

    pub(super) fn tick(self, now: Instant, exited: bool) -> Step<L> {
        if self.suspended() {
            return Step::Done(self, Ok(()));
        }
        match self.phase {
            Phase::Running(active) if exited => {
                let plan = active.plan();
                Step::Stop(active.child, AfterStop::Crash(plan))
            }
            Phase::Running(active) => {
                if active.watch.inspection_due(now) {
                    Step::Recover(active)
                } else if active.watch.probe_due(now) {
                    Step::Probe(active)
                } else {
                    Step::Done(Self::awake(Phase::Running(active)), Ok(()))
                }
            }
            Phase::Backoff(saved, retry) if now >= retry.due => {
                Step::Launch(Launch::Restart(Plan {
                    saved,
                    attempt: Some(retry.attempt),
                    budget: retry.budget,
                }))
            }
            Phase::Backoff(..) | Phase::Stopped | Phase::Failed(_) | Phase::Retained(_) => {
                Step::Done(self, Ok(()))
            }
        }
    }

    pub(super) fn update_ready(self, exited: bool) -> UpdateAdmission<L> {
        if !self.suspended()
            && !exited
            && let Phase::Running(active) = self.phase
        {
            UpdateAdmission::Ready(Installation::Occupied(active.child, active.watch.attempt()))
        } else {
            UpdateAdmission::Deferred(self)
        }
    }
}

impl<L: Child> Running<L> {
    fn plan(&self) -> Plan<L::Saved> {
        Plan {
            saved: self.child.saved(),
            attempt: self.watch.attempt(),
            budget: self.watch.budget,
        }
    }

    pub(super) fn probed(mut self, now: Instant, healthy: bool) -> Step<L> {
        self.watch.health_sample(now, healthy);
        Step::Done(Machine::awake(Phase::Running(self)), Ok(()))
    }

    pub(super) fn recovered(mut self, now: Instant, outcome: RecoveryOutcome) -> Step<L> {
        match self.watch.recover(now, outcome) {
            Intervention::None => Step::Done(Machine::awake(Phase::Running(self)), Ok(())),
            Intervention::Reload => {
                let saved = self.child.saved();
                Step::Reload(self, Change::Recover(saved))
            }
            Intervention::Restart => {
                let plan = self.plan();
                Step::Stop(self.child, AfterStop::Restart(plan))
            }
        }
    }

    pub(super) fn reloaded(
        mut self,
        change: &Change<L::Saved>,
        result: Result<(), Failure>,
        now: Instant,
    ) -> Step<L> {
        match result {
            Err(Failure::HealthCheck) => {
                if matches!(change, Change::Recover(_)) {
                    self.watch.budget.rebuilt(now);
                }
                let plan = self.plan();
                Step::Stop(self.child, AfterStop::Restore(plan))
            }
            Ok(()) => {
                if matches!(change, Change::Recover(_)) {
                    self.watch.verify(now);
                }
                Step::Publish(Machine::awake(Phase::Running(self)), Ok(()))
            }
            Err(
                reason @ (Failure::Spawn
                | Failure::InvalidConfig
                | Failure::IntegrityCheck
                | Failure::StopTimeout
                | Failure::CrashLoop),
            ) => match change {
                Change::Recover(_) => Step::CheckExit(self),
                Change::Route(..) | Change::Reload(_) => Step::Publish(
                    Machine::awake(Phase::Running(self)),
                    Err(super::rpc_error(reason)),
                ),
            },
        }
    }

    // A rejected recovery reload leaves the original generation intact.
    // If it exited in the meantime, the normal crash path owns its retry.
    pub(super) fn checked_exit(mut self, exited: bool, now: Instant) -> Step<L> {
        if exited {
            Step::Done(Machine::awake(Phase::Running(self)), Ok(()))
        } else {
            self.watch.budget.rebuilt(now);
            let plan = self.plan();
            Step::Stop(self.child, AfterStop::Restart(plan))
        }
    }
}

impl<C> AfterStop<C> {
    pub(super) fn stopped<L: Child<Saved = C>>(self, child: L, success: bool) -> Step<L> {
        if !success {
            let paused_at = if let Self::Stop { paused_at } = self {
                paused_at
            } else {
                None
            };
            return Step::Publish(
                Machine {
                    phase: Phase::Retained(child),
                    paused_at,
                },
                Err(Error::Timeout),
            );
        }
        match self {
            Self::Stop { paused_at } => Step::Publish(
                Machine {
                    phase: Phase::Stopped,
                    paused_at,
                },
                Ok(()),
            ),
            Self::Crash(plan) => Step::Retry(plan, Ok(())),
            Self::Restart(plan) => Step::Launch(Launch::Restart(plan)),
            Self::Restore(plan) => Step::Launch(Launch::Restore(plan)),
        }
    }
}

impl<C> Launch<C> {
    pub(super) fn started<L: Child<Saved = C>>(self, outcome: Started<L>, now: Instant) -> Step<L> {
        match outcome {
            Started::Retained(child) => {
                Step::Publish(Machine::awake(Phase::Retained(child)), Err(Error::Timeout))
            }
            Started::Failed(reason) => {
                let error = Err(super::rpc_error(reason));
                match self {
                    Self::Start(_) => Step::Publish(Machine::awake(Phase::Failed(reason)), error),
                    Self::Restart(plan) | Self::Restore(plan) => Step::Retry(plan, error),
                }
            }
            Started::Ready(child) => {
                let (attempt, budget, reply) = match self {
                    Self::Start(_) => (None, Budget::default(), Ok(())),
                    Self::Restart(plan) => (plan.attempt, plan.budget, Ok(())),
                    Self::Restore(plan) => (plan.attempt, plan.budget, Err(Error::CoreFailure)),
                };
                let watch = Watchdog::started(attempt, now, budget);
                Step::Publish(
                    Machine::awake(Phase::Running(Running { child, watch })),
                    reply,
                )
            }
        }
    }
}

impl<C> Plan<C> {
    pub(super) fn retry<L: Child<Saved = C>>(self, now: Instant, entropy: u32) -> Machine<L> {
        Machine::awake(match Retry::next(self.attempt, now, entropy) {
            Some(mut retry) => {
                retry.budget = self.budget;
                Phase::Backoff(self.saved, retry)
            }
            None => Phase::Failed(Failure::CrashLoop),
        })
    }
}

/// A staged swap exclusively owns this smaller protocol until install returns.
/// The updater can request a second drain before restoring its backup.
#[derive(Clone)]
pub(super) enum Installation<L: Child> {
    Running(Running<L>),
    Vacant(Plan<L::Saved>),
    Occupied(L, Option<Attempt>),
}

impl<L: Child> Installation<L> {
    pub(super) fn child(&self) -> Option<&L> {
        match self {
            Self::Running(active) => Some(&active.child),
            Self::Occupied(child, _) => Some(child),
            Self::Vacant(_) => None,
        }
    }

    pub(super) fn stopped(&mut self, success: bool) -> Reply {
        if !success {
            return Err(Error::Timeout);
        }
        let plan = match self {
            Self::Running(active) => active.plan(),
            Self::Occupied(child, attempt) => Plan {
                saved: child.saved(),
                attempt: *attempt,
                budget: Budget::default(),
            },
            Self::Vacant(_) => return Ok(()),
        };
        *self = Self::Vacant(plan);
        Ok(())
    }

    pub(super) fn start(&self) -> Option<Plan<L::Saved>> {
        match self {
            Self::Vacant(plan) => Some(plan.clone()),
            Self::Running(_) | Self::Occupied(..) => None,
        }
    }

    pub(super) fn started(
        plan: Plan<L::Saved>,
        outcome: Started<L>,
        now: Instant,
    ) -> (Self, Reply) {
        match outcome {
            Started::Ready(child) => {
                let watch = Watchdog::started(plan.attempt, now, plan.budget);
                (Self::Running(Running { child, watch }), Ok(()))
            }
            Started::Failed(reason) => (Self::Vacant(plan), Err(super::rpc_error(reason))),
            Started::Retained(child) => (Self::Occupied(child, plan.attempt), Err(Error::Timeout)),
        }
    }

    pub(super) fn finish(self) -> Step<L> {
        match self {
            Self::Running(active) => Step::Done(Machine::awake(Phase::Running(active)), Ok(())),
            Self::Occupied(child, _) => {
                Step::Done(Machine::awake(Phase::Retained(child)), Err(Error::Timeout))
            }
            Self::Vacant(_) => Step::Publish(
                Machine::awake(Phase::Failed(Failure::HealthCheck)),
                Err(Error::CoreFailure),
            ),
        }
    }
}
