//! Bounded subscription imports for the unprivileged user session.
//!
//! Never link this crate into the service. Treat profile bytes, filenames,
//! request parts, proxy endpoints and provider web pages as secrets. Only
//! validated raw profiles belong in the profile store.

#![forbid(unsafe_code)]

mod decode;
mod fetch;
mod headers;
mod schedule;
mod url;

pub use decode::{
    DecodedShareLinks, DecodedSubscription, SourceKind, decode_share_links, decode_subscription,
};
pub use fetch::{
    FetchOptions, FetchedSubscription, ProxyEndpoints, ProxyStrategy, ReqwestTransport, Transport,
    TransportRequest, TransportResponse, TransportRoute, fetch_with_fallback,
};
pub use headers::{SubscriptionMetadata, SubscriptionUsage, suggested_filename};
pub use mihomo_config::{MAX_CONFIG_BYTES, RuntimeSettings};
pub use schedule::SubscriptionSchedule;
pub use url::{SubscriptionUrl, mask_url};

/// Failures never carry a remote body, an underlying client error or a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SubscriptionError {
    #[error("invalid HTTP subscription URL")]
    InvalidUrl,
    #[error("invalid request header")]
    InvalidHeader,
    #[error("subscription timeout must be between 1 and 300 seconds")]
    InvalidTimeout,
    #[error("missing or invalid proxy endpoint")]
    InvalidProxy,
    #[error("subscription transport failed")]
    Transport,
    #[error("subscription returned HTTP {0}")]
    HttpStatus(u16),
    #[error("invalid subscription redirect")]
    InvalidRedirect,
    #[error("subscription redirect limit exceeded")]
    RedirectLimit,
    #[error("subscription exceeds the configuration byte limit")]
    TooLarge,
    #[error("invalid or unsupported subscription encoding")]
    InvalidEncoding,
    #[error("received HTML instead of a subscription")]
    HtmlResponse,
    #[error("expected proxy links, received a subscription URL")]
    SubscriptionUrl,
    #[error("expected proxy links, received a YAML profile")]
    YamlInput,
    #[error("invalid profile display name")]
    InvalidDisplayName,
    #[error("subscription has no usable nodes")]
    EmptyNodes,
    #[error("invalid or prohibited subscription profile")]
    InvalidProfile,
}

pub type Result<T> = std::result::Result<T, SubscriptionError>;
