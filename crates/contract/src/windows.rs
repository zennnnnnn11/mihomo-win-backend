//! Windows integration snapshots with no dependency on Win32 handles or bindings.

use serde::{Deserialize, Serialize};

use crate::lifecycle::CoreState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyOwnership {
    Unowned,
    Pending,
    Owned,
    ExternallyChanged,
    RestorePending,
}

/// Preserve native per-connection strings for lossless comparison and restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxySettings {
    pub flags: u32,
    pub server: Option<String>,
    pub bypass: Option<String>,
    pub auto_config_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProxyStatus {
    /// The default LAN connection has no name.
    pub connection: Option<String>,
    pub current: ProxySettings,
    pub ownership: ProxyOwnership,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupApproval {
    Unset,
    Enabled,
    Disabled,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutostartStatus {
    pub run_entry_matches: bool,
    pub approval: StartupApproval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirewallRuleState {
    Missing,
    Enabled,
    Disabled,
    Conflicting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirewallStatus {
    pub inbound_tcp: FirewallRuleState,
    pub inbound_udp: FirewallRuleState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopbackStatus {
    pub app_container_sid: String,
    pub display_name: String,
    pub exempt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
    NotInstalled,
    Stopped,
    StartPending,
    Running,
    StopPending,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceStatus {
    pub state: ServiceState,
    /// Absent when the supervisor cannot be queried.
    pub core: Option<CoreState>,
}
