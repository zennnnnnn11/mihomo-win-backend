//! Read-only inspection of a candidate, before private controller injection.

use crate::{Result, yaml};
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveTun {
    pub interface: TunInterface,
    pub auto_route: bool,
    pub exclusions: Vec<(IpAddr, u8)>,
    pub local_dns: Option<LocalDnsTarget>,
}

/// The expected adapter identity and assigned address families.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TunInterface {
    pub enabled: bool,
    pub device: String,
    pub ipv4_enabled: bool,
    pub ipv6_enabled: bool,
}

impl std::ops::Deref for EffectiveTun {
    type Target = TunInterface;

    fn deref(&self) -> &Self::Target {
        &self.interface
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalDnsTarget {
    pub source: IpAddr,
    pub peer: SocketAddr,
}

/// Extract the structural expectations and optional local DNS peer in one parse.
/// Omit the probe on ambiguous input. This does not authorize a candidate.
///
/// # Errors
/// Returns the compiler's YAML mapping and resource limit errors.
pub fn effective_tun(candidate: &[u8]) -> Result<EffectiveTun> {
    let root = Value::Object(yaml::parse(candidate)?);
    let tun = &root["tun"];
    let enabled = matches!(tun.get("enable"), Some(Value::Bool(true)));
    let device = match tun["device"].as_str() {
        Some(name) if !name.trim().is_empty() => name.to_owned(),
        Some(_) | None => "Meta".to_owned(),
    };
    let mut exclusions = Vec::new();
    for (key, family) in [
        ("route-exclude-address", None),
        ("inet4-route-exclude-address", Some(true)),
        ("inet6-route-exclude-address", Some(false)),
    ] {
        exclusions.extend(
            prefixes(&tun[key]).filter(|(ip, _)| family.is_none_or(|v4| v4 == ip.is_ipv4())),
        );
    }

    // v1.19.36 supplies a default IPv6 prefix unless the list is explicitly cleared.
    let ipv6_enabled = enabled
        && default_on(&root, "ipv6")
        && tun
            .get("inet6-address")
            .is_none_or(|list| prefixes(list).any(|(addr, _)| addr.is_ipv6()));
    let fake = match root["dns"]
        .get("fake-ip-range")
        .filter(|range| range.as_str() != Some(""))
    {
        None => Some(Ipv4Addr::new(198, 18, 0, 1)),
        Some(value) => ipv4_prefix(value),
    };
    let explicit = tun.get("inet4-address");
    let ipv4_enabled = enabled
        && (fake.is_some()
            || explicit.is_some_and(|list| prefixes(list).any(|(addr, _)| addr.is_ipv4())));
    Ok(EffectiveTun {
        interface: TunInterface {
            enabled,
            device,
            ipv4_enabled,
            ipv6_enabled,
        },
        auto_route: default_on(tun, "auto-route"),
        exclusions,
        local_dns: if enabled {
            local_dns(&root, fake)
        } else {
            None
        },
    })
}

fn default_on(section: &Value, key: &str) -> bool {
    matches!(section.get(key), None | Some(Value::Bool(true)))
}

fn prefix(value: &Value) -> Option<(IpAddr, u8)> {
    let (address, length) = value.as_str()?.split_once('/')?;
    let ip = address.parse::<IpAddr>().ok()?;
    let len = length.parse::<u8>().ok()?;
    (length.bytes().all(|b| b.is_ascii_digit()) && len <= if ip.is_ipv4() { 32 } else { 128 })
        .then_some((ip, len))
}

fn prefixes(list: &Value) -> impl Iterator<Item = (IpAddr, u8)> {
    list.as_array().into_iter().flatten().filter_map(prefix)
}

fn ipv4_prefix(value: &Value) -> Option<Ipv4Addr> {
    match prefix(value)? {
        (IpAddr::V4(ip), _) => Some(ip),
        (IpAddr::V6(_), _) => None,
    }
}

fn localhost_unmodified(root: &Value) -> bool {
    let Some(hosts) = root.get("hosts") else {
        return true;
    };
    let Some(entries) = hosts.as_object() else {
        return false;
    };
    entries.iter().all(|(name, value)| {
        let host = name.trim_end_matches('.').trim_start_matches("+.");
        if !host.eq_ignore_ascii_case("localhost") {
            return true;
        }
        match value {
            Value::Array(ips) => !ips.is_empty() && ips.iter().all(|ip| ip == "127.0.0.1"),
            _ => value == "127.0.0.1",
        }
    })
}

fn hijacks(rule: &Value, peer: SocketAddr) -> bool {
    let Some(rule) = rule.as_str() else {
        return false;
    };
    let address = match rule.split_once("://") {
        Some(("tcp" | "udp", address)) => address,
        Some(_) => return false,
        None => rule,
    };
    address == "any:53"
        || address.parse::<SocketAddr>().is_ok_and(|socket| {
            socket == peer || (socket.ip().is_unspecified() && socket.port() == 53)
        })
}

fn local_dns(root: &Value, fake: Option<Ipv4Addr>) -> Option<LocalDnsTarget> {
    let dns = &root["dns"];
    if (root.get("dns").is_some() && !dns.is_object())
        || !default_on(dns, "enable")
        || !default_on(dns, "use-hosts")
        || !localhost_unmodified(root)
    {
        return None;
    }
    let tun = &root["tun"];
    let ip = if let Some(list) = tun.get("inet4-address") {
        let [only] = list.as_array()?.as_slice() else {
            return None;
        };
        let (IpAddr::V4(ip), 30) = prefix(only)? else {
            return None;
        };
        // The pinned core derives its IPv4 /30 from fake-ip-range. Never
        // choose between conflicting explicit sources on a privileged probe.
        if dns.get("fake-ip-range").is_some() && fake != Some(ip) {
            return None;
        }
        ip
    } else {
        fake?
    };
    // Source and peer must be the two usable hosts of one aligned private /30.
    // All permitted blocks end on /30 boundaries.
    let private =
        ip.is_private() || matches!(ip.octets(), [198, 18..=19, ..] | [100, 64..=127, ..]);
    if !private || ip.to_bits() & 3 != 1 {
        return None;
    }
    let peer = SocketAddr::from((Ipv4Addr::from(ip.to_bits() + 1), 53));
    tun["dns-hijack"]
        .as_array()?
        .iter()
        .any(|rule| hijacks(rule, peer))
        .then_some(LocalDnsTarget {
            source: ip.into(),
            peer,
        })
}
