mod machine;
#[cfg(test)]
mod model;

use self::machine::{Effect, ProbeDecision, WatchdogMachine};
use crate::{
    Backend, Error, Event, Result, Subscription, WinInetBackend,
    lifecycle::{BackendState as State, CoreState},
    rpc::Rpc,
    state::Data,
    streams::Signal,
};
use mihomo_contract::ipc::Request;
use mihomo_platform::{
    monitor::{Events, SessionMonitor},
    single_instance::SingleInstance,
};
use std::{
    sync::{Arc, mpsc as std_channel},
    thread,
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time,
};

/// Release the instance mutex on its acquiring thread.
pub(crate) struct Instance {
    stop: std_channel::Sender<()>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Instance {
    pub(crate) fn acquire(name: String) -> Result<Self> {
        let (ready, rx) = std_channel::sync_channel(1);
        let (stop, wait) = std_channel::channel();
        let thread = thread::Builder::new()
            .name("mihomo-instance".into())
            .spawn(move || match SingleInstance::acquire(&name) {
                Ok(Some(_guard)) => {
                    if ready.send(Ok(())).is_ok() {
                        let _ = wait.recv();
                    }
                }
                Ok(None) => {
                    let _ = ready.send(Err(Error::Busy));
                }
                Err(e) => {
                    let _ = ready.send(Err(e.into()));
                }
            })?;
        let guard = Self {
            stop,
            thread: Some(thread),
        };
        rx.recv().map_err(std::io::Error::other)??;
        Ok(guard)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if self.thread.take().is_some_and(|t| t.join().is_err()) {
            tracing::error!("registration thread failed");
        }
    }
}

enum Source {
    Windows(Events),
    Injected(mpsc::Receiver<Event>),
}

impl Source {
    async fn next(&mut self) -> Option<Event> {
        match self {
            Self::Windows(events) => events.next().await,
            Self::Injected(rx) => rx.recv().await,
        }
    }
}

impl<B: WinInetBackend + Clone + Send + Sync + 'static> Backend<B> {
    /// Start the session watchdog once, retaining native registrations until shutdown.
    /// # Errors
    /// Fails on duplicate startup or a Windows registration failure.
    pub fn start_monitor(&mut self) -> Result<()> {
        self.start_native_monitor(true)
    }

    /// Run the Windows watchdog and session recovery while the caller owns
    /// subscription deadlines and serializes refreshes with its other writes.
    /// # Errors
    /// Fails on duplicate startup or a Windows registration failure.
    pub fn start_monitor_with_external_schedule(&mut self) -> Result<()> {
        self.start_native_monitor(false)
    }

    fn start_native_monitor(&mut self, schedule_subscriptions: bool) -> Result<()> {
        if self.monitor.is_some() {
            return Err(Error::Busy);
        }
        // Subscribe before the window can receive its first shutdown message.
        let cancel = self.cancel.subscribe();
        let (guard, events) = SessionMonitor::start(self.session_end_handler())?;
        self.registration = Some(guard);
        self.spawn_monitor(Source::Windows(events), cancel, schedule_subscriptions);
        Ok(())
    }

    /// Synchronous recovery for a GUI framework that can exit directly from
    /// a confirmed Windows session-end callback. The native session monitor
    /// and any additional callbacks share a single completion barrier.
    /// Use shutdown(false) instead for an ordinary application exit.
    pub fn session_end_handler(&self) -> impl FnOnce() + Send + 'static + use<B> {
        let data = self.data.clone();
        let cancel = self.cancel.clone();
        let once = self.session_end.clone();
        move || {
            once.call_once(|| {
                data.shutting_down
                    .store(true, std::sync::atomic::Ordering::Release);
                cancel.send_replace(());
                if let Err(error) = data.restore_on_session_end() {
                    tracing::error!(%error, "session-end proxy recovery required on next startup");
                }
            });
        }
    }

    /// Inject a debounced event source instead of registering OS callbacks.
    /// # Errors
    /// Fails if a watchdog is already running.
    pub fn start_monitor_with(&mut self, events: mpsc::Receiver<Event>) -> Result<()> {
        self.start_injected_monitor(events, true)
    }

    pub(crate) fn start_injected_monitor(
        &mut self,
        events: mpsc::Receiver<Event>,
        schedule_subscriptions: bool,
    ) -> Result<()> {
        if self.monitor.is_some() {
            return Err(Error::Busy);
        }
        self.spawn_monitor(
            Source::Injected(events),
            self.cancel.subscribe(),
            schedule_subscriptions,
        );
        Ok(())
    }

    fn spawn_monitor(
        &mut self,
        source: Source,
        mut cancel: watch::Receiver<()>,
        schedule_subscriptions: bool,
    ) {
        self.state.send_replace(State::Connecting);
        let watch = Watchdog {
            data: self.data.clone(),
            rpc: self.rpc.clone(),
            state: self.state.clone(),
            lifecycle: self.subscribe_lifecycle(),
            machine: WatchdogMachine::new(),
            source,
            lost: self.rpc.lost.subscribe(),
            refresh: self.refresh.clone(),
        };
        let subscriptions = schedule_subscriptions.then(|| self.session().monitored());
        self.monitor = Some(tokio::spawn(async move {
            // A stalled panel must not delay watchdog recovery. Dropping the
            // set also aborts its worker if Backend is dropped mid-refresh.
            let mut workers = JoinSet::new();
            if let Some(subscriptions) = subscriptions {
                workers.spawn(subscriptions.run_schedule());
            }
            let result = tokio::select! {
                biased;
                _ = cancel.changed() => Ok(()),
                result = watch.run() => result,
                worker = workers.join_next(), if !workers.is_empty() => match worker {
                    Some(Err(error)) => Err(error.into()),
                    _ => Err(Error::Disconnected),
                },
            };
            workers.shutdown().await;
            result
        }));
    }
}

impl<B: WinInetBackend + Clone + Send + Sync + 'static> crate::facade::Session<B> {
    async fn run_schedule(self) {
        loop {
            if let Ok(outcomes) = self.refresh_due().await {
                for item in outcomes {
                    if let Some(error) = item.error {
                        tracing::warn!(config = %item.config, %error, "subscription refresh failed");
                    }
                }
            } else {
                tracing::warn!("subscription schedule unavailable");
            }
            time::sleep(Duration::from_secs(60)).await;
        }
    }
}

struct Watchdog<B> {
    data: Arc<Data<B>>,
    rpc: Arc<Rpc>,
    state: watch::Sender<State>,
    lifecycle: Subscription<CoreState>,
    machine: WatchdogMachine,
    source: Source,
    lost: watch::Receiver<()>,
    refresh: watch::Sender<()>,
}

fn publish(tx: &watch::Sender<State>, state: State) {
    tx.send_if_modified(|old| {
        if *old == state {
            return false;
        }
        *old = state;
        true
    });
}

async fn probe<B: WinInetBackend + Clone>(
    rpc: &Rpc,
    data: &Data<B>,
    recovery: bool,
) -> Result<(CoreState, std::fs::File)> {
    // A lease acquired only after Status could let a delayed reply undo
    // another client's port change. Loss and session end still preempt us.
    let lease = data.lease()?;
    let core = rpc
        .status(Request::Status)
        .await?
        .core
        .ok_or(Error::Disconnected)?;
    if recovery && matches!(core, CoreState::Running { .. }) {
        // The service owns automatic DNS flushing and TUN recovery. This session
        // only checks responsiveness before reconciling its proxy settings.
        rpc.call(Request::GetCoreVersion).await?;
    }
    Ok((core, lease))
}

impl<B: WinInetBackend + Clone> Watchdog<B> {
    fn protect(&self, state: State) {
        if let Err(e) = self.data.restore(false) {
            tracing::error!(error = %e, "proxy restoration pending");
            publish(&self.state, State::Failed);
        } else {
            publish(&self.state, state);
        }
    }

    fn execute(&self, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Publish(state) => publish(&self.state, state),
            Effect::ForcePublish(state) => {
                self.state.send_replace(state);
            }
            Effect::Protect(state) => self.protect(state),
            Effect::NotifyRefresh => {
                self.refresh.send_replace(());
            }
        }
    }

    fn reconcile(&mut self, core: &CoreState) {
        match self.machine.on_probe_ok(core) {
            ProbeDecision::Ignore => {}
            ProbeDecision::Protect(state) => self.protect(state),
            ProbeDecision::ApplyRunning => {
                if let CoreState::Running {
                    config, applied, ..
                } = core
                {
                    match self.data.apply(config, applied.runtime.mixed_port, false) {
                        Ok(()) => {
                            let effect = self.machine.on_apply_ok(core);
                            self.execute(effect);
                        }
                        Err(e) => {
                            tracing::error!(error = %e, "proxy reconciliation failed");
                            let effect = WatchdogMachine::on_apply_failed();
                            self.execute(effect);
                        }
                    }
                }
            }
        }
    }

    async fn run(mut self) -> Result<()> {
        let period = Duration::from_secs(2);
        let mut timer = time::interval_at(time::Instant::now() + period, period);
        timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            // Loss always preempts an outstanding health check. Cancellation
            // discards an interrupted frame, never leaving it in the RPC slot.
            tokio::select! {
                biased;
                signal = self.lifecycle.signal() => match signal {
                    Ok(Signal::Connected) => {
                        let effect = self.machine.on_lifecycle_connected();
                        self.execute(effect);
                    }
                    Ok(Signal::Sample(core)) => {
                        let effect = self.machine.on_lifecycle_sample(&core);
                        self.execute(effect);
                    }
                    Ok(Signal::Lost) => {
                        let effect = self.machine.on_lifecycle_lost();
                        self.execute(effect);
                    }
                    Ok(Signal::Rejected(e)) => {
                        self.protect(State::Failed);
                        return Err(e.into());
                    }
                    Err(e) => {
                        self.protect(State::Failed);
                        return Err(e);
                    }
                },
                _ = self.lost.changed() => {
                    let effect = self.machine.on_rpc_lost();
                    self.execute(effect);
                }
                event = self.source.next() => if let Some(event) = event {
                    let effect = self.machine.on_event(event);
                    self.execute(effect);
                } else {
                    self.protect(State::Failed);
                    return Err(Error::StreamClosed);
                },
                result = probe(&self.rpc, &self.data, self.machine.recovery_pending()), if self.machine.should_probe() => {
                    match result {
                        Ok((core, _lease)) => self.reconcile(&core),
                        // A foreground transaction owns the next observation.
                        // Its lifecycle event or the timer will wake us again.
                        Err(Error::Busy) => {
                            let effect = self.machine.on_probe_busy();
                            self.execute(effect);
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "service probe failed");
                            let effect = self.machine.on_probe_failed();
                            self.execute(effect);
                        }
                    }
                }
                _ = timer.tick(), if self.machine.needs_tick() => {
                    let effect = self.machine.on_tick();
                    self.execute(effect);
                }
            }
        }
    }
}
