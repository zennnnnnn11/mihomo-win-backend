//! One owner of the job, last good candidate, update commit and all controller
//! mutations. RPC cancellation only drops the reply. It cannot interrupt rollback.
mod machine;
#[cfg(test)]
mod model;
pub mod tun;
mod update;
mod watchdog;

use machine::{Change, Child, Launch, Machine, Phase, Reply, Request as Action, Started, Step};
use mihomo_contract::{
    ipc::{ErrorCode as Error, Request, Response},
    lifecycle::{CoreFailure as Failure, CoreState as State},
    windows::{ServiceState, ServiceStatus},
};
use mihomo_controller::{Client, Timeouts};
use mihomo_platform::{firewall::Firewall, monitor::Event};
use mihomo_updater::{Progress, Sha256Digest, StagedUpdate, UpdateFailure, UpdateProgress};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::{JoinSet, spawn_blocking},
    time::{self, Instant},
};

pub(crate) use watchdog::RecoveryOutcome;

use crate::{
    controller::{self, Rpc},
    core::{self, Candidate, ChildPipe, Live, Source},
    diagnostics::{failure, report},
    policy::Context,
};

type Core = Machine<Box<Live>>;
type Stops = mpsc::Receiver<oneshot::Sender<Rpc>>;

enum Interrupt {
    Shutdown,
    Stop(oneshot::Sender<Rpc>),
}

async fn interrupt(shutdown: &mut oneshot::Receiver<()>, stops: &mut Stops) -> Interrupt {
    tokio::select! {
        biased;
        _ = shutdown => Interrupt::Shutdown,
        Some(reply) = stops.recv() => Interrupt::Stop(reply),
    }
}

struct Inspection<'a> {
    shutdown: &'a mut oneshot::Receiver<()>,
    interrupted: Option<Interrupt>,
}

impl Inspection<'_> {
    async fn run(
        &mut self,
        stops: &mut Stops,
        inspect: impl Future<Output = RecoveryOutcome>,
    ) -> Option<RecoveryOutcome> {
        tokio::select! {
            biased;
            request = interrupt(self.shutdown, stops) => {
                self.interrupted = Some(request);
                None
            }
            verdict = inspect => Some(verdict),
        }
    }
}

impl Child for Box<Live> {
    type Saved = Candidate;

    fn saved(&self) -> Candidate {
        self.active.candidate.clone()
    }
}

fn running(live: &Live) -> State {
    State::Running {
        pid: live.pid,
        generation: live.generation,
        applied: live.active.applied,
        config: live.active.candidate.name.clone(),
    }
}

impl Core {
    fn status(&self) -> State {
        match &self.phase {
            Phase::Stopped => State::Stopped,
            Phase::Failed(reason) => State::Failed { reason: *reason },
            Phase::Retained(_) => State::Failed {
                reason: Failure::StopTimeout,
            },
            Phase::Running(active) => running(&active.child),
            Phase::Backoff(_, retry) => State::Backoff {
                attempt: retry.attempt.number(),
                retry_after_ms: retry.delay_ms,
            },
        }
    }

    fn exited(&self) -> bool {
        !self.suspended() && self.running().is_some_and(|live| live.exited())
    }
}

struct Command {
    request: Request,
    reply: oneshot::Sender<Rpc>,
}

#[derive(Clone)]
pub(crate) struct Handle {
    commands: mpsc::Sender<Command>,
    stops: mpsc::Sender<oneshot::Sender<Rpc>>,
    pub events: broadcast::Sender<State>,
    pub clients: watch::Receiver<Option<Client<ChildPipe>>>,
    state: watch::Receiver<State>,
    progress: watch::Receiver<Option<UpdateProgress>>,
}

fn status(state: State) -> Response {
    Response::Status(ServiceStatus {
        state: ServiceState::Running,
        core: Some(state),
    })
}

impl Handle {
    pub(crate) async fn request(&self, request: Request) -> Rpc {
        match request {
            Request::Status => return Ok(status(self.state.borrow().clone())),
            Request::GetUpdateStatus => {
                return Ok(Response::UpdateStatus(self.progress.borrow().clone()));
            }
            _ => {}
        }
        let (reply, rx) = oneshot::channel();
        if matches!(request, Request::Stop) {
            self.stops
                .try_send(reply)
                .map_err(failure("enqueue stop", Error::Busy))?;
        } else {
            self.commands
                .try_send(Command { request, reply })
                .map_err(failure("enqueue command", Error::Busy))?;
        }
        rx.await
            .map_err(failure("receive supervisor reply", Error::Internal))?
    }
}

pub(crate) struct Supervisor {
    ctx: Arc<Context>,
    pin: Sha256Digest,
    commands: mpsc::Receiver<Command>,
    stops: Stops,
    events: broadcast::Sender<State>,
    state: watch::Sender<State>,
    clients: watch::Sender<Option<Client<ChildPipe>>>,
    progress: Progress,
    download: JoinSet<mihomo_updater::Result<StagedUpdate>>,
}

fn rpc_error(reason: Failure) -> Error {
    match reason {
        Failure::IntegrityCheck => Error::IntegrityFailure,
        Failure::InvalidConfig => Error::InvalidConfig,
        Failure::StopTimeout => Error::Timeout,
        Failure::HealthCheck | Failure::Spawn | Failure::CrashLoop => Error::CoreFailure,
    }
}

impl Supervisor {
    pub(crate) fn new(ctx: Arc<Context>) -> (Self, Handle) {
        let (commands, rx) = mpsc::channel(16);
        let (stops, stop_rx) = mpsc::channel(8);
        let (events, _) = broadcast::channel(32);
        let (state, states) = watch::channel(State::Stopped);
        let (clients, controllers) = watch::channel(None);
        let (progress, updates) = watch::channel(None);
        let handle = Handle {
            commands,
            stops,
            events: events.clone(),
            clients: controllers,
            state: states,
            progress: updates,
        };
        (
            Self {
                pin: ctx.policy.pinned_core_sha256,
                ctx,
                commands: rx,
                stops: stop_rx,
                events,
                state,
                clients,
                progress,
                download: JoinSet::new(),
            },
            handle,
        )
    }

    pub(crate) async fn run(
        mut self,
        mut shutdown: oneshot::Receiver<()>,
        mut signals: mpsc::UnboundedReceiver<Event>,
    ) -> crate::Result<()> {
        let mut core = Core::awake(Phase::Stopped);
        let mut tick = time::interval(Duration::from_millis(200));
        tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                request = interrupt(&mut shutdown, &mut self.stops) => {
                    match request {
                        Interrupt::Shutdown => break,
                        Interrupt::Stop(reply) => core = self.stop_requested(core, reply).await,
                    }
                }
                Some(event) = signals.recv() => core.signal(event, Instant::now()),
                Some(result) = self.download.join_next(), if !self.download.is_empty() && !core.suspended() => {
                    match result {
                        Ok(Ok(update)) => core = self.install(core, update).await,
                        Ok(Err(reason)) => self.update_failed(reason),
                        Err(e) => {
                            report("join update", &e);
                            self.update_failed(UpdateFailure::Install);
                        }
                    }
                }
                cmd = self.commands.recv() => {
                    let Some(Command { request, reply }) = cmd else { break };
                    if !reply.is_closed() {
                        let result;
                        (core, result) = self.dispatch(core, request).await;
                        let _ = reply.send(result);
                    }
                }
                _ = tick.tick() => {
                    let exited = core.exited();
                    let step = core.tick(Instant::now(), exited);
                    let mut inspection = Inspection { shutdown: &mut shutdown, interrupted: None };
                    (core, _) = self.drive_until(step, Some(&mut inspection)).await;
                    match inspection.interrupted {
                        Some(Interrupt::Shutdown) => break,
                        Some(Interrupt::Stop(reply)) => core = self.stop_requested(core, reply).await,
                        None => {}
                    }
                }
            }
        }
        self.commands.close();
        self.stop(core).await.1.map_err(|reason| {
            tracing::warn!(?reason, "supervisor shutdown failed");
            crate::ServiceError::Supervisor
        })
    }

    fn transition(&self, state: State) {
        match &state {
            State::Failed { reason } => tracing::warn!(?reason, "core failed"),
            State::Running { pid, .. } => tracing::info!(%pid,"core ready"),
            State::Backoff {
                attempt,
                retry_after_ms,
            } => tracing::warn!(%attempt, retry_after_ms,"core retry scheduled"),
            State::Stopped => tracing::info!("core stopped"),
            State::Validating { .. }
            | State::Starting { .. }
            | State::Stopping { .. }
            | State::Reloading { .. } => {}
        }
        self.state.send_replace(state.clone());
        let _ = self.events.send(state);
    }

    async fn dispatch(&mut self, core: Core, request: Request) -> (Core, Rpc) {
        let action = match request {
            Request::GetFirewallStatus | Request::ApplyFirewall | Request::RemoveFirewall => {
                return (core, self.firewall(request).await);
            }
            Request::Validate { config } => Action::Validate(config),
            Request::Start { config } => Action::Start(config),
            Request::Restart => Action::Restart,
            Request::Reload { config } => Action::Reload(config),
            Request::SetRoutingMode { mode } => Action::SetRoutingMode(mode),
            _ if core.suspended() => return (core, Err(Error::Busy)),
            Request::TriggerUpdate { asset } => {
                let result = self.update(&core, asset);
                return (core, result);
            }
            other => {
                let Some(live) = core.running().filter(|live| !live.exited()) else {
                    return (core, Err(Error::InvalidState));
                };
                let budget = other.controller_timeout();
                let client = live.client.clone().with_timeouts(Timeouts {
                    request: budget,
                    ..Timeouts::default()
                });
                let result = time::timeout(
                    budget,
                    controller::dispatch(&client, &self.ctx.policy.delay_probe, other),
                )
                .await
                .map_err(failure("controller dispatch", Error::Timeout))
                .and_then(|reply| reply);
                return (core, result);
            }
        };
        let exited =
            matches!(action, Action::Reload(_) | Action::SetRoutingMode(_)) && core.exited();
        let (core, result) = self.drive(core.request(action.clone(), exited)).await;
        let reply = result.map(|()| match action {
            Action::Validate(_) => Response::Validated,
            Action::SetRoutingMode(_) => Response::Applied,
            Action::Start(_) | Action::Reload(_) | Action::Restart | Action::Stop => {
                status(core.status())
            }
        });
        (core, reply)
    }

    async fn stop_requested(&mut self, core: Core, reply: oneshot::Sender<Rpc>) -> Core {
        // Reject work already queued so it cannot undo this stop.
        for _ in 0..self.commands.len() {
            if let Ok(pending) = self.commands.try_recv()
                && pending.reply.send(Err(Error::Busy)).is_err()
            {
                tracing::debug!("queued command requester disconnected");
            }
        }
        let (core, result) = self.stop(core).await;
        if reply.send(result.map(|()| status(core.status()))).is_err() {
            tracing::debug!("stop requester disconnected");
        }
        core
    }

    async fn stop(&mut self, core: Core) -> (Core, Reply) {
        if !self.download.is_empty() {
            self.download.shutdown().await;
            self.update_failed(UpdateFailure::Download);
        }
        self.drive(core.request(Action::Stop, false)).await
    }

    async fn drive(&mut self, step: Step<Box<Live>>) -> (Core, Reply) {
        // Only ticks can initiate inspection. Transactions must run through rollback.
        self.drive_until(step, None).await
    }

    async fn drive_until(
        &mut self,
        mut step: Step<Box<Live>>,
        mut inspection: Option<&mut Inspection<'_>>,
    ) -> (Core, Reply) {
        loop {
            step = match step {
                Step::Done(core, reply) => return (core, reply),
                Step::Publish(core, reply) => {
                    self.transition(core.status());
                    return (core, reply);
                }
                Step::Validate(config, core) => {
                    self.transition(State::Validating {
                        config: config.clone(),
                    });
                    let result =
                        core::prepare(self.ctx.clone(), self.pin, Source::Inbox(config), None)
                            .await;
                    core.validated(result.map(|_| ()))
                }
                Step::Launch(launch) => {
                    let source = match &launch {
                        Launch::Start(name) => Source::Inbox(name.clone()),
                        Launch::Restart(plan) | Launch::Restore(plan) => {
                            Source::Saved(plan.saved.clone())
                        }
                    };
                    let outcome = self.launch(source).await;
                    launch.started(outcome, Instant::now())
                }
                Step::Stop(child, next) => {
                    let success = self.quiesce(&child).await.is_ok();
                    next.stopped(child, success)
                }
                Step::Retry(plan, reply) => {
                    let entropy = match getrandom::u32() {
                        Ok(value) => value,
                        Err(error) => {
                            tracing::warn!(%error, "retry jitter unavailable");
                            0
                        }
                    };
                    Step::Publish(plan.retry(Instant::now(), entropy), reply)
                }
                Step::Reload(mut active, change) => {
                    let live = &mut active.child;
                    let source = match &change {
                        Change::Reload(name) => Source::Inbox(name.clone()),
                        Change::Route(saved, mode) => Source::Route(saved.clone(), *mode),
                        Change::Recover(saved) => Source::Saved(saved.clone()),
                    };
                    let result = self.reload(live, source).await;
                    if result.is_ok() && matches!(change, Change::Recover(_)) {
                        // Verification can now accept a replacement adapter after LUID drift.
                        live.reset_tun_baseline();
                    }
                    active.reloaded(&change, result, Instant::now())
                }
                Step::CheckExit(active) => {
                    self.transition(running(&active.child));
                    let exited = active.child.exited();
                    active.checked_exit(exited, Instant::now())
                }
                Step::Recover(mut active) => {
                    // Only cancel the borrowed inspection. Retain ownership for normal stop.
                    let outcome = if let Some(control) = inspection.as_deref_mut() {
                        let check = control.run(&mut self.stops, active.child.inspect_recovery());
                        let Some(outcome) = check.await else {
                            return (Core::awake(Phase::Running(active)), Ok(()));
                        };
                        outcome
                    } else {
                        active.child.inspect_recovery().await
                    };
                    active.recovered(Instant::now(), outcome)
                }
                Step::Probe(active) => {
                    let ok = active.child.probe(Duration::from_secs(2)).await;
                    active.probed(Instant::now(), ok)
                }
            };
        }
    }

    async fn launch(&self, source: Source) -> Started<Box<Live>> {
        let config = source.name().clone();
        self.transition(State::Validating {
            config: config.clone(),
        });
        let prepared = match core::prepare(self.ctx.clone(), self.pin, source, None).await {
            Ok(prepared) => prepared,
            Err(reason) => return Started::Failed(reason),
        };
        self.transition(State::Starting { config });
        let mut child = match Live::start(self.ctx.clone(), self.pin, prepared).await {
            Ok(live) => Box::new(live),
            Err(reason) => return Started::Failed(reason),
        };
        let ready = child.ready().await;
        let outcome = match Started::checked(child, ready) {
            Ok(outcome) => outcome,
            Err(child) => {
                let stopped = self.quiesce(&child).await.is_ok();
                Started::drained(child, stopped)
            }
        };
        if let Started::Ready(live) = &outcome {
            self.clients.send_replace(Some(live.client.clone()));
        }
        outcome
    }

    async fn reload(&self, live: &mut Live, source: Source) -> Result<(), Failure> {
        self.transition(State::Reloading {
            pid: live.pid,
            active: live.active.candidate.name.clone(),
            candidate: source.name().clone(),
        });
        let prepared =
            core::prepare(self.ctx.clone(), self.pin, source, Some(live.injection())).await?;
        live.reload(prepared).await
    }

    async fn quiesce(&self, live: &Live) -> Result<(), Failure> {
        self.clients.send_replace(None);
        self.transition(State::Stopping { pid: live.pid });
        live.stop().await
    }

    async fn firewall(&self, request: Request) -> Rpc {
        if !self.ctx.policy.allow_firewall && !matches!(request, Request::GetFirewallStatus) {
            return Err(Error::AccessDenied);
        }
        let ctx = self.ctx.clone();
        let pin = self.pin;
        spawn_blocking(move || {
            let _verified = if matches!(request, Request::ApplyFirewall) {
                Some(
                    ctx.install
                        .verify_binary(pin)
                        .map_err(failure("verify firewall binary", Error::IntegrityFailure))?,
                )
            } else {
                None
            };
            let fw =
                Firewall::open(&ctx.install).map_err(failure("open firewall", Error::Internal))?;
            let status = match request {
                Request::GetFirewallStatus => fw.query(),
                Request::ApplyFirewall => fw.apply(),
                Request::RemoveFirewall => fw.remove(),
                _ => return Err(Error::InvalidRequest),
            }
            .map_err(failure("firewall operation", Error::Internal))?;
            Ok(Response::FirewallStatus(status))
        })
        .await
        .map_err(failure("join firewall", Error::Internal))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stop_and_shutdown_preempt_a_ready_verdict() -> Result<(), &'static str> {
        let (shutdown, mut closing) = oneshot::channel();
        let (tx, mut stops) = mpsc::channel(1);
        let mut inspection = Inspection {
            shutdown: &mut closing,
            interrupted: None,
        };
        let check = || std::future::ready(RecoveryOutcome::Restart { fast_track: true });
        assert_eq!(
            inspection.run(&mut stops, check()).await,
            Some(RecoveryOutcome::Restart { fast_track: true })
        );
        assert!(inspection.interrupted.is_none());

        let (reply, response) = oneshot::channel();
        assert!(tx.try_send(reply).is_ok());
        assert_eq!(inspection.run(&mut stops, check()).await, None);
        let Some(Interrupt::Stop(reply)) = inspection.interrupted.take() else {
            return Err("explicit stop lost");
        };
        assert!(reply.send(Ok(status(State::Stopped))).is_ok());
        assert!(matches!(response.await, Ok(Ok(Response::Status(_)))));

        let (reply, _response) = oneshot::channel();
        assert!(tx.try_send(reply).is_ok());
        assert!(shutdown.send(()).is_ok());
        assert_eq!(inspection.run(&mut stops, check()).await, None);
        assert!(matches!(inspection.interrupted, Some(Interrupt::Shutdown)));
        assert!(stops.try_recv().is_ok());
        Ok(())
    }
}
