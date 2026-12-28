use std::net::{IpAddr, SocketAddr};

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
    let Some((dir, rest)) = path.split_once('/') else {
        return false;
    };
    if dir != "providers" && (file || !matches!(dir, "proxies" | "rules")) {
        return false;
    }
    path.len() <= 200
        && rest.split('/').all(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            !stem.is_empty()
                && !part.ends_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                && !matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
                && !matches!(
                    stem.as_bytes(),
                    [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
                )
        })
}

// Mihomo's structure decoder falls back to Go EqualFold. ASCII keys also
// match long s and Kelvin sign. Proxy options may use underscores.
pub(crate) fn field(key: &str) -> String {
    key.replace('ſ', "s")
        .replace('\u{212a}', "k")
        .replace('_', "-")
        .to_ascii_lowercase()
}

fn reject_local_refs(value: &Value) -> Result<()> {
    match value {
        Value::Array(items) => items.iter().try_for_each(reject_local_refs),
        Value::Object(map) => {
            for (k, v) in map {
                match field(k).as_str() {
                    "certificate"
                    | "client-auth-cert"
                    | "client-cert"
                    | "client-key"
                    | "ca-cert"
                    | "ca-file"
                    | "cert-file"
                    | "key-file"
                    | "ech-key"
                    | "state-dir"
                    | "planet"
                    | "custom-certificates"
                    | "custom-certifactes" => return Err(Denied("local file reference")),
                    // WireGuard uses an inline key. SSH can read a private key from disk.
                    "private-key"
                        if map.get("type").and_then(Value::as_str) != Some("wireguard") =>
                    {
                        return Err(Denied("private-key"));
                    }
                    _ => reject_local_refs(v)?,
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn providers(value: &Value, policy: Policy) -> Result<()> {
    let providers = value.as_object().ok_or(Denied("providers"))?;
    for provider in providers.values() {
        let options = provider.as_object().ok_or(Denied("provider"))?;
        for key in options.keys() {
            let normalized = field(key);
            if matches!(normalized.as_str(), "type" | "path" | "url") && normalized != *key {
                return Err(Denied("ambiguous provider field"));
            }
        }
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
        reject_local_refs(provider)?;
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
    let host = host.strip_suffix('.').unwrap_or(host);
    host.len() <= 253
        && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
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
    if !matches!(
        tun.entry("stack").or_insert_with(|| json!("mips")).as_str(),
        Some("mips" | "mixed" | "system" | "gvisor")
    ) {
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
        tun.insert("dns-hijack".into(), json!(["any:53"]));
    }
    let dns = section(root, "dns")?;
    validate_servers(dns)?;
    if enabled {
        dns.insert("enable".into(), json!(true));
    }
    Ok(())
}

pub(crate) fn enforce(root: &mut Mapping, policy: Policy) -> Result<()> {
    root.retain(|key, _| {
        if key.starts_with("x-") {
            return false;
        }
        let key = field(key);
        !key.starts_with("external-") && key != "secret"
    });
    for (key, value) in root.iter() {
        match key.as_str() {
            "proxy-providers" | "rule-providers" => providers(value, policy)?,
            "proxies" | "proxy-groups" => reject_local_refs(value)?,
            "tls" | "geox-url" => return Err(Denied("tls/geox-url")),
            k if !allowed(k) => return Err(Denied("unsupported top-level key")),
            _ => {}
        }
    }
    root.insert("geo-auto-update".into(), json!(false));
    section(root, "ntp")?.insert("write-to-system".into(), json!(false));
    runtime(root)
}
