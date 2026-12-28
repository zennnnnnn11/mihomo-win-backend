//! Unprivileged façade for GUI and CLI clients.

#![forbid(unsafe_code)]

pub use mihomo_config::{ConfigName, ProfileMetadata, RuntimeSettings};
pub use mihomo_contract::{controller, lifecycle, update};
pub use mihomo_platform::status as windows;

/// Protocol version required by this backend build.
pub const IPC_VERSION: u16 = mihomo_contract::ipc::VERSION;
