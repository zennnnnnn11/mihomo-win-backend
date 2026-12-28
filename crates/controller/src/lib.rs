//! Typed mihomo REST operations and WebSocket subscriptions over injected transports.

#![forbid(unsafe_code)]

mod rest;
mod streams;
mod transport;
mod wire;

use hyper::StatusCode;
use thiserror::Error;

pub use mihomo_contract::controller as model;
pub use transport::{Client, Connector, Loopback, Timeouts};

pub type Result<T> = std::result::Result<T, ControllerError>;

/// Never retain response bodies, probe URLs or bearer secrets in diagnostics.
#[derive(Debug, Error)]
pub enum ControllerError {
    #[error("controller transport failed")]
    Connect(#[from] std::io::Error),
    #[error("controller deadline exceeded")]
    Timeout,
    #[error("controller HTTP exchange failed")]
    Http(#[from] hyper::Error),
    #[error("controller returned HTTP {0}")]
    Status(StatusCode),
    #[error("controller response exceeds the wire limit")]
    TooLarge,
    #[error("invalid controller request")]
    InvalidRequest,
    #[error("malformed controller response")]
    InvalidResponse,
    #[error("delay measurement unavailable")]
    DelayUnavailable,
}

#[cfg(test)]
mod tests;
