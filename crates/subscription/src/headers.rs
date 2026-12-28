use std::fmt;

use http::{HeaderMap, HeaderValue, header::CONTENT_DISPOSITION};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::url::http_url;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionUsage {
    pub upload: u64,
    pub download: u64,
    pub total: u64,
    pub expire: u64,
}

fn counter(text: &str) -> Option<u64> {
    if let Ok(n) = text.parse() {
        return Some(n);
    }
    let n = text.parse::<f64>().ok()?;
    if !n.is_finite() || n.is_sign_negative() {
        return None;
    }
    // A float-to-integer cast saturates on overflow. Parse the truncated
    // integer instead, keeping exact integer headers on the fast path above.
    format!("{:.0}", n.trunc()).parse().ok()
}

impl SubscriptionUsage {
    /// Prefer the canonical header to storage-provider metadata variants.
    #[must_use]
    pub fn from_headers(headers: &HeaderMap) -> Option<Self> {
        let canonical = headers.get_all("subscription-userinfo").iter();
        // HeaderMap normalizes header names to lowercase.
        let prefixed = headers.iter().filter_map(|(name, value)| {
            name.as_str()
                .ends_with("-subscription-userinfo")
                .then_some(value)
        });
        canonical.chain(prefixed).find_map(Self::parse)
    }

    fn parse(header: &HeaderValue) -> Option<Self> {
        let mut usage = Self::default();
        let mut found = false;
        for field in header.to_str().ok()?.split(';') {
            let Some((key, value)) = field.split_once('=') else {
                continue;
            };
            let slot = match key.trim().to_ascii_lowercase().as_str() {
                "upload" => &mut usage.upload,
                "download" => &mut usage.download,
                "total" => &mut usage.total,
                "expire" => &mut usage.expire,
                _ => continue,
            };
            if let Some(value) = counter(value.trim()) {
                *slot = value;
                found = true;
            }
        }
        found.then_some(usage)
    }
}

/// Untrusted hints from the final response. A filename is a display hint,
/// never a local path or a validated profile identifier.
#[derive(Clone, PartialEq, Eq)]
pub struct SubscriptionMetadata {
    pub usage: Option<SubscriptionUsage>,
    pub suggested_filename: Option<String>,
    pub update_interval_minutes: Option<u64>,
    pub web_page_url: Option<Url>,
}

impl fmt::Debug for SubscriptionMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionMetadata")
            .field("usage", &self.usage)
            .field("update_interval_minutes", &self.update_interval_minutes)
            .finish_non_exhaustive()
    }
}

impl SubscriptionMetadata {
    #[must_use]
    pub fn from_headers(headers: &HeaderMap, final_url: &Url) -> Self {
        let text = |name: &str| headers.get(name)?.to_str().ok().map(str::trim);
        Self {
            usage: SubscriptionUsage::from_headers(headers),
            suggested_filename: suggested_filename(headers, final_url),
            update_interval_minutes: text("profile-update-interval")
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|&hours| hours > 0)
                .and_then(|hours| hours.checked_mul(60)),
            web_page_url: text("profile-web-page-url").and_then(http_url),
        }
    }
}

fn safe_name(value: &str) -> Option<String> {
    let name = value.trim();
    if matches!(name, "" | "." | "..")
        || value.contains(['/', '\\'])
        || value.contains(char::is_control)
    {
        return None;
    }
    Some(name.to_owned())
}

fn extended(value: &str) -> Option<String> {
    let (charset, rest) = value.split_once('\'')?;
    let (_, encoded) = rest.split_once('\'')?;
    if encoded.split('%').skip(1).any(|s| {
        s.as_bytes()
            .get(..2)
            .is_none_or(|pair| !pair.iter().all(u8::is_ascii_hexdigit))
    }) {
        return None;
    }
    let bytes = percent_decode_str(encoded);
    if charset.eq_ignore_ascii_case("utf-8") {
        safe_name(&bytes.decode_utf8().ok()?)
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        safe_name(&bytes.map(char::from).collect::<String>())
    } else {
        None
    }
}

fn plain(value: &str) -> Option<String> {
    let Some(quoted) = value.strip_prefix('"') else {
        return safe_name(value);
    };
    let mut name = String::new();
    let mut chars = quoted.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if chars.as_str().trim().is_empty() => return safe_name(&name),
            '"' => return None,
            '\\' => name.push(chars.next()?),
            _ => name.push(ch),
        }
    }
    None
}

fn disposition(value: &str) -> Option<String> {
    let (mut quoted, mut escaped) = (false, false);
    let parameters = value.split(|ch| {
        if escaped {
            escaped = false;
        } else if quoted && ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        } else if !quoted && ch == ';' {
            return true;
        }
        false
    });
    let mut fallback = None;
    for parameter in parameters.skip(1) {
        let Some((key, value)) = parameter.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("filename*") {
            if let Some(name) = extended(value.trim()) {
                return Some(name);
            }
        } else if key.trim().eq_ignore_ascii_case("filename") && fallback.is_none() {
            fallback = plain(value.trim());
        }
    }
    fallback
}

/// Prefer RFC 5987, then ordinary filename parameters, then the URL leaf.
#[must_use]
pub fn suggested_filename(headers: &HeaderMap, final_url: &Url) -> Option<String> {
    headers
        .get(CONTENT_DISPOSITION)
        .and_then(|value| std::str::from_utf8(value.as_bytes()).ok())
        .and_then(disposition)
        .or_else(|| {
            let leaf = final_url.path_segments()?.next_back()?;
            safe_name(&percent_decode_str(leaf).decode_utf8().ok()?)
        })
}
