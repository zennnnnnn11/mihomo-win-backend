use std::{
    borrow::Cow,
    collections::BTreeSet,
    net::{IpAddr, SocketAddr},
};

use mihomo_contract::{config::reserved_device_stem, controller::valid_dns};
use serde_json::{Value, json};
use url::Url;

use crate::{ConfigError::Policy as Denied, Policy, Result, yaml::Mapping};

fn section<'a>(root: &'a mut Mapping, key: &'static str) -> Result<&'a mut Mapping> {
    root.entry(key)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(Denied(key))
}

// Restrict paths to private, provisioned subtrees. No absolute/UNC paths,
// backslashes, ADS, DOS devices, 8.3 aliases or Win32 trailing-dot folding.
fn safe_path(path: &str, file: bool) -> bool {
    if path.len() > 200 {
        return false;
    }
    let path = path.strip_prefix("./").unwrap_or(path);
    let Some((dir, rest)) = path.split_once('/') else {
        return false;
    };
    if dir != "providers" && (file || !matches!(dir, "proxies" | "rules")) {
        return false;
    }
    rest.split('/').all(|part| {
        let stem = part.split('.').next().unwrap_or_default();
        !stem.is_empty()
            && !part.ends_with('.')
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-@!".contains(&b))
            && !reserved_device_stem(stem)
    })
}

// Mihomo's structure decoder falls back to Go EqualFold. ASCII keys also
// match long s and Kelvin sign. Proxy options may use underscores.
pub(super) fn field(key: &str) -> Cow<'_, str> {
    if !key
        .chars()
        .any(|c| c.is_ascii_uppercase() || matches!(c, '_' | '\u{017f}' | '\u{212a}'))
    {
        return Cow::Borrowed(key);
    }
    Cow::Owned(
        key.chars()
            .map(|c| match c {
                'ſ' => 's',
                '\u{212a}' => 'k',
                '_' => '-',
                _ => c.to_ascii_lowercase(),
            })
            .collect(),
    )
}

// RawConfig substructs use literal lower-case YAML tags. Check only direct
// option names here. Domain, host and protocol maps have user-defined keys.
fn struct_options(value: &Value) -> Result<()> {
    if let Some(options) = value.as_object()
        && options.keys().any(|k| field(k) != *k)
    {
        return Err(Denied("ambiguous section field"));
    }
    Ok(())
}

// Maps decoded via structure.Decode can have non-policy options with
// protocol-specific spelling. Reject collisions and shadows at this level,
// without folding identifiers or rewriting the map passed to the core.
fn decoded_options(options: &Mapping, protected: &[&str]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for key in options.keys() {
        let normalized = field(key);
        if (normalized != *key && protected.contains(&normalized.as_ref()))
            || !seen.insert(normalized)
        {
            return Err(Denied("ambiguous option field"));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Proxy,
    ProxyProvider,
    Other,
}

fn reject_local_refs(value: &Value, scope: Scope) -> Result<()> {
    match value {
        Value::Array(items) => items
            .iter()
            .try_for_each(|v| reject_local_refs(v, Scope::Other)),
        Value::Object(map) => {
            let wireguard = scope == Scope::Proxy && value["type"] == "wireguard";
            for (k, v) in map {
                match field(k).as_ref() {
                    "certificate"
                    | "client-auth-cert"
                    | "client-cert"
                    | "client-key"
                    | "ca-cert"
                    | "ca-file"
                    | "cert-file"
                    | "key-file"
                    | "file-path"
                    | "ech-key"
                    | "state-dir"
                    | "planet"
                    | "custom-certificates"
                    | "custom-certifactes" => return Err(Denied("local file reference")),
                    // Only the actual WireGuard node has an inline key. A nested
                    // map cannot grant itself the exemption by setting "type".
                    "private-key" if !wireguard || k != "private-key" => {
                        return Err(Denied("private-key"));
                    }
                    "payload" if scope == Scope::ProxyProvider => nodes(v, Scope::Proxy)?,
                    _ => reject_local_refs(v, Scope::Other)?,
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn nodes(value: &Value, scope: Scope) -> Result<()> {
    // YAML null represents an absent slice (e.g. a provider-only profile).
    if value.is_null() {
        return Ok(());
    }
    for node in value.as_array().ok_or(Denied("node list"))? {
        let options = node.as_object().ok_or(Denied("node"))?;
        decoded_options(options, &["name", "type", "filter", "exclude-filter"])?;
        reject_local_refs(node, scope)?;
    }
    Ok(())
}

fn providers(value: &Value, policy: Policy, scope: Scope) -> Result<()> {
    let providers = value.as_object().ok_or(Denied("providers"))?;
    for provider in providers.values() {
        let options = provider.as_object().ok_or(Denied("provider"))?;
        decoded_options(
            options,
            &[
                "type",
                "path",
                "url",
                "behavior",
                "payload",
                "format",
                "path-in-bundle",
                "filter",
                "exclude-filter",
            ],
        )?;
        let file = match provider["type"].as_str() {
            Some("file") if policy.allow_file_providers => true,
            Some("http") => {
                let url = provider["url"]
                    .as_str()
                    .and_then(|s| Url::parse(s).ok())
                    .ok_or(Denied("provider.url"))?;
                if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
                    return Err(Denied("provider.url"));
                }
                false
            }
            Some("inline") => false,
            _ => return Err(Denied("provider.type")),
        };
        if (file || options.contains_key("path"))
            && !provider["path"]
                .as_str()
                .is_some_and(|s| safe_path(s, file))
        {
            return Err(Denied("provider.path"));
        }
        reject_local_refs(provider, scope)?;
    }
    Ok(())
}

fn allowed(key: &str) -> bool {
    matches!(
        key,
        "proxies"
            | "proxy-groups"
            | "rules"
            | "sub-rules"
            | "rule-providers"
            | "proxy-providers"
            | "hosts"
            | "sniffer"
            | "tunnels"
            | "profile"
            | "dns"
            | "ntp"
            | "tun"
            | "port"
            | "socks-port"
            | "mixed-port"
            | "redir-port"
            | "tproxy-port"
            | "mode"
            | "log-level"
            | "find-process-mode"
            | "allow-lan"
            | "ipv6"
            | "bind-address"
            | "authentication"
            | "skip-auth-prefixes"
            | "lan-allowed-ips"
            | "lan-disallowed-ips"
            | "interface-name"
            | "routing-mark"
            | "tcp-concurrent"
            | "unified-delay"
            | "inbound-tfo"
            | "inbound-mptcp"
            | "global-client-fingerprint"
            | "global-ua"
            | "etag-support"
            | "keep-alive-idle"
            | "keep-alive-interval"
            | "disable-keep-alive"
            | "geo-auto-update"
            | "geo-update-interval"
            | "geodata-mode"
            | "geodata-loader"
            | "geosite-matcher"
            | "experimental"
    )
}

fn explicit_server(spec: &str, bootstrap: bool) -> bool {
    // URL parsers can silently trim or normalize invalid input. Check the
    // original string and leave the mihomo routing fragment untouched.
    if spec.is_empty() || spec.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let endpoint = match spec.split_once('#') {
        Some((_, "")) => return false,
        Some((base, _)) => base,
        None => spec,
    };
    if endpoint.parse::<IpAddr>().is_ok() {
        return true;
    }
    if let Ok(socket) = endpoint.parse::<SocketAddr>() {
        return socket.port() != 0;
    }
    let Some((_, rest)) = endpoint.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    if authority.is_empty() || authority.ends_with(':') || authority.contains(['@', '%', '\\']) {
        return false;
    }
    let Ok(url) = Url::parse(endpoint) else {
        return false;
    };
    if url.port() == Some(0) || !matches!(url.scheme(), "udp" | "tcp" | "tls" | "https" | "quic") {
        return false;
    }
    if url.scheme() != "https" && (!matches!(url.path(), "" | "/") || url.query().is_some()) {
        return false;
    }
    // v1.19.36 requires an IP host for default-nameserver so resolution
    // can start without a recursive lookup. Non-HTTP URL hosts may be opaque.
    match url.host() {
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => true,
        Some(url::Host::Domain(host)) => {
            host.parse::<IpAddr>().is_ok() || (!bootstrap && valid_host(host))
        }
        None => false,
    }
}

fn valid_host(host: &str) -> bool {
    // Resolver hosts cannot use service labels or ambiguous numeric spellings.
    valid_dns(host) && !host.contains('_') && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn validate_servers(dns: &Mapping) -> Result<()> {
    for (key, field) in [
        ("nameserver", "dns.nameserver"),
        ("default-nameserver", "dns.default-nameserver"),
    ] {
        let bootstrap = key == "default-nameserver";
        if bootstrap && !dns.contains_key(key) {
            continue;
        }
        let servers = dns
            .get(key)
            .and_then(Value::as_array)
            .ok_or(Denied(field))?;
        if servers.is_empty()
            || !servers
                .iter()
                .all(|s| s.as_str().is_some_and(|s| explicit_server(s, bootstrap)))
        {
            return Err(Denied(field));
        }
    }
    Ok(())
}

fn ensure_hijack(tun: &mut Mapping) -> Result<()> {
    let targets = tun.entry("dns-hijack").or_insert(Value::Null);
    if targets.is_null() {
        *targets = json!([]);
    }
    let targets = targets.as_array_mut().ok_or(Denied("tun.dns-hijack"))?;
    let mut wildcard = false;
    for target in targets.iter() {
        let value = target.as_str().ok_or(Denied("tun.dns-hijack"))?;
        // sing_tun strips the scheme and uses one address list for TCP and UDP.
        let addr = match value.split_once("://") {
            Some(("tcp" | "udp", addr)) => addr,
            Some(_) => return Err(Denied("tun.dns-hijack")),
            None => value,
        };
        let socket = addr
            .replacen("any", "0.0.0.0", 1)
            .parse::<SocketAddr>()
            .map_err(|_| Denied("tun.dns-hijack"))?;
        wildcard |= socket.ip().is_unspecified() && socket.port() == 53;
    }
    if !wildcard {
        targets.push(json!("any:53"));
    }
    Ok(())
}

fn runtime(root: &mut Mapping) -> Result<()> {
    let mode = root
        .entry("find-process-mode")
        .or_insert_with(|| json!("strict"));
    if !matches!(mode.as_str(), Some("strict" | "always" | "off")) {
        return Err(Denied("find-process-mode"));
    }
    let tun = section(root, "tun")?;
    let enabled = tun
        .entry("enable")
        .or_insert(json!(false))
        .as_bool()
        .ok_or(Denied("tun.enable"))?;
    let stack = tun
        .entry("stack")
        .or_insert_with(|| json!("mips"))
        .as_str()
        .ok_or(Denied("tun.stack"))?;
    if !["mips", "mixed", "system", "gvisor"]
        .iter()
        .any(|s| stack.eq_ignore_ascii_case(s))
    {
        return Err(Denied("tun.stack"));
    }
    if let Some(mtu) = tun.get("mtu")
        && !matches!(mtu.as_u64(), Some(1..=65535))
    {
        return Err(Denied("tun.mtu"));
    }
    if tun.contains_key("file-descriptor") {
        return Err(Denied("tun.file-descriptor"));
    }
    if enabled {
        ensure_hijack(tun)?;
    }
    let dns = section(root, "dns")?;
    validate_servers(dns)?;
    if enabled {
        dns.insert("enable".into(), json!(true));
    }
    Ok(())
}

pub(super) const GEO_UPDATE: &str = "geo-auto-update";
pub(super) const NTP_WRITE: &str = "write-to-system";

pub(super) fn stripped(key: &str) -> bool {
    if key.starts_with("x-") || matches!(key, "rule-anchor" | "proxy-anchor" | "group-anchor") {
        return true;
    }
    let key = field(key);
    key.starts_with("external-") || key == "secret"
}

pub(crate) fn enforce(root: &mut Mapping, policy: Policy) -> Result<()> {
    root.retain(|key, _| !stripped(key));
    for (key, value) in root.iter() {
        match key.as_str() {
            "proxy-providers" => providers(value, policy, Scope::ProxyProvider)?,
            "rule-providers" => providers(value, policy, Scope::Other)?,
            "proxies" => nodes(value, Scope::Proxy)?,
            "proxy-groups" => nodes(value, Scope::Other)?,
            "tunnels" => {
                if let Some(tunnels) = value.as_array() {
                    tunnels.iter().try_for_each(struct_options)?;
                }
            }
            "tun" | "dns" | "ntp" | "profile" | "sniffer" | "experimental" => {
                struct_options(value)?;
                if key == "dns" {
                    struct_options(&value["fallback-filter"])?;
                }
                if key == "sniffer"
                    && let Some(protocols) = value["sniff"].as_object()
                {
                    protocols.values().try_for_each(struct_options)?;
                }
            }
            crate::rules::PREPEND | crate::rules::APPEND => {
                return Err(Denied("unmaterialized rule directive"));
            }
            "tls" | "geox-url" => return Err(Denied("tls/geox-url")),
            k if !allowed(k) => return Err(Denied("unsupported top-level key")),
            _ => {}
        }
    }
    root.insert(GEO_UPDATE.into(), json!(false));
    section(root, "ntp")?.insert(NTP_WRITE.into(), json!(false));
    runtime(root)
}
