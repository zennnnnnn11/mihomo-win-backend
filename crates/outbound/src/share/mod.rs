mod anytls;
mod common;
mod http;
mod hysteria;
mod hysteria2;
mod json;
mod mieru;
mod naive;
mod socks;
mod ss;
mod ssr;
mod syntax;
#[cfg(test)]
mod tests;
mod tls;
mod transport;
mod trojan;
mod tuic;
mod vless;
mod vless_xhttp;
mod vmess;
mod wireguard;

use crate::OutboundNode;
use syntax::{ShareBody, decode_base64};

fn strip_bom(text: &str) -> &str {
    text.trim_start().trim_start_matches('\u{feff}')
}

/// Parse one proxy URI, returning the first endpoint of a multi-port Mieru link.
///
/// Supported schemes are case-insensitive.
///
/// - `vless` (including XHTTP), `vmess`, `trojan`, `ss`, `shadowsocks`, `ssr`, `shadowsocksr`
/// - `hy`, `hysteria`, `hy2`, `hysteria2`, `hy2+realm`, `hysteria2+realm`, `tuic`, `anytls`
/// - `socks`, `socks5`, `socks5h`, `socks5+tls`, `http`, `https`
/// - `mieru`, `mierus`, `wg`, `wireguard`, `naive+https`, `naive+quic`
///
/// Naive uses the scheme to select its protocol. For `WireGuard`,
/// `amnezia-wg-option` accepts a percent-encoded JSON object.
///
/// Incomplete settings and empty names are preserved.
/// Unsupported schemes and unreadable envelopes return `None`.
#[must_use]
pub fn parse_link(link: &str) -> Option<OutboundNode> {
    parse_line(strip_bom(link).trim())?.next()
}

/// Decode one Base64 envelope so callers can inspect the contents before
/// scanning for links. The returned text may contain credentials.
#[must_use]
pub fn decode_base64_subscription(input: &str) -> Option<String> {
    decode_base64(strip_bom(input))
}

/// Parse plain or Base64-encoded link subscriptions in source order.
/// Only try whole-subscription Base64 decoding if no plain lines were readable.
/// Each line supports [all schemes accepted by `parse_link`](parse_link).
/// Both `mieru` and `mierus` expand all endpoints in place. Invalid lines are
/// skipped. Duplicate nodes and names are retained.
#[must_use]
pub fn parse_subscription(subscription: &str) -> Vec<OutboundNode> {
    fn scan(text: &str) -> Vec<OutboundNode> {
        text.split(['\r', '\n'])
            .filter_map(|line| parse_line(line.trim()))
            .flatten()
            .collect()
    }
    let text = strip_bom(subscription);
    let nodes = scan(text);
    if nodes.is_empty()
        && let Some(decoded) = decode_base64_subscription(text)
    {
        return scan(strip_bom(&decoded));
    }
    nodes
}

fn parse_line(line: &str) -> Option<impl Iterator<Item = OutboundNode> + use<>> {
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
    let scheme = scheme.to_ascii_lowercase();
    let (single, multiple) = match scheme.as_str() {
        "mieru" | "mierus" => (None, Some(mieru::parse(body)?)),
        _ => (Some(parse_single(&scheme, body)?), None),
    };
    let endpoints = multiple
        .into_iter()
        .flatten()
        .map(|node| OutboundNode::Mieru(Box::new(node)));
    Some(single.into_iter().chain(endpoints))
}

fn parse_single(scheme: &str, body: ShareBody<'_>) -> Option<OutboundNode> {
    Some(match scheme {
        "vless" => OutboundNode::Vless(Box::new(vless::parse(body)?)),
        "vmess" => OutboundNode::Vmess(Box::new(vmess::parse(body)?)),
        "trojan" => OutboundNode::Trojan(Box::new(trojan::parse(body)?)),
        "ss" | "shadowsocks" => OutboundNode::Ss(Box::new(ss::parse(body)?)),
        "ssr" | "shadowsocksr" => OutboundNode::Ssr(Box::new(ssr::parse(body)?)),
        "hy" | "hysteria" => OutboundNode::Hysteria(Box::new(hysteria::parse(body)?)),
        "hy2" | "hysteria2" | "hy2+realm" | "hysteria2+realm" => OutboundNode::Hysteria2(Box::new(
            hysteria2::parse(body, scheme.ends_with("+realm"))?,
        )),
        "tuic" => OutboundNode::Tuic(Box::new(tuic::parse(body)?)),
        "anytls" => OutboundNode::Anytls(Box::new(anytls::parse(body)?)),
        "socks" | "socks5" | "socks5h" | "socks5+tls" => OutboundNode::Socks5(Box::new(
            socks::parse(body, scheme == "socks", scheme == "socks5+tls")?,
        )),
        "http" | "https" => OutboundNode::Http(Box::new(http::parse(body, scheme == "https")?)),
        "wg" | "wireguard" => OutboundNode::WireGuard(Box::new(wireguard::parse(body)?)),
        "naive+https" | "naive+quic" => OutboundNode::Naive(Box::new(naive::parse(
            body,
            scheme.strip_prefix("naive+")?,
        )?)),
        _ => return None,
    })
}
