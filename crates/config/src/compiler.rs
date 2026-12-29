//! Layer profile, runtime settings and overrides before applying the same
//! mandatory policy to both user candidates and untrusted service input.

use std::num::NonZeroU16;

use serde_json::{Value, json};

use crate::{
    ConfigError, Result, RuntimeSettings, policy, regex,
    yaml::{self, Mapping},
};

#[derive(Default, Debug, Clone, Copy)]
pub struct Policy {
    /// Only enable after provisioning and pinning the private `providers/` tree.
    pub allow_file_providers: bool,
}

/// Generate once per launch in the service. Intentionally neither deserializable
/// nor printable. Reuse this value when staging a reload for the same child.
pub struct ControllerInjection(Endpoint);

enum Endpoint {
    Pipe(String),
    Http(NonZeroU16, String),
}

fn token() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| ConfigError::Policy("controller entropy"))?;
    Ok(hex::encode(bytes))
}

impl ControllerInjection {
    /// # Errors
    /// Fails if OS randomness is unavailable.
    pub fn named_pipe() -> Result<Self> {
        Ok(Self(Endpoint::Pipe(format!(
            r"\\.\pipe\mihomo-{}",
            token()?
        ))))
    }

    /// # Errors
    /// Fails if OS randomness is unavailable.
    pub fn loopback(port: NonZeroU16) -> Result<Self> {
        Ok(Self(Endpoint::Http(port, token()?)))
    }

    #[must_use]
    pub fn pipe_name(&self) -> Option<&str> {
        match &self.0 {
            Endpoint::Pipe(name) => Some(name),
            Endpoint::Http(..) => None,
        }
    }

    #[must_use]
    pub fn http_credentials(&self) -> Option<(NonZeroU16, &str)> {
        match &self.0 {
            Endpoint::Pipe(_) => None,
            Endpoint::Http(port, secret) => Some((*port, secret)),
        }
    }

    fn inject(&self, root: &mut Mapping) {
        match &self.0 {
            Endpoint::Pipe(name) => {
                root.insert("external-controller-pipe".into(), json!(name));
            }
            Endpoint::Http(port, secret) => {
                root.insert(
                    "external-controller".into(),
                    json!(format!("127.0.0.1:{port}")),
                );
                root.insert("secret".into(), json!(secret));
            }
        }
    }
}

fn merge(base: &mut Mapping, patch: Mapping) {
    for (key, value) in patch {
        match (base.get_mut(&key), value) {
            (Some(Value::Object(dest)), Value::Object(fields)) => merge(dest, fields),
            (_, replacement) => {
                base.insert(key, replacement);
            }
        }
    }
}

fn apply_settings(root: &mut Mapping, settings: &RuntimeSettings) {
    let mut layer = json!({
        "mixed-port": settings.mixed_port,
        "mode": settings.mode,
        "log-level": settings.log_level,
        "find-process-mode": settings.find_process_mode,
        "allow-lan": settings.allow_lan,
        "ipv6": settings.ipv6,
        "tun": {
            "enable": settings.tun.enable,
            "stack": settings.tun.stack,
            "auto-route": settings.tun.auto_route,
            "strict-route": settings.tun.strict_route,
        },
        "dns": {"enable": true},
    });
    if let Some(mtu) = settings.tun.mtu {
        layer["tun"]["mtu"] = json!(mtu);
    }
    let sniffer = settings.sniffer;
    if sniffer.enable {
        layer["sniffer"] = json!({
            "enable": true,
            "override-destination": sniffer.override_destination,
            "force-dns-mapping": sniffer.force_dns_mapping,
            "parse-pure-ip": sniffer.parse_pure_ip,
            "sniff": {
                "HTTP": {"ports": [80, "8080-8880"]},
                "TLS": {"ports": [443, 8443]},
                "QUIC": {"ports": [443, 8443]},
            },
        });
    }
    if let Value::Object(layer) = layer {
        merge(root, layer);
    }
}

// Keep explicit upstreams intact. Mixing plaintext IPs into a DoH list would
// let ordinary lookups bypass encryption. Use the IPs for bootstrap when
// the upstream list differs, without duplicating the same list on recompile.
fn apply_dns_defaults(root: &mut Mapping, settings: &RuntimeSettings) {
    let Some(dns) = root.get_mut("dns").and_then(Value::as_object_mut) else {
        return;
    };
    let ips = std::iter::once(&settings.primary_dns).chain(&settings.additional_dns);
    let servers = Value::Array(ips.map(|ip| Value::String(ip.to_string())).collect());
    match dns.get("nameserver") {
        None => {
            dns.insert("nameserver".into(), servers);
        }
        Some(upstreams) if *upstreams != servers => {
            dns.entry("default-nameserver").or_insert(servers);
        }
        Some(_) => {}
    }
}

/// Compile an unprivileged candidate with file providers disabled.
///
/// # Errors
/// Rejects malformed input, unsafe settings and invalid regular expressions.
pub fn compile(raw: &[u8], settings: &RuntimeSettings, overrides: Option<&[u8]>) -> Result<String> {
    compile_with_policy(raw, settings, overrides, Policy::default())
}

/// Read the effective port after applying overrides. Never infer it from raw YAML text.
///
/// # Errors
/// Rejects a missing, disabled, or invalid mixed listener.
pub fn mixed_port(candidate: &str) -> Result<NonZeroU16> {
    yaml::parse(candidate.as_bytes())?
        .get("mixed-port")
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .and_then(NonZeroU16::new)
        .ok_or(ConfigError::Policy("mixed-port"))
}

/// # Errors
/// Rejects malformed input, unsafe settings and invalid regular expressions.
pub fn compile_with_policy(
    raw: &[u8],
    settings: &RuntimeSettings,
    overrides: Option<&[u8]>,
    policy: Policy,
) -> Result<String> {
    let mut budget = yaml::Budget::default();
    let mut root = budget.parse(raw)?;
    apply_settings(&mut root, settings);
    if let Some(bytes) = overrides {
        merge(&mut root, budget.parse(bytes)?);
    }
    apply_dns_defaults(&mut root, settings);
    finish(root, policy, None)
}

/// Recompile bounded bytes read from the verified inbox handle. Only the
/// service supplies `controller` and `policy`, never the inbox or IPC client.
///
/// # Errors
/// Rejects malformed input, unsafe settings and invalid regular expressions.
pub fn compile_for_service(
    candidate: &[u8],
    controller: &ControllerInjection,
    policy: Policy,
) -> Result<String> {
    finish(yaml::parse(candidate)?, policy, Some(controller))
}

fn finish(
    mut root: Mapping,
    policy: Policy,
    controller: Option<&ControllerInjection>,
) -> Result<String> {
    policy::enforce(&mut root, policy)?;
    regex::validate(&root)?;
    if let Some(controller) = controller {
        controller.inject(&mut root);
    }

    yaml::emit(root)
}
