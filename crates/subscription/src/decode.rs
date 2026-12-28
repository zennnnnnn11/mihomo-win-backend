use std::fmt;

use granit_parser::{Event, Parser};
use mihomo_config::{ConfigError, compile, parse_mapping};
use serde::{Deserialize, Serialize};

use crate::{MAX_CONFIG_BYTES, Result, RuntimeSettings, SubscriptionError as Error, synthesize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    ClashYaml,
    ClashProxiesFragment,
    ShareLinks,
}

pub struct DecodedSubscription {
    pub kind: SourceKind,
    pub yaml: Vec<u8>,
}

impl fmt::Debug for DecodedSubscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedSubscription")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl From<ConfigError> for Error {
    fn from(error: ConfigError) -> Self {
        match error {
            ConfigError::TooLarge => Self::TooLarge,
            _ => Self::InvalidProfile,
        }
    }
}

fn is_mapping(text: &str) -> bool {
    // Inspect the root after StreamStart and DocumentStart. Once a mapping
    // starts, never reinterpret malformed YAML or embedded URLs as links.
    matches!(
        Parser::new_from_str_with_options(
            text,
            granit_parser::options! {
                emit_comments: false,
            }
        )
        .nth(2),
        Some(Ok((Event::MappingStart(..), _)))
    )
}

fn is_html(text: &str) -> bool {
    ["<!doctype", "<html"].iter().any(|prefix| {
        text.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    })
}

/// Decode a bounded, decompressed body. Complete profiles retain comments,
/// whitespace and original line endings. Only the initial UTF-8 BOM is removed.
/// Compilation validates the candidate without baking settings into storage.
///
/// # Errors
/// Rejects oversize, non-UTF-8, HTML, empty, malformed or policy-denied input.
pub fn decode_subscription(
    bytes: &[u8],
    settings: &RuntimeSettings,
) -> Result<DecodedSubscription> {
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(Error::TooLarge);
    }
    let raw = std::str::from_utf8(bytes).map_err(|_| Error::InvalidEncoding)?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let text = raw.trim();
    if is_html(text) {
        return Err(Error::HtmlResponse);
    }
    let (kind, yaml) = if is_mapping(raw) {
        let root = parse_mapping(raw.as_bytes())?;
        if !root.contains_key("proxies") && !root.contains_key("proxy-providers") {
            return Err(Error::EmptyNodes);
        }
        if ["proxies", "proxy-groups", "rules"]
            .iter()
            .any(|&key| root.get(key).is_some_and(|v| !v.is_array()))
        {
            return Err(Error::InvalidProfile);
        }
        if root.contains_key("proxy-groups") || root.contains_key("rules") {
            (SourceKind::ClashYaml, raw.as_bytes().to_owned())
        } else {
            (
                SourceKind::ClashProxiesFragment,
                synthesize::fragment(root)?,
            )
        }
    } else {
        let nodes = mihomo_outbound::parse_subscription(text);
        (SourceKind::ShareLinks, synthesize::links(nodes)?)
    };
    compile(&yaml, settings, None)?;
    Ok(DecodedSubscription { kind, yaml })
}
