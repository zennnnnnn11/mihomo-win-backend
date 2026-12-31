//! Pure, synchronous state machine for the backend session watchdog.
//!
//! Coordinates lifecycle stream connectivity, power suspend/resume, network
//! debounce, recovery probes, and proxy protection without tokio or Win32 I/O.
//! `monitor.rs` executes every returned `Effect` directly; `monitor/model.rs`
//! exhaustively verifies all reachable states and liveness invariants.

use crate::{
    Event,
    lifecycle::{BackendState as State, CoreState},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Effect {
    None,
    Publish(State),
    ForcePublish(State),
    Protect(State),
    NotifyRefresh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProbeDecision {
    Ignore,
    Protect(State),
    ApplyRunning,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Link {
    #[default]
    Offline,
    Online,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Power {
    #[default]
    Awake,
    Suspended,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Debounce {
    #[default]
    Clear,
    Active,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum ProbeGate {
    #[default]
    Idle,
    Due,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum RecoveryMode {
    #[default]
    Standard,
    FlushDns,
}

pub(super) const fn offline_state(core: &CoreState) -> Option<State> {
    match core {
        CoreState::Stopped | CoreState::Stopping { .. } => Some(State::Offline),
        CoreState::Failed { .. } => Some(State::Failed),
        CoreState::Starting { .. } => Some(State::Connecting),
        CoreState::Backoff { .. } => Some(State::Recovering),
        CoreState::Running { .. } | CoreState::Validating { .. } | CoreState::Reloading { .. } => {
            None
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct WatchdogMachine {
    link: Link,
    power: Power,
    debounce: Debounce,
    probe: ProbeGate,
    recovery: RecoveryMode,
    last_running: Option<CoreState>,
}

impl WatchdogMachine {
    pub(super) const fn new() -> Self {
        Self {
            link: Link::Offline,
            power: Power::Awake,
            debounce: Debounce::Clear,
            probe: ProbeGate::Idle,
            recovery: RecoveryMode::Standard,
            last_running: None,
        }
    }

    pub(super) const fn should_probe(&self) -> bool {
        matches!(
            (self.probe, self.link, self.power, self.debounce),
            (ProbeGate::Due, Link::Online, Power::Awake, Debounce::Clear)
        )
    }

    pub(super) const fn needs_tick(&self) -> bool {
        matches!(self.probe, ProbeGate::Idle) || matches!(self.link, Link::Offline)
    }

    pub(super) const fn recovery_pending(&self) -> bool {
        matches!(self.recovery, RecoveryMode::FlushDns)
    }

    #[cfg(test)]
    pub(super) const fn flags(&self) -> (bool, bool, bool, bool, bool) {
        (
            matches!(self.link, Link::Online),
            matches!(self.power, Power::Suspended),
            matches!(self.debounce, Debounce::Active),
            matches!(self.probe, ProbeGate::Due),
            matches!(self.recovery, RecoveryMode::FlushDns),
        )
    }

    pub(super) const fn on_lifecycle_connected(&mut self) -> Effect {
        self.link = Link::Online;
        self.probe = ProbeGate::Due;
        Effect::None
    }

    pub(super) const fn on_lifecycle_sample(&mut self, core: &CoreState) -> Effect {
        if let Some(state) = offline_state(core) {
            Effect::Protect(match self.power {
                Power::Suspended => State::Suspended,
                Power::Awake => state,
            })
        } else if matches!(core, CoreState::Running { .. }) {
            self.probe = ProbeGate::Due;
            Effect::None
        } else {
            Effect::None
        }
    }

    pub(super) const fn on_lifecycle_lost(&mut self) -> Effect {
        self.link = Link::Offline;
        Effect::Protect(match self.power {
            Power::Suspended => State::Suspended,
            Power::Awake => State::Offline,
        })
    }

    pub(super) const fn on_rpc_lost(&mut self) -> Effect {
        self.probe = ProbeGate::Idle;
        Effect::Protect(match self.power {
            Power::Suspended => State::Suspended,
            Power::Awake => State::Offline,
        })
    }

    pub(super) const fn on_event(&mut self, event: Event) -> Effect {
        match event {
            Event::Suspended => {
                self.power = Power::Suspended;
                Effect::Publish(State::Suspended)
            }
            Event::Resumed => {
                self.power = Power::Awake;
                self.debounce = Debounce::Active;
                Effect::Publish(State::Recovering)
            }
            Event::NetworkChanged => match self.power {
                Power::Suspended => Effect::None,
                Power::Awake => {
                    self.debounce = Debounce::Active;
                    Effect::Publish(State::Recovering)
                }
            },
            Event::RecoveryDue => {
                self.debounce = Debounce::Clear;
                self.recovery = RecoveryMode::FlushDns;
                self.probe = ProbeGate::Due;
                Effect::NotifyRefresh
            }
        }
    }

    pub(super) const fn on_probe_ok(&mut self, core: &CoreState) -> ProbeDecision {
        self.probe = ProbeGate::Idle;
        self.recovery = RecoveryMode::Standard;
        if let Some(state) = offline_state(core) {
            ProbeDecision::Protect(state)
        } else if matches!(core, CoreState::Running { .. }) {
            ProbeDecision::ApplyRunning
        } else {
            ProbeDecision::Ignore
        }
    }

    pub(super) fn on_apply_ok(&mut self, core: &CoreState) -> Effect {
        // A second client can reload or change mode while the connection stays
        // Ready. Notify views once per distinct running snapshot.
        if self.last_running.as_ref() == Some(core) {
            Effect::Publish(State::Ready)
        } else {
            self.last_running = Some(core.clone());
            Effect::ForcePublish(State::Ready)
        }
    }

    pub(super) const fn on_apply_failed() -> Effect {
        Effect::Protect(State::Failed)
    }

    pub(super) const fn on_probe_busy(&mut self) -> Effect {
        self.probe = ProbeGate::Idle;
        Effect::None
    }

    pub(super) const fn on_probe_failed(&mut self) -> Effect {
        self.probe = ProbeGate::Idle;
        Effect::Protect(State::Offline)
    }

    pub(super) const fn on_tick(&mut self) -> Effect {
        self.probe = ProbeGate::Due;
        if matches!((self.link, self.power), (Link::Offline, Power::Awake)) {
            Effect::Protect(State::Offline)
        } else {
            Effect::None
        }
    }
}
