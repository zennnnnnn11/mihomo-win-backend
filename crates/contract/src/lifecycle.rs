//! Observable states. Only the supervisor can change the core state.

use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

use crate::{
    config::{ConfigName, RoutingMode},
    update::Sha256Digest,
};

/// Fields confirmed over the child-bound controller after a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveRuntime {
    pub mixed_port: std::num::NonZeroU16,
    pub mode: RoutingMode,
    pub tun_enabled: bool,
}

/// Digest covers the user candidate, before private controller injection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedConfig {
    pub digest: Sha256Digest,
    pub runtime: LiveRuntime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendState {
    Offline,
    Connecting,
    Ready,
    Suspended,
    Recovering,
    ShuttingDown,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreFailure {
    IntegrityCheck,
    InvalidConfig,
    Spawn,
    HealthCheck,
    CrashLoop,
    StopTimeout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CoreState {
    Stopped,
    Validating {
        config: ConfigName,
    },
    Starting {
        config: ConfigName,
    },
    Running {
        pid: NonZeroU32,
        /// A full reload can reset controller catalogues even with identical YAML.
        /// Increments per child on full reload. A mode-only PATCH preserves it.
        generation: u64,
        applied: AppliedConfig,
        config: ConfigName,
    },
    Reloading {
        pid: NonZeroU32,
        active: ConfigName,
        candidate: ConfigName,
    },
    Stopping {
        pid: NonZeroU32,
    },
    Backoff {
        attempt: NonZeroU32,
        retry_after_ms: u32,
    },
    Failed {
        reason: CoreFailure,
    },
}
