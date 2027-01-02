//! Normalize generated group members without rewriting the stored source.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::{
    ConfigError, Result,
    yaml::{self, Mapping},
};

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
        return Err(ConfigError::NoProxies);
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
                    | "PASS-RULE"
                    | "COMPATIBLE"
                    | "GLOBAL"
                    | "Proxy"
                    | "Auto"
                    | "节点选择"
                    | "自动测速"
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

fn normalize_nodes(nodes: &mut [Value]) -> Result<Vec<String>> {
    let mut names = Vec::with_capacity(nodes.len());
    for (i, node) in nodes.iter().enumerate() {
        let protocol = node
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && !s.contains(char::is_control))
            .ok_or(ConfigError::Policy("proxy type or name"))?;
        let name = match node.get("name") {
            Some(Value::String(name)) => name.as_str(),
            None | Some(Value::Null) => "",
            _ => return Err(ConfigError::Policy("proxy type or name")),
        };
        names.push(clean(name, protocol, i));
    }
    let names = normalize(names)?;
    for (node, name) in nodes.iter_mut().zip(&names) {
        let Value::Object(map) = node else {
            return Err(ConfigError::Policy("proxy type or name"));
        };
        map.insert("name".into(), Value::String(name.clone()));
    }

    Ok(names)
}

// Match the outbound constructors in v1.19.36 adapter/parser.go. Routing
// primitives (direct, reject, dns and rematch) are not upstream nodes.
fn outbound(kind: &str) -> bool {
    matches!(
        kind,
        "ss" | "ssr"
            | "socks5"
            | "http"
            | "vmess"
            | "vless"
            | "snell"
            | "trojan"
            | "hysteria"
            | "hysteria2"
            | "wireguard"
            | "tuic"
            | "shadowquic"
            | "gost-relay"
            | "ssh"
            | "mieru"
            | "anytls"
            | "sudoku"
            | "masque"
            | "trusttunnel"
            | "naive"
            | "openvpn"
            | "tailscale"
            | "zerotier"
            | "easytier"
    )
}

fn information(name: &str) -> bool {
    [
        "剩余流量",
        "流量剩余",
        "套餐剩余",
        "距离下次",
        "官网：",
        "官网:",
        "套餐到期",
        "到期时间",
        "流量重置",
        "官网地址",
        "订阅到期",
        "下次重置",
        "过期时间",
        "有效期至",
    ]
    .iter()
    .any(|marker| name.contains(marker))
        || [
            "traffic left",
            "remaining traffic",
            "expire date",
            "expires:",
            "reset in",
        ]
        .iter()
        .any(|marker| {
            name.trim_start()
                .get(..marker.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(marker))
        })
}

pub(super) fn extract(mut root: Mapping) -> Result<Mapping> {
    let Some(Value::Array(mut nodes)) = root.remove("proxies") else {
        return Err(ConfigError::NoProxies);
    };
    nodes.retain(|node| {
        node["type"].as_str().is_some_and(outbound)
            && !node["name"].as_str().is_some_and(information)
    });
    let names = normalize_nodes(&mut nodes)?;
    // Never silently drop a hop or repoint a discarded group at our selector.
    let members: HashSet<_> = names.iter().map(String::as_str).collect();
    for node in &nodes {
        for (key, value) in node.as_object().ok_or(ConfigError::Policy("proxy"))? {
            if crate::policy::field(key) == "dialer-proxy"
                && !value.as_str().is_some_and(|target| {
                    matches!(
                        target,
                        "" | "DIRECT"
                            | "REJECT"
                            | "REJECT-DROP"
                            | "PASS"
                            | "PASS-RULE"
                            | "COMPATIBLE"
                    ) || members.contains(target)
                })
            {
                return Err(ConfigError::Policy("proxy.dialer-proxy"));
            }
        }
    }
    let mut base = yaml::parse(crate::DESKTOP_BASE_YAML.as_bytes())?;
    base.insert("proxies".into(), Value::Array(nodes));
    Ok(base)
}

// Preserve the existing subscription fragment routing, but synthesize it
// only in memory. A local document without rules is still a complete profile.
pub(super) fn complete(root: &mut Mapping) -> Result<()> {
    let nodes = root
        .get_mut("proxies")
        .and_then(Value::as_array_mut)
        .ok_or(ConfigError::NoProxies)?;
    let names = normalize_nodes(nodes)?;
    let choices: Vec<_> = ["Auto", "DIRECT"]
        .into_iter()
        .chain(names.iter().map(String::as_str))
        .collect();
    root.insert(
        "proxy-groups".into(),
        json!([
            {"name":"Proxy", "type":"select", "proxies":choices},
            {"name":"Auto", "type":"url-test", "url":"https://www.gstatic.com/generate_204",
             "interval":300, "tolerance":50, "proxies":names},
        ]),
    );
    root.insert(
        "rules".into(),
        json!([
            "DOMAIN-SUFFIX,local,DIRECT",
            "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
            "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
            "IP-CIDR,172.16.0.0/12,DIRECT,no-resolve",
            "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
            "IP-CIDR6,::1/128,DIRECT,no-resolve",
            "IP-CIDR6,fc00::/7,DIRECT,no-resolve",
            "MATCH,Proxy",
        ]),
    );
    Ok(())
}
