//! Profile identity, metadata and settings shared by the compiler and façade.

use std::{fmt, net::IpAddr, num::NonZeroU16, path::Path};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::update::Sha256Digest;

/// A single canonical YAML leaf. This is a lexical check only. The service must
/// separately verify directory ownership, links and the opened file's identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ConfigName(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ConfigNameError {
    #[error("expected a lowercase .yaml extension")]
    Extension,
    #[error(
        "expected 1 to 64 lowercase ASCII letters, digits, '-' or '_', starting with a letter or digit"
    )]
    InvalidStem,
    #[error("reserved Windows device name")]
    ReservedDevice,
}

/// Reserved stems for ASCII profile and provider paths, even with an extension.
/// Conservatively reserve COM0 and LPT0 alongside the numbered DOS devices.
#[must_use]
pub fn reserved_device_stem(stem: &str) -> bool {
    ["con", "prn", "aux", "nul"]
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(name))
        || matches!(stem.as_bytes(), [prefix @ .., b'0'..=b'9']
            if prefix.eq_ignore_ascii_case(b"com") || prefix.eq_ignore_ascii_case(b"lpt"))
}

impl TryFrom<String> for ConfigName {
    type Error = ConfigNameError;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        let stem = name
            .strip_suffix(".yaml")
            .ok_or(ConfigNameError::Extension)?;
        if !(1..=64).contains(&stem.len())
            || !stem.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            || !stem
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        {
            return Err(ConfigNameError::InvalidStem);
        }

        if reserved_device_stem(stem) {
            return Err(ConfigNameError::ReservedDevice);
        }
        Ok(Self(name))
    }
}

impl std::str::FromStr for ConfigName {
    type Err = ConfigNameError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::try_from(name.to_owned())
    }
}

impl ConfigName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ConfigName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<Path> for ConfigName {
    fn as_ref(&self) -> &Path {
        Path::new(&self.0)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileMode {
    #[default]
    Preserve,
    ExtractNodes,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileMetadata {
    pub config: ConfigName,
    pub display_name: String,
    #[serde(default)]
    pub mode: ProfileMode,
    /// A remote proxies-only document needs routing synthesized in memory.
    #[serde(default)]
    pub proxy_fragment: bool,
    pub modified_at_unix_ms: u64,
    pub sha256: Sha256Digest,
}

// A title can originate from an untrusted node name or provider filename.
impl fmt::Debug for ProfileMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProfileMetadata")
            .field("config", &self.config)
            .field("mode", &self.mode)
            .field("proxy_fragment", &self.proxy_fragment)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingMode {
    #[default]
    Rule,
    Global,
    Direct,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindProcessMode {
    #[default]
    Strict,
    Off,
    Always,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Silent,
    Error,
    Warning,
    #[default]
    Info,
    Debug,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunStack {
    #[default]
    Mips,
    Mixed,
    System,
    Gvisor,
}

/// Even a partial JSON input must explicitly state the intended TUN state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TunSettings {
    pub enable: bool,
    #[serde(default)]
    pub stack: TunStack,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtu: Option<NonZeroU16>,
    pub auto_route: bool,
    pub strict_route: bool,
}

impl Default for TunSettings {
    fn default() -> Self {
        Self {
            enable: false,
            stack: TunStack::default(),
            mtu: None,
            auto_route: true,
            strict_route: true,
        }
    }
}

/// Disabled leaves a profile's own sniffing policy intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Mihomo exposes four independent sniffer switches, all combinations are valid"
)]
pub struct SnifferSettings {
    pub enable: bool,
    pub override_destination: bool,
    pub force_dns_mapping: bool,
    pub parse_pure_ip: bool,
}

impl Default for SnifferSettings {
    fn default() -> Self {
        Self {
            enable: false,
            override_destination: false,
            force_dns_mapping: true,
            parse_pure_ip: true,
        }
    }
}

/// Callers choose a port and an explicit DNS server. Safety overrides such
/// as disabling automatic geo updates belong to the compiler's final pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSettings {
    pub mixed_port: NonZeroU16,
    pub primary_dns: IpAddr,
    #[serde(default)]
    pub additional_dns: Vec<IpAddr>,
    #[serde(default)]
    pub mode: RoutingMode,
    #[serde(default)]
    pub log_level: LogLevel,
    #[serde(default)]
    pub find_process_mode: FindProcessMode,
    #[serde(default)]
    pub allow_lan: bool,
    #[serde(default)]
    pub ipv6: bool,
    #[serde(default)]
    pub tun: TunSettings,
    #[serde(default)]
    pub sniffer: SnifferSettings,
}

#[cfg(test)]
mod tests;
