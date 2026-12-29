//! Normalized observations. Adapters handle mihomo's REST and WebSocket field names.

use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroU32,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
pub use uuid::Uuid as ConnectionId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreVersion {
    pub version: String,
    pub meta: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proxy {
    pub name: String,
    /// Open-ended upstream adapter name.
    pub protocol: String,
    pub udp: bool,
    pub alive: bool,
    pub delay_ms: Option<NonZeroU32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Selector,
    UrlTest,
    Fallback,
    LoadBalance,
    Relay,
    Smart,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyGroup {
    pub name: String,
    pub kind: GroupKind,
    pub members: Vec<String>,
    pub selected: Option<String>,
    pub fixed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleProvider {
    pub name: String,
    pub vehicle_type: String,
    pub behavior: String,
    pub format: Option<String>,
    pub rule_count: u64,
    pub updated_at: Option<String>,
}

/// Counters reported by the core for this provider alone. Expiry is Unix seconds.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionUsage {
    pub upload: u64,
    pub download: u64,
    pub total: u64,
    pub expire: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyProvider {
    pub name: String,
    pub vehicle_type: String,
    pub proxies: Vec<String>,
    pub updated_at: Option<String>,
    pub usage: Option<SubscriptionUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub index: u32,
    pub kind: String,
    pub payload: String,
    pub target: String,
    pub disabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleChange {
    pub index: u32,
    pub disabled: bool,
}

/// Controller query names may contain service labels and one trailing root dot.
#[must_use]
pub fn valid_dns(name: &str) -> bool {
    let name = name.strip_suffix('.').unwrap_or(name);
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DnsRecordType {
    A,
    Aaaa,
    Cname,
    Https,
    Mx,
    Ns,
    Ptr,
    Soa,
    Srv,
    Svcb,
    Txt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsAnswer {
    pub name: String,
    /// Preserve numeric RR types even when they are outside the query allowlist.
    pub record_type: u16,
    pub ttl_seconds: u32,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsResponse {
    pub rcode: u16,
    pub answers: Vec<DnsAnswer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Network {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub id: ConnectionId,
    pub network: Network,
    /// Internal flows may have no parseable source endpoint.
    pub source: Option<SocketAddr>,
    pub destination_ip: Option<IpAddr>,
    pub destination_port: u16,
    pub host: Option<String>,
    pub process: Option<String>,
    pub started_at_unix_ms: u64,
    pub upload_bytes: u64,
    pub download_bytes: u64,
    pub chains: Vec<String>,
    pub rule: String,
    pub rule_payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connections {
    pub upload_total_bytes: u64,
    pub download_total_bytes: u64,
    pub connections: Vec<Connection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Traffic {
    pub upload_bytes_per_second: u64,
    pub download_bytes_per_second: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub in_use_bytes: u64,
    pub os_limit_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogSeverity {
    Debug,
    Info,
    Warning,
    Error,
    Fatal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub received_at_unix_ms: u64,
    pub severity: LogSeverity,
    pub payload: String,
}

/// Check the original authority before URL normalization can discard userinfo
/// or reinterpret a missing host. The same check applies to service policy.
#[must_use]
pub fn valid_probe_url(input: &str) -> bool {
    if input.len() > 2048 || input.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Some((scheme, rest)) = input.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.ends_with(':') || authority.contains(['@', '%', '\\']) {
        return false;
    }
    url::Url::parse(input).is_ok_and(|url| {
        url.has_host()
            && url.port() != Some(0)
            && url.username().is_empty()
            && url.password().is_none()
    })
}

/// Only these two values can be overridden. The expected status belongs to policy.
#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelayProbeOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u16>,
}

impl std::fmt::Debug for DelayProbeOverride {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DelayProbeOverride")
            .field("timeout_ms", &self.timeout_ms)
            .finish_non_exhaustive()
    }
}

impl DelayProbeOverride {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.url.is_none() && self.timeout_ms.is_none()
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.url.as_deref().is_none_or(valid_probe_url)
            && self
                .timeout_ms
                .is_none_or(|ms| (500..=30_000).contains(&ms))
    }
}

/// Safe to pass to the connections stream's interval query parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32")]
pub struct ConnectionIntervalMs(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("connections interval must be at least 100 ms")]
pub struct IntervalTooShort;

impl TryFrom<u32> for ConnectionIntervalMs {
    type Error = IntervalTooShort;

    fn try_from(ms: u32) -> Result<Self, Self::Error> {
        if ms < 100 {
            return Err(IntervalTooShort);
        }
        Ok(Self(ms))
    }
}

impl ConnectionIntervalMs {
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}
