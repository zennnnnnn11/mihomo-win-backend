//! Safe Win32 resource owners and Windows integration adapters.

#![cfg(windows)]

pub use mihomo_contract::windows as status;

pub mod autostart;
pub mod firewall;
pub mod job;
pub mod loopback;
pub mod monitor;
mod native;
pub mod paths;
pub mod pipe;
pub mod process;
pub mod proxy;
pub mod single_instance;

#[cfg(test)]
mod vm;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Windows API failed: {0}")]
    Windows(#[from] windows::core::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid proxy journal: {0}")]
    Journal(#[from] serde_json::Error),
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("access denied: {0}")]
    Denied(&'static str),
    #[error("conflict: {0}")]
    Conflict(&'static str),
    #[error("verification failed: {0}")]
    Verification(&'static str),
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    #[error("Windows value is too large")]
    TooLarge(#[from] std::num::TryFromIntError),
}
