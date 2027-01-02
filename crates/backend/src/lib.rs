//! Unprivileged façade for GUI and CLI clients.

#![forbid(unsafe_code)]

mod commands;
mod exit;
mod facade;
mod monitor;
mod rpc;
mod state;
mod streams;
mod subscriptions;

pub use exit::ExitIp;
pub use facade::Backend;
pub use mihomo_config::{
    ConfigError, ConfigName, MAX_CONFIG_BYTES, ProfileMetadata, ProfileMode, ProfileRevision,
    RuntimeSettings,
};
pub use mihomo_contract::{
    config, controller,
    ipc::{Capabilities, ErrorCode},
    lifecycle, update, windows,
};
pub use mihomo_platform::{Error as PlatformError, monitor::Event, proxy::WinInetBackend};
pub use mihomo_subscription::{
    ProxyStrategy, SourceKind, SubscriptionError, SubscriptionUsage, TransportRoute,
};
pub use rpc::{AppContainerId, LoopbackEntry, ServiceTransport};
pub use state::{BackendConfig, Settings};
pub use streams::Subscription;
pub use subscriptions::{
    SubscriptionBatch, SubscriptionImportOptions, SubscriptionOptionsPatch,
    SubscriptionRefreshIssue, SubscriptionRefreshOutcome, SubscriptionSummary,
};

/// Protocol version required by this backend build.
pub const IPC_VERSION: u16 = mihomo_contract::ipc::VERSION;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Platform(#[from] PlatformError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("backend I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid backend state: {0}")]
    State(#[from] serde_json::Error),
    #[error("another session or lifecycle transaction is active")]
    Busy,
    #[error("service rejected operation: {0}")]
    Service(#[from] ErrorCode),
    #[error(transparent)]
    Frame(#[from] mihomo_contract::ipc::FrameError),
    #[error(transparent)]
    Protocol(#[from] mihomo_contract::ipc::SessionError),
    #[error("service disconnected")]
    Disconnected,
    #[error("operation may have committed, check status before retrying: {0}")]
    Ambiguous(#[source] Box<Self>),
    #[error("stale AppContainer ID, enumerate again")]
    StaleAppContainer,
    #[error("no active profile")]
    NoProfile,
    #[error("core is stopped")]
    CoreStopped,
    #[error("core is in a failed state")]
    CoreFailed,
    #[error("profile change committed, local recovery is pending")]
    PublicationPending(#[source] Box<Self>),
    #[error("profile changed during preview")]
    StaleProfile,
    #[error("profile identifier already in use")]
    ProfileExists,
    #[error(transparent)]
    Subscription(#[from] SubscriptionError),
    #[error("subscription not found")]
    NoSubscription,
    #[error("subscription or profile changed during download")]
    StaleSubscription,
    #[error("subscription saved but live application was not confirmed")]
    SubscriptionReload(#[source] Box<Self>),
    #[error("profile edits saved but live application was not confirmed")]
    ProfileReload(#[source] Box<Self>),
    #[error("live routing mode changed but the preference could not be saved")]
    RoutingModeSave(#[source] Box<Self>),
    #[error("running profile has no confirmed mixed listener")]
    NoListener,
    #[error("could not establish an exit IP probe through the core proxy")]
    ExitProxy,
    #[error("no exit IP provider returned a valid address")]
    ExitUnavailable,
    #[error("exit IP lookup timed out")]
    ExitTimeout,
    #[error("expected an HTTP(S) probe URL without credentials and a timeout of 500 to 30000 ms")]
    InvalidProbe,
    #[error("invalid proxy bypass list")]
    InvalidBypass,
    #[error("stream closed or subscriber lagged")]
    StreamClosed,
    #[error("background task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

#[cfg(test)]
mod tests;
