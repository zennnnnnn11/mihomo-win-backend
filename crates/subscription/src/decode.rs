use std::fmt;

use granit_parser::{Event, Parser};
use mihomo_config::{
    ConfigError, ConfigName, ProfileMode, compile_profile, parse_mapping, synthesize_profile,
};
use mihomo_outbound::{
    OutboundNode, decode_base64_subscription, parse_subscription, to_proxies_yaml,
};
use serde::{Deserialize, Serialize};

use crate::{MAX_CONFIG_BYTES, Result, RuntimeSettings, SubscriptionError as Error};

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
            ConfigError::NoProxies => Self::EmptyNodes,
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

fn synthesize_links(nodes: &[OutboundNode]) -> Result<Vec<u8>> {
    if nodes.is_empty() {
        return Err(Error::EmptyNodes);
    }
    let proxies = to_proxies_yaml(nodes).map_err(|_| Error::InvalidProfile)?;
    Ok(synthesize_profile(proxies.as_bytes())?.into_bytes())
}

/// Complete, unlayered YAML generated from a local paste. Contains credentials.
pub struct DecodedShareLinks {
    pub yaml: Vec<u8>,
}

impl fmt::Debug for DecodedShareLinks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedShareLinks").finish_non_exhaustive()
    }
}

impl DecodedShareLinks {
    /// Use the first normalized node title when no name was supplied. Never
    /// promote an embedded link from a decoded fragment into the profile index.
    /// # Errors
    /// Rejects a link as an explicit title or a malformed generated profile.
    pub fn display_name(&self, requested: Option<&str>, name: &ConfigName) -> Result<String> {
        if let Some(title) = requested.map(str::trim).filter(|s| !s.is_empty()) {
            if title.contains("://") || title.contains(char::is_control) {
                return Err(Error::InvalidDisplayName);
            }
            return Ok(title.to_owned());
        }
        let root = parse_mapping(&self.yaml)?;
        let first = root
            .get("proxies")
            .and_then(|nodes| nodes.get(0))
            .and_then(|node| node.get("name"))
            .and_then(|title| title.as_str())
            .ok_or(Error::EmptyNodes)?;
        if first.contains("://") || first.chars().count() > 128 {
            return Ok(name.as_str().trim_end_matches(".yaml").to_owned());
        }
        Ok(first.to_owned())
    }
}

/// Parse a local plain or Base64 link list without fetching any URLs.
/// # Errors
/// Rejects oversized input, documents, subscription addresses and unusable nodes.
pub fn decode_share_links(bytes: &[u8], settings: &RuntimeSettings) -> Result<DecodedShareLinks> {
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(Error::TooLarge);
    }
    let raw = std::str::from_utf8(bytes).map_err(|_| Error::InvalidEncoding)?;
    // A colon cannot occur in a Base64 envelope. Inspect decoded documents
    // before the tolerant line scanner can pick up embedded URLs.
    let decoded = if raw.contains("://") {
        None
    } else {
        decode_base64_subscription(raw)
    };
    let text = decoded
        .as_deref()
        .unwrap_or(raw)
        .trim_start()
        .trim_start_matches('\u{feff}')
        .trim();
    if is_html(text) {
        return Err(Error::HtmlResponse);
    }
    if is_mapping(text) {
        return Err(Error::YamlInput);
    }
    if !text.contains("://") {
        return Err(Error::EmptyNodes);
    }
    let nodes = parse_subscription(text);
    if !text.contains(['\r', '\n'])
        && let [OutboundNode::Http(node)] = nodes.as_slice()
        && (node.port.is_none()
            || url::Url::parse(text).is_ok_and(|url| !matches!(url.path(), "" | "/")))
    {
        return Err(Error::SubscriptionUrl);
    }
    let yaml = synthesize_links(&nodes)?;
    compile_profile(&yaml, ProfileMode::ExtractNodes, false, settings, None)?;
    Ok(DecodedShareLinks { yaml })
}

/// Decode a bounded, decompressed body. Preserve every byte of YAML input,
/// including the BOM. Only share links need a generated YAML source.
/// Compilation validates the candidate without baking settings into storage.
///
/// # Errors
/// Rejects oversize, non-UTF-8, HTML, empty, malformed or policy-denied input.
pub fn decode_subscription(
    bytes: &[u8],
    settings: &RuntimeSettings,
) -> Result<DecodedSubscription> {
    decode(bytes, settings, ProfileMode::Preserve)
}

pub(super) fn decode(
    bytes: &[u8],
    settings: &RuntimeSettings,
    mode: ProfileMode,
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
        if mode == ProfileMode::Preserve
            && ["proxies", "proxy-groups", "rules"].iter().any(|&key| {
                root.get(key)
                    .is_some_and(|v| !(v.is_array() || key == "proxies" && v.is_null()))
            })
        {
            return Err(Error::InvalidProfile);
        }
        let kind = if root.contains_key("proxy-groups")
            || root.contains_key("rules")
            || root
                .get("proxy-providers")
                .is_some_and(|v| v.as_object().is_some_and(|p| !p.is_empty()))
        {
            SourceKind::ClashYaml
        } else {
            SourceKind::ClashProxiesFragment
        };
        (kind, bytes.to_owned())
    } else {
        (
            SourceKind::ShareLinks,
            synthesize_links(&parse_subscription(text))?,
        )
    };
    compile_profile(
        &yaml,
        mode,
        kind == SourceKind::ClashProxiesFragment,
        settings,
        None,
    )?;
    Ok(DecodedSubscription { kind, yaml })
}
