//! Elevated Windows service. Only platform adapters own native resources.
#![forbid(unsafe_code)]

mod controller;
mod core;
mod diagnostics;
mod ipc_server;
mod policy;
pub mod scm;
mod supervisor;

pub use supervisor::tun;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("service policy rejected")]
    Policy,
    #[error("service file or runtime error")]
    Io(#[from] std::io::Error),
    #[error("Windows platform operation failed")]
    Platform(#[from] mihomo_platform::Error),
    #[error("SCM operation failed")]
    Scm(#[from] windows_service::Error),
    #[error("supervisor failed to shut down cleanly")]
    Supervisor,
    #[error(
        "usage: run-service|run-console --policy PATH | install --name NAME --policy PATH [--auto-start] | uninstall --name NAME"
    )]
    Usage,
}

type Result<T> = std::result::Result<T, ServiceError>;
