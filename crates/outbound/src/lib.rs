//! Strongly typed outbound configuration for mihomo v1.19.36.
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
pub use share::{parse_link, parse_subscription};

impl SsNode {
    /// Set both the plugin selector and its matching options.
    #[must_use]
    pub fn with_plugin(mut self, options: SsPluginOptions) -> Self {
        self.plugin = Some(options.plugin().into());
        self.plugin_opts = Some(options);
        self
    }
}
