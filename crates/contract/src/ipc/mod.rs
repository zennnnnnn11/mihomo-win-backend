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
        ConnectionId, ConnectionIntervalMs, Connections, CoreVersion, DnsRecordType, DnsResponse,
        LogEntry, Memory, Proxy, ProxyGroup, Rule, RuleChange, Traffic,
    },
    lifecycle::CoreState,
    update::{Asset, UpdateProgress},
    windows::{FirewallStatus, LoopbackStatus, ServiceStatus},
};

pub use frame::{
    FrameBody, FrameError, MAX_REQUEST_FRAME_SIZE, MAX_RESPONSE_FRAME_SIZE, read_frame, write_frame,
};
pub use session::{Session, SessionError};

pub const VERSION: u16 = 1;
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
    SelectProxy {
        group: String,
        proxy: String,
    },
    UnfixProxy {
        group: String,
    },
    /// Probe URL and timeout come from service policy for both delay tests.
    TestProxyDelay {
        proxy: String,
    },
    TestGroupDelay {
        group: String,
        keep_fixed: bool,
    },
    SetRoutingMode {
        mode: RoutingMode,
    },
    GetRules,
    SetRulesDisabled {
        changes: Vec<RuleChange>,
    },
    GetConnections,
    CloseConnection {
        id: ConnectionId,
    },
    CloseAllConnections,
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
    GetUpdateStatus,
    TriggerUpdate {
        asset: Asset,
    },

    /// Only valid as the first request after a successful hello.
    Subscribe {
        topic: StreamTopic,
    },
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
