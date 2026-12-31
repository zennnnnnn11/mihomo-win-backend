//! Single-flight RPC and dedicated telemetry. The transport authenticates the peer before
//! dispatch. Feed both directions to one [Session] per connection.

mod frame;
mod session;

use std::{
    collections::BTreeMap,
    num::{NonZeroU32, NonZeroU64},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    config::{ConfigName, LogLevel, RoutingMode},
    controller::{
        ConnectionId, ConnectionIntervalMs, Connections, CoreVersion, DelayProbeOverride,
        DnsRecordType, DnsResponse, LogEntry, Memory, Proxy, ProxyGroup, ProxyProvider, Rule,
        RuleChange, RuleProvider, Traffic,
    },
    lifecycle::CoreState,
    update::{Asset, UpdateProgress},
    windows::{FirewallStatus, LoopbackStatus, ServiceStatus},
};

pub use frame::{
    FrameBody, FrameError, MAX_REQUEST_FRAME_SIZE, MAX_RESPONSE_FRAME_SIZE, read_frame, write_frame,
};
pub use session::{Session, SessionError};

pub const VERSION: u16 = 2;
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(5);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub type RequestId = NonZeroU64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope<T> {
    pub version: u16,
    pub id: RequestId,
    pub body: T,
}

impl<T> Envelope<T> {
    pub const fn new(id: RequestId, body: T) -> Self {
        Self {
            version: VERSION,
            id,
            body,
        }
    }
}

/// Service-issued reference scoped to the last enumeration on this connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AppContainerId(pub NonZeroU64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoopbackEntry {
    pub id: AppContainerId,
    pub status: LoopbackStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Hello,
    Status,
    Validate {
        config: ConfigName,
    },
    Start {
        config: ConfigName,
    },
    Reload {
        config: ConfigName,
    },
    Stop,
    Restart,

    GetCoreVersion,
    GetProxies,
    GetGroups,
    GetProxyProviders,
    UpdateProxyProvider {
        name: String,
    },
    HealthcheckProxyProvider {
        name: String,
    },
    SelectProxy {
        group: String,
        proxy: String,
    },
    UnfixProxy {
        group: String,
    },
    TestProxyDelay {
        proxy: String,
        #[serde(default, skip_serializing_if = "DelayProbeOverride::is_empty")]
        probe: DelayProbeOverride,
    },
    TestGroupDelay {
        group: String,
        keep_fixed: bool,
        #[serde(default, skip_serializing_if = "DelayProbeOverride::is_empty")]
        probe: DelayProbeOverride,
    },
    SetRoutingMode {
        mode: RoutingMode,
    },
    GetRules,
    GetRuleProviders,
    UpdateRuleProvider {
        name: String,
    },
    SetRulesDisabled {
        changes: Vec<RuleChange>,
    },
    GetConnections,
    CloseConnection {
        id: ConnectionId,
    },
    CloseAllConnections,
    RunCoreGc,
    FlushDnsCache,
    FlushFakeIpCache,
    DnsQuery {
        name: String,
        record_type: DnsRecordType,
    },

    GetFirewallStatus,
    ApplyFirewall,
    RemoveFirewall,
    ListUwpLoopback,
    SetUwpLoopbackExemption {
        id: AppContainerId,
        exempt: bool,
    },
    GetCapabilities,
    GetUpdateStatus,
    TriggerUpdate {
        asset: Asset,
    },

    /// Only valid as the first request after a successful hello.
    Subscribe {
        topic: StreamTopic,
    },
}

impl Request {
    /// Only idempotent control reads may be retried after a transport loss.
    /// Handshake and stream establishment have their own session rules.
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        matches!(
            self,
            Self::Status
                | Self::GetCoreVersion
                | Self::GetProxies
                | Self::GetGroups
                | Self::GetRuleProviders
                | Self::GetProxyProviders
                | Self::GetRules
                | Self::GetConnections
                | Self::GetFirewallStatus
                | Self::ListUwpLoopback
                | Self::GetCapabilities
                | Self::GetUpdateStatus
        )
    }

    #[must_use]
    pub const fn mutates(&self) -> bool {
        !self.is_read_only() && !matches!(self, Self::Hello | Self::Subscribe { .. })
    }

    /// Includes the current catalog lookup before a controller mutation.
    #[must_use]
    pub const fn controller_timeout(&self) -> Duration {
        match self {
            Self::UpdateRuleProvider { .. } | Self::UpdateProxyProvider { .. } => {
                Duration::from_secs(60)
            }
            Self::HealthcheckProxyProvider { .. } => Duration::from_secs(45),
            Self::TestProxyDelay { .. } | Self::TestGroupDelay { .. } => Duration::from_secs(40),
            _ => REQUEST_TIMEOUT,
        }
    }

    /// Leave room to report an extended controller deadline over the pipe.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        let budget = self.controller_timeout();
        if budget > REQUEST_TIMEOUT {
            budget + FRAME_TIMEOUT
        } else {
            budget
        }
    }
}

/// Public operations configured by the service administrator.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub assets: Vec<Asset>,
    pub allow_firewall: bool,
    pub allow_uwp_loopback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    Hello,
    Status(ServiceStatus),
    Validated,
    CoreVersion(CoreVersion),
    Proxies(Vec<Proxy>),
    Groups(Vec<ProxyGroup>),
    ProxyProviders(Vec<ProxyProvider>),
    RuleProviders(Vec<RuleProvider>),
    ProxyDelay {
        delay_ms: NonZeroU32,
    },
    /// A missing measurement for a member is represented by a null value.
    GroupDelay {
        delays_ms: BTreeMap<String, Option<NonZeroU32>>,
    },
    Rules(Vec<Rule>),
    Connections(Connections),
    DnsResult(DnsResponse),
    FirewallStatus(FirewallStatus),
    UwpLoopback(Vec<LoopbackEntry>),
    Capabilities(Capabilities),
    UpdateStatus(Option<UpdateProgress>),
    UpdateAccepted,
    Applied,
    Subscribed,
    Error(ErrorCode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum StreamTopic {
    Traffic,
    Memory,
    Connections { interval: ConnectionIntervalMs },
    Logs { level: LogLevel },
    LifecycleEvents,
}

/// Server-only bodies. Each envelope reuses the acknowledged subscription ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "event",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum StreamEvent {
    Traffic(Traffic),
    Memory(Memory),
    Connections(Connections),
    Log(LogEntry),
    Lifecycle(CoreState),
}

/// Stable wire codes. Diagnostics, paths and OS errors stay with the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    #[error("unsupported protocol version")]
    VersionMismatch,
    #[error("caller is not authorized")]
    AccessDenied,
    #[error("invalid request")]
    InvalidRequest,
    #[error("invalid lifecycle transition")]
    InvalidState,
    #[error("supervisor is busy")]
    Busy,
    #[error("configuration rejected")]
    InvalidConfig,
    #[error("integrity verification failed")]
    IntegrityFailure,
    #[error("core GC requires a controller started with debug logging")]
    CoreGcUnavailable,
    #[error("core operation failed")]
    CoreFailure,
    #[error("response exceeds the wire limit")]
    ResponseTooLarge,
    #[error("operation deadline exceeded")]
    Timeout,
    #[error("internal service failure")]
    Internal,
}

#[cfg(test)]
mod tests;
