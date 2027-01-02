//! Profile storage, layered YAML compilation and runtime policy validation.

#![forbid(unsafe_code)]

pub mod compiler;
pub mod diagnostics;
mod nodes;
mod policy;
mod regex;
mod rules;
pub mod store;
mod tun;
mod yaml;

pub use compiler::{
    ControllerInjection, Overrides, Policy, compile, compile_for_service, compile_profile,
    compile_profile_layered, compile_with_policy,
};
pub use diagnostics::{OverrideDiagnostics, override_diagnostics};
pub use mihomo_contract::config::{ConfigName, ProfileMetadata, ProfileMode, RuntimeSettings};
pub use store::{ProfileRevision, ProfileStore, digest, write_atomic};
use thiserror::Error;
pub use tun::{EffectiveTun, LocalDnsTarget, TunInterface, effective_tun};

pub const MAX_CONFIG_BYTES: usize = 8 * 1024 * 1024;
pub const DESKTOP_BASE_YAML: &str = include_str!("desktop.yaml");

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("profile I/O failed")]
    Io(#[from] std::io::Error),
    #[error("profile index or content is inconsistent")]
    CorruptStore,
    #[error("profile index exceeds the storage limit")]
    IndexCapacity,
    #[error("profile revision changed")]
    StaleRevision,
    #[error(
        "invalid {kind}{item}, expected a list of nonempty strings",
        item = .index.map_or_else(String::new, |i| format!("[{i}]"))
    )]
    InvalidDirective {
        kind: &'static str,
        index: Option<usize>,
    },
    #[error("profile not found")]
    NotFound,
    #[error("profile has no extractable outbound proxies")]
    NoProxies,
    #[error("configuration exceeds the byte limit")]
    TooLarge,
    #[error("invalid YAML mapping, alias, merge, duplicate key or expansion limit")]
    InvalidYaml,
    #[error("invalid or prohibited configuration field: {0}")]
    Policy(&'static str),
    #[error("invalid regular expression at {location}")]
    InvalidRegex { location: String },
    #[error("configuration serialization failed")]
    Encoding,
}

pub type Result<T> = std::result::Result<T, ConfigError>;

/// Inspect a single YAML mapping using the compiler's alias and expansion limits.
/// This does not apply runtime settings or policy. Use [`compile`] before activation.
///
/// # Errors
/// Rejects invalid mappings and inputs exceeding the compiler's budgets.
pub fn parse_mapping(raw: &[u8]) -> Result<serde_json::Map<String, serde_json::Value>> {
    yaml::parse(raw)
}

/// Build an unlayered profile for share links, which have no source YAML.
/// # Errors
/// Rejects invalid proxy mappings, empty node lists and oversized output.
pub fn synthesize_profile(proxies: &[u8]) -> Result<String> {
    let mut root = yaml::parse(proxies)?;
    nodes::complete(&mut root)?;
    yaml::emit(root)
}

#[cfg(test)]
mod tests;
