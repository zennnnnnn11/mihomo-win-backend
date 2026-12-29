use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use mihomo_outbound::{OutboundNode, to_proxies_yaml};
use serde_json::{Map, Value};

use crate::{MAX_CONFIG_BYTES, Result, SubscriptionError as Error};

// Keep the generated models unchanged. Matching exhaustively also forces
// future protocol additions to supply their canonical fallback label.
fn identity(node: &mut OutboundNode) -> (&'static str, &mut Option<String>) {
    match node {
        OutboundNode::Ss(node) => ("ss", &mut node.name),
        OutboundNode::Ssr(node) => ("ssr", &mut node.name),
        OutboundNode::Socks5(node) => ("socks5", &mut node.name),
        OutboundNode::Http(node) => ("http", &mut node.name),
        OutboundNode::Vmess(node) => ("vmess", &mut node.name),
        OutboundNode::Vless(node) => ("vless", &mut node.name),
        OutboundNode::Snell(node) => ("snell", &mut node.name),
        OutboundNode::Trojan(node) => ("trojan", &mut node.name),
        OutboundNode::Hysteria(node) => ("hysteria", &mut node.name),
        OutboundNode::Hysteria2(node) => ("hysteria2", &mut node.name),
        OutboundNode::WireGuard(node) => ("wireguard", &mut node.name),
        OutboundNode::Tuic(node) => ("tuic", &mut node.name),
        OutboundNode::ShadowQuic(node) => ("shadowquic", &mut node.name),
        OutboundNode::GostRelay(node) => ("gost-relay", &mut node.name),
        OutboundNode::Direct(node) => ("direct", &mut node.name),
        OutboundNode::Dns(node) => ("dns", &mut node.name),
        OutboundNode::Reject(node) => ("reject", &mut node.name),
        OutboundNode::Rematch(node) => ("rematch", &mut node.name),
        OutboundNode::Ssh(node) => ("ssh", &mut node.name),
        OutboundNode::Mieru(node) => ("mieru", &mut node.name),
        OutboundNode::Anytls(node) => ("anytls", &mut node.name),
        OutboundNode::Sudoku(node) => ("sudoku", &mut node.name),
        OutboundNode::Masque(node) => ("masque", &mut node.name),
        OutboundNode::TrustTunnel(node) => ("trusttunnel", &mut node.name),
        OutboundNode::Naive(node) => ("naive", &mut node.name),
        OutboundNode::OpenVpn(node) => ("openvpn", &mut node.name),
        OutboundNode::Tailscale(node) => ("tailscale", &mut node.name),
        OutboundNode::ZeroTier(node) => ("zerotier", &mut node.name),
        OutboundNode::EasyTier(node) => ("easytier", &mut node.name),
    }
}

fn clean(name: &str, protocol: &str, index: usize) -> String {
    let mut name = name.to_owned();
    name.retain(|ch| {
        !ch.is_control() && !matches!(ch, '\u{2028}' | '\u{2029}' | '\u{fffe}' | '\u{ffff}')
    });
    let trimmed = name.trim();
    if trimmed.is_empty() {
        format!("{protocol}-{}", index + 1)
    } else if trimmed.len() == name.len() {
        name
    } else {
        trimmed.to_owned()
    }
}

fn normalize(mut names: Vec<String>) -> Result<Vec<String>> {
    if names.is_empty() {
        return Err(Error::EmptyNodes);
    }
    // Reserve even later original names before allocating suffixes. Track
    // the next suffix per base to keep long runs of duplicates linear.
    let originals: HashSet<_> = names.iter().map(String::as_str).collect();
    let mut next = HashMap::new();
    let mut replacements = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let suffix = next.entry(name.as_str()).or_insert_with(|| {
            usize::from(matches!(
                name.as_str(),
                "DIRECT"
                    | "REJECT"
                    | "REJECT-DROP"
                    | "PASS"
                    | "COMPATIBLE"
                    | "GLOBAL"
                    | "Proxy"
                    | "Auto"
            ))
        });
        if *suffix == 0 {
            *suffix = 2;
            continue;
        }
        // Generated names cannot collide across bases: the last '-' separates
        // the base from its monotonically increasing decimal suffix.
        loop {
            let candidate = format!("{name}-{suffix}");
            *suffix += 1;
            if !originals.contains(candidate.as_str()) {
                replacements.push((index, candidate));
                break;
            }
        }
    }
    for (index, name) in replacements {
        names[index] = name;
    }
    Ok(names)
}

pub(super) fn links(mut nodes: Vec<OutboundNode>) -> Result<Vec<u8>> {
    let names = normalize(
        nodes
            .iter_mut()
            .enumerate()
            .map(|(i, node)| {
                let (protocol, name) = identity(node);
                clean(name.as_deref().unwrap_or_default(), protocol, i)
            })
            .collect(),
    )?;
    for (node, name) in nodes.iter_mut().zip(&names) {
        *identity(node).1 = Some(name.clone());
    }
    let yaml = to_proxies_yaml(&nodes).map_err(|_| Error::InvalidProfile)?;
    complete(yaml, &names)
}

// JSON flow values avoid quoting ambiguities. Escape the additional
// non-printable characters and line breaks recognized by YAML.
fn flow(value: &Value) -> Result<String> {
    let json = serde_json::to_string(value).map_err(|_| Error::InvalidProfile)?;
    let mut yaml = String::new();
    let mut start = 0;
    for (offset, ch) in json.char_indices().filter(|&(_, ch)| {
        matches!(
            ch,
            '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}' | '\u{fffe}' | '\u{ffff}'
        )
    }) {
        yaml.push_str(&json[start..offset]);
        write!(yaml, "\\u{:04x}", u32::from(ch)).map_err(|_| Error::InvalidProfile)?;
        start = offset + ch.len_utf8();
    }
    if start == 0 {
        return Ok(json);
    }
    yaml.push_str(&json[start..]);
    Ok(yaml)
}

pub(super) fn fragment(mut root: Map<String, Value>) -> Result<Vec<u8>> {
    let nodes = root
        .get_mut("proxies")
        .and_then(Value::as_array_mut)
        .ok_or(Error::EmptyNodes)?;
    let mut names = Vec::with_capacity(nodes.len());
    for (i, node) in nodes.iter().enumerate() {
        let protocol = node
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && !s.contains(char::is_control))
            .ok_or(Error::InvalidProfile)?;
        let name = match node.get("name") {
            Some(Value::String(name)) => name.as_str(),
            None | Some(Value::Null) => "",
            _ => return Err(Error::InvalidProfile),
        };
        names.push(clean(name, protocol, i));
    }
    let names = normalize(names)?;
    for (node, name) in nodes.iter_mut().zip(&names) {
        let Value::Object(map) = node else {
            return Err(Error::InvalidProfile);
        };
        map.insert("name".into(), Value::String(name.clone()));
    }

    // Re-emit the resolved mapping so flow roots, aliases and explicit YAML
    // document terminators work without splicing text into the input.
    let mut yaml = String::new();
    for (key, value) in root {
        if key == "proxies" {
            yaml.push_str("proxies");
        } else {
            yaml.push_str(&flow(&Value::String(key))?);
        }
        yaml.push_str(": ");
        yaml.push_str(&flow(&value)?);
        yaml.push('\n');
        if yaml.len() > MAX_CONFIG_BYTES {
            return Err(Error::TooLarge);
        }
    }
    complete(yaml, &names)
}

fn complete(mut yaml: String, names: &[String]) -> Result<Vec<u8>> {
    let members = serde_json::to_string(names).map_err(|_| Error::InvalidProfile)?;
    let select: Vec<_> = ["Auto", "DIRECT"]
        .into_iter()
        .chain(names.iter().map(String::as_str))
        .collect();
    let choices = serde_json::to_string(&select).map_err(|_| Error::InvalidProfile)?;
    let routing = format!(
        r#"proxy-groups:
  - name: Proxy
    type: select
    proxies: {choices}
  - name: Auto
    type: url-test
    url: "https://www.gstatic.com/generate_204"
    interval: 300
    tolerance: 50
    proxies: {members}
rules:
  - DOMAIN-SUFFIX,local,DIRECT
  - IP-CIDR,127.0.0.0/8,DIRECT,no-resolve
  - IP-CIDR,10.0.0.0/8,DIRECT,no-resolve
  - IP-CIDR,172.16.0.0/12,DIRECT,no-resolve
  - IP-CIDR,192.168.0.0/16,DIRECT,no-resolve
  - IP-CIDR6,::1/128,DIRECT,no-resolve
  - IP-CIDR6,fc00::/7,DIRECT,no-resolve
  - MATCH,Proxy
"#
    );
    if yaml.len() + routing.len() > MAX_CONFIG_BYTES {
        return Err(Error::TooLarge);
    }
    yaml.push_str(&routing);
    Ok(yaml.into_bytes())
}
