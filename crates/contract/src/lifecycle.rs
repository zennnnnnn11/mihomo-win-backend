//! Observable states. Only the supervisor can change the core state.

use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

use crate::config::ConfigName;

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
