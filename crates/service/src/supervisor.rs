//! One owner of the job, last good candidate, update commit and all controller
//! mutations. RPC cancellation only drops the reply. It cannot interrupt rollback.
mod watchdog;

use mihomo_contract::{
    ipc::{ErrorCode as Error, Request, Response},
    lifecycle::{CoreFailure as Failure, CoreState as State},
    windows::{ServiceState, ServiceStatus},
};
use mihomo_controller::{Client, Timeouts};
use mihomo_platform::{firewall::Firewall, monitor::Event};
use mihomo_updater::{
    Asset, InstallHooks, Progress, ReqwestFetcher, Sha256Digest, StagedUpdate, UpdateFailure,
    UpdateProgress, UpdateStage,
};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::{JoinSet, spawn_blocking},
    time::{self, Instant},
};

use crate::{
    controller::{self, Rpc},
    core::{self, Candidate, ChildPipe, Live, Source},
    diagnostics::{failure, report},
    policy::{Context, Entry},
};
use watchdog::Watchdog;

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
    stops: mpsc::Receiver<oneshot::Sender<Rpc>>,
    events: broadcast::Sender<State>,
    state: watch::Sender<State>,
    clients: watch::Sender<Option<Client<ChildPipe>>>,
    progress: Progress,
    download: JoinSet<mihomo_updater::Result<StagedUpdate>>,
    live: Option<Live>,
    desired: Option<Candidate>,
    watchdog: Watchdog,
}

fn rpc_error(reason: Failure) -> Error {
    match reason {
        Failure::IntegrityCheck => Error::IntegrityFailure,
        Failure::InvalidConfig => Error::InvalidConfig,
        Failure::StopTimeout => Error::Timeout,
        _ => Error::CoreFailure,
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
                live: None,
                desired: None,
                watchdog: Watchdog::default(),
            },
            handle,
        )
    }

    pub(crate) async fn run(
        mut self,
        mut shutdown: oneshot::Receiver<()>,
        mut signals: mpsc::UnboundedReceiver<Event>,
    ) -> crate::Result<()> {
        let mut tick = time::interval(Duration::from_millis(200));
        tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = &mut shutdown => break,
                Some(reply) = self.stops.recv() => {
                    // Stop takes priority over retries, staged commits and queued
                    // launches. Reject pending work so it cannot undo the stop.
                    for _ in 0..self.commands.len() {
                        if let Ok(pending) = self.commands.try_recv() {
                            let _ = pending.reply.send(Err(Error::Busy));
                        }
                    }
                    let result = self.stop().await.map(|()|status(State::Stopped)).map_err(rpc_error);
                    let _ = reply.send(result);
                }
                Some(event) = signals.recv() => match event {
                    Event::Suspended => self.watchdog.on_suspend(),
                    Event::Resumed => self.watchdog.on_resume(),
                    Event::NetworkChanged => self.watchdog.debounce(),
                    Event::RecoveryDue => self.watchdog.recovery_due(),
                },
                _ = tick.tick() => self.tick().await,
                result = self.download.join_next(), if !self.download.is_empty() && !self.watchdog.suspended() => {
                    match result {
                        Some(Ok(Ok(update))) if self.running() => {
                            if let Err(reason) = update.install(&mut self).await {
                                tracing::warn!(?reason, "update failed");
                                if reason == UpdateFailure::Rollback {
                                    self.desired = None;
                                    // A retained child already reported StopTimeout.
                                    if self.live.is_none() {
                                        self.transition(State::Failed { reason: Failure::HealthCheck });
                                    }
                                }
                            }
                        }
                        Some(Ok(Err(reason))) => self.update_failed(reason),
                        Some(Err(e)) => {
                            report("join update", &e);
                            self.update_failed(UpdateFailure::Install);
                        }
                        _ => self.update_failed(UpdateFailure::Install),
                    }
                }
                cmd = self.commands.recv() => {
                    let Some(Command { request, reply }) = cmd else { break };
                    if !reply.is_closed() {
                        let result = self.dispatch(request).await;
                        let _ = reply.send(result);
                    }
                }
            }
        }
        self.commands.close();
        self.stop().await.map_err(|reason| {
            tracing::warn!(?reason, "supervisor shutdown failed");
            crate::ServiceError::Supervisor
        })
    }

    fn running(&self) -> bool {
        matches!(*self.state.borrow(), State::Running { .. })
            && self.live.as_ref().is_some_and(|l| !l.exited())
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
            _ => {}
        }
        self.state.send_replace(state.clone());
        let _ = self.events.send(state);
    }

    fn publish_live(&self) {
        if let Some(live) = &self.live {
            self.transition(State::Running {
                pid: live.pid,
                generation: live.generation,
                applied: live.active.applied,
                config: live.active.candidate.name.clone(),
            });
        }
    }

    async fn dispatch(&mut self, request: Request) -> Rpc {
        match request {
            Request::GetFirewallStatus | Request::ApplyFirewall | Request::RemoveFirewall => {
                return self.firewall(request).await;
            }
            _ if self.watchdog.suspended() => return Err(Error::Busy),
            Request::Validate { config } => {
                let saved = self.state.borrow().clone();
                self.transition(State::Validating {
                    config: config.clone(),
                });
                let result =
                    core::prepare(self.ctx.clone(), self.pin, Source::Inbox(config), None).await;
                self.transition(saved);
                result.map_err(rpc_error)?;
                return Ok(Response::Validated);
            }
            Request::Start { config } => {
                if self.live.is_some() {
                    return Err(Error::InvalidState);
                }
                // An explicit start supersedes backoff, even if preflight fails.
                self.cancel_retry();
                if let Err(reason) = self.launch(Source::Inbox(config)).await {
                    if self.live.is_none() {
                        self.transition(State::Failed { reason });
                    }
                    return Err(rpc_error(reason));
                }
            }
            Request::Restart => {
                let saved = self.desired.clone().ok_or(Error::InvalidState)?;
                self.watchdog.reset();
                self.quiesce().await.map_err(rpc_error)?;
                if let Err(reason) = self.launch(Source::Saved(saved)).await {
                    self.retry();
                    return Err(rpc_error(reason));
                }
            }
            Request::Reload { config } => {
                if !self.running() {
                    return Err(Error::InvalidState);
                }
                self.reload(Source::Inbox(config))
                    .await
                    .map_err(rpc_error)?;
            }
            Request::SetRoutingMode { mode } => {
                if !self.running() {
                    return Err(Error::InvalidState);
                }
                let current = self.desired.clone().ok_or(Error::InvalidState)?;
                self.reload(Source::Route(current, mode))
                    .await
                    .map_err(rpc_error)?;
                return Ok(Response::Applied);
            }
            Request::TriggerUpdate { asset } => return self.update(asset),
            other => {
                if !self.running() {
                    return Err(Error::InvalidState);
                }
                let live = self.live.as_ref().ok_or(Error::InvalidState)?;
                let budget = other.controller_timeout();
                let client = live.client.clone().with_timeouts(Timeouts {
                    request: budget,
                    ..Timeouts::default()
                });
                return time::timeout(
                    budget,
                    controller::dispatch(&client, &self.ctx.policy.delay_probe, other),
                )
                .await
                .map_err(failure("controller dispatch", Error::Timeout))?;
            }
        }
        Ok(status(self.state.borrow().clone()))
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

    async fn launch(&mut self, source: Source) -> Result<(), Failure> {
        if self.live.is_some() {
            return Err(Failure::StopTimeout);
        }
        let config = source.name().clone();
        self.transition(State::Validating {
            config: config.clone(),
        });
        let prepared = core::prepare(self.ctx.clone(), self.pin, source, None).await?;
        self.transition(State::Starting { config });
        let live = Live::start(self.ctx.clone(), self.pin, prepared).await?;
        let live = self.live.insert(live);
        if !live.ready().await {
            self.quiesce().await?;
            return Err(Failure::HealthCheck);
        }
        self.desired = Some(live.active.candidate.clone());
        self.clients.send_replace(Some(live.client.clone()));
        self.watchdog.started();
        self.publish_live();
        Ok(())
    }

    async fn reload(&mut self, source: Source) -> Result<(), Failure> {
        let live = self.live.as_ref().ok_or(Failure::HealthCheck)?;
        self.transition(State::Reloading {
            pid: live.pid,
            active: live.active.candidate.name.clone(),
            candidate: source.name().clone(),
        });
        let result =
            core::prepare(self.ctx.clone(), self.pin, source, Some(live.injection())).await;
        let prepared = match result {
            Ok(p) => p,
            Err(reason) => {
                self.publish_live();
                return Err(reason);
            }
        };
        let live = self.live.as_mut().ok_or(Failure::HealthCheck)?;
        let result = live.reload(prepared).await;
        if result == Err(Failure::HealthCheck) {
            self.recover_restart().await?;
        } else {
            self.desired = Some(live.active.candidate.clone());
            self.publish_live();
        }
        result
    }

    async fn quiesce(&mut self) -> Result<(), Failure> {
        if let Some(live) = &self.live {
            self.clients.send_replace(None);
            self.transition(State::Stopping { pid: live.pid });
            live.stop()
                .await
                .inspect_err(|&reason| self.transition(State::Failed { reason }))?;
            self.live = None;
        }
        Ok(())
    }

    fn cancel_retry(&mut self) {
        self.desired = None;
        self.watchdog.reset();
    }

    async fn stop(&mut self) -> Result<(), Failure> {
        self.cancel_retry();
        if !self.download.is_empty() {
            self.download.shutdown().await;
            self.update_failed(UpdateFailure::Download);
        }
        self.quiesce().await?;
        // Restarts and update rollbacks also quiesce the child. They still
        // own its profile until the user explicitly stops the supervisor.
        self.transition(State::Stopped);
        Ok(())
    }

    fn update_failed(&self, reason: UpdateFailure) {
        tracing::warn!(?reason, "update failed");
        self.progress.send_modify(|p| {
            if let Some(p) = p {
                p.stage = UpdateStage::Failed { reason };
            }
        });
    }

    fn update(&mut self, asset: Asset) -> Rpc {
        if !self.download.is_empty() {
            return Err(Error::Busy);
        }
        let entry = self
            .ctx
            .policy
            .update_policy
            .catalog
            .iter()
            .find(|e| *e.asset() == asset)
            .cloned()
            .ok_or(Error::AccessDenied)?;
        if !self.running() {
            return Err(Error::InvalidState);
        }
        let ctx = self.ctx.clone();
        let progress = self.progress.clone();
        let total_bytes = match &entry {
            Entry::Local(m) => m.size_bytes,
            Entry::Remote { manifest, .. } => manifest.size_bytes,
        };
        progress.send_replace(Some(UpdateProgress {
            asset: asset.clone(),
            stage: UpdateStage::Downloading {
                received_bytes: 0,
                total_bytes,
            },
        }));
        self.download.spawn(async move {
            let origins = &ctx.policy.update_policy.allowed_origins;
            let fetcher = ReqwestFetcher::new()?;
            let manifest = match entry {
                Entry::Local(m) => m,
                Entry::Remote { manifest, .. } => manifest.manifest(&fetcher, origins).await?,
            };
            if manifest.asset != asset {
                return Err(UpdateFailure::SourceRejected);
            }
            StagedUpdate::prepare(&fetcher, origins, &manifest, ctx.target(&asset), progress).await
        });
        Ok(Response::UpdateAccepted)
    }

    fn retry(&mut self) {
        if self.live.is_some() {
            return;
        }
        let state = self.watchdog.retry();
        if matches!(state, State::Failed { .. }) {
            self.desired = None;
        }
        self.transition(state);
    }

    async fn recover_restart(&mut self) -> Result<(), Failure> {
        let saved = self.desired.clone().ok_or(Failure::HealthCheck)?;
        self.quiesce().await?;
        self.launch(Source::Saved(saved))
            .await
            .inspect_err(|_| self.retry())
    }

    async fn tick(&mut self) {
        if self.watchdog.suspended() || self.desired.is_none() {
            return;
        }
        if self.live.as_ref().is_some_and(Live::exited) {
            if self.quiesce().await.is_ok() {
                self.retry();
            }
        } else if self.watchdog.take_retry() {
            let _ = self.recover_restart().await;
        } else if self.running() && self.watchdog.take_recovery() {
            self.on_recovery_due().await;
        } else if self.watchdog.probe_due()
            && self.running()
            && let Some(live) = &self.live
        {
            let ok = live.probe(Duration::from_secs(2)).await;
            self.watchdog.health_sample(Instant::now(), ok);
        }
    }

    async fn on_recovery_due(&mut self) {
        let Some(live) = &self.live else { return };
        if live.healthy().await
            && core::controller_ok(
                "flush DNS",
                Duration::from_secs(5),
                live.client.flush_dns_cache(),
            )
            .await
        {
            return;
        }
        let Some(saved) = self.desired.clone() else {
            return;
        };
        // An uncertain PUT already restarts the last good generation in reload.
        if let Err(reason) = self.reload(Source::Saved(saved)).await
            && reason != Failure::HealthCheck
            && self.running()
        {
            let _ = self.recover_restart().await;
        }
    }
}

impl InstallHooks for Supervisor {
    async fn stop_and_wait(&mut self) -> io::Result<()> {
        self.quiesce()
            .await
            .map_err(|e| io::Error::other(rpc_error(e)))
    }
    async fn start_and_check(&mut self) -> io::Result<()> {
        let saved = self.desired.clone().ok_or(io::ErrorKind::InvalidInput)?;
        self.launch(Source::Saved(saved))
            .await
            .map_err(|e| io::Error::other(rpc_error(e)))
    }
    fn current_pin(&self) -> Sha256Digest {
        self.pin
    }
    fn set_pin(&mut self, digest: Sha256Digest) -> io::Result<()> {
        self.ctx
            .save_pin(digest)
            .inspect_err(|e| report("save binary pin", e))?;
        self.pin = digest;
        Ok(())
    }
}
