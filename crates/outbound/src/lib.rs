//! Strongly typed outbound configuration for mihomo v1.19.36.
//!
//! [`parse_link`] reads one URI and [`parse_subscription`] expands a plain
//! or Base64 subscription. They support VLESS, `VMess`, Trojan, Shadowsocks,
//! `ShadowsocksR`, Hysteria, Hysteria 2 (including realm), TUIC, `AnyTLS`,
//! SOCKS5, HTTP(S), Mieru, `WireGuard` and Naive. See [`parse_link`] for all
//! scheme aliases, including `naive+https` and `naive+quic`.
//!
//! Use `None` to omit a key and `Some` to send a value, including an empty one.
//! Models can represent incomplete configurations. The Go decoder enforces
//! required fields and constructors validate combinations. Serialized documents
//! contain credentials, even though model debug output redacts all fields.
//!
//! ```
//! use mihomo_outbound::{DirectNode, OutboundNode, to_proxies_yaml};
//!
//! let node = OutboundNode::Direct(Box::new(DirectNode {
//!     name: Some("本地 🚀".into()),
//!     ..DirectNode::default()
//! }));
//! assert_eq!(to_proxies_yaml(&[node])?, "proxies: [{\"type\":\"direct\",\"name\":\"本地 🚀\"}]\n");
//! # Ok::<(), mihomo_outbound::OutboundError>(())
//! ```

#![forbid(unsafe_code)]

// Even names, headers and URLs may contain secrets. Never format a field.
macro_rules! redacted_debug {
    ($($model:ident),+ $(,)?) => {
        $(
            impl std::fmt::Debug for $model {
                fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str(concat!(stringify!($model), " { <redacted> }"))
                }
            }
        )+
    };
}

mod models;
mod serialization;
mod share;
#[cfg(test)]
mod tests;

pub use models::*;
pub use serialization::{OutboundError, to_json, to_proxies_json, to_proxies_yaml};
pub use share::{decode_base64_subscription, parse_link, parse_subscription};

impl SsNode {
    /// Set both the plugin selector and its matching options.
    #[must_use]
    pub fn with_plugin(mut self, options: SsPluginOptions) -> Self {
        self.plugin = Some(options.plugin().into());
        self.plugin_opts = Some(options);
        self
    }
}
