mod common;
mod json;
mod ss;
mod ssr;
mod syntax;
#[cfg(test)]
mod tests;
mod transport;
mod trojan;
mod vless;
mod vless_xhttp;
mod vmess;

use crate::OutboundNode;
use syntax::{ShareBody, decode_base64};

fn strip_bom(text: &str) -> &str {
    text.trim_start().trim_start_matches('\u{feff}')
}

/// Parse a single VLESS (including XHTTP), `VMess`, Trojan, Shadowsocks or
/// `ShadowsocksR` URI. The short forms `ss` and `ssr` are accepted.
///
/// Incomplete settings and empty names are preserved.
/// Unsupported schemes and unreadable envelopes return `None`.
#[must_use]
pub fn parse_link(link: &str) -> Option<OutboundNode> {
    parse_line(strip_bom(link).trim())
}

/// Parse plain or Base64-encoded link subscriptions in source order.
/// Only try whole-subscription Base64 decoding if no plain lines were readable.
/// Each line supports the same schemes as [`parse_link`]. Invalid lines are
/// skipped. Duplicate nodes and names are retained.
#[must_use]
pub fn parse_subscription(subscription: &str) -> Vec<OutboundNode> {
    fn scan(text: &str) -> Vec<OutboundNode> {
        text.split(['\r', '\n'])
            .filter_map(|line| parse_line(line.trim()))
            .collect()
    }
    let text = strip_bom(subscription);
    let nodes = scan(text);
    if nodes.is_empty()
        && let Some(decoded) = decode_base64(text)
    {
        return scan(strip_bom(&decoded));
    }
    nodes
}

fn parse_line(line: &str) -> Option<OutboundNode> {
    let (scheme, payload) = line.split_once("://")?;
    if payload.is_empty()
        || line.contains(['\r', '\n'])
        || scheme.len() > "hysteria2+realm".len()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+')
    {
        return None;
    }
    let body = ShareBody::new(payload);
    Some(match scheme.to_ascii_lowercase().as_str() {
        "vless" => OutboundNode::Vless(Box::new(vless::parse(body)?)),
        "vmess" => OutboundNode::Vmess(Box::new(vmess::parse(body)?)),
        "trojan" => OutboundNode::Trojan(Box::new(trojan::parse(body)?)),
        "ss" | "shadowsocks" => OutboundNode::Ss(Box::new(ss::parse(body)?)),
        "ssr" | "shadowsocksr" => OutboundNode::Ssr(Box::new(ssr::parse(body)?)),
        _ => return None,
    })
}
