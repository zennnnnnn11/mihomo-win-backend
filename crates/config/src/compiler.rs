//! Layer the profile, overrides and runtime settings before applying the same
//! mandatory policy to both user candidates and untrusted service input.

use std::num::NonZeroU16;

use mihomo_contract::{
    config::RoutingMode,
    lifecycle::{AppliedConfig, LiveRuntime},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    ConfigError, ProfileMode, Result, RuntimeSettings, nodes, policy, regex,
    rules::Directives,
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

/// Independent documents in increasing order of precedence. Never log these bytes.
#[derive(Clone, Copy, Default)]
pub struct Overrides<'a> {
    pub global: Option<&'a [u8]>,
    pub profile: Option<&'a [u8]>,
}

// Notify only on replacement, including a change of value shape. An
// observation sees the original key segments, even for dotted host names.
pub(super) fn merge(base: &mut Mapping, patch: Mapping, mut replaced: impl FnMut(&[String], &str)) {
    fn visit(
        base: &mut Mapping,
        patch: Mapping,
        parents: &mut Vec<String>,
        replaced: &mut impl FnMut(&[String], &str),
    ) {
        for (key, value) in patch {
            match (base.get_mut(&key), value) {
                (Some(Value::Object(dest)), Value::Object(fields)) => {
                    parents.push(key);
                    visit(dest, fields, parents, replaced);
                    parents.pop();
                }
                (Some(dest), replacement) => {
                    replaced(parents, &key);
                    *dest = replacement;
                }
                (None, value) => {
                    base.insert(key, value);
                }
            }
        }
    }
    visit(base, patch, &mut Vec::new(), &mut replaced);
}

fn apply_sniffers(root: &mut Mapping, mut removed: impl FnMut(&str)) {
    // Per-protocol overrides win in parseSniffer. Keep custom ports,
    // but let the GUI control the destination for every protocol.
    let Some(sniff) = root
        .get_mut("sniffer")
        .and_then(|s| s.get_mut("sniff"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    for (protocol, ports) in [
        ("HTTP", json!([80, "8080-8880"])),
        ("TLS", json!([443, 8443])),
        ("QUIC", json!([443, 8443])),
    ] {
        if !sniff.keys().any(|k| k.eq_ignore_ascii_case(protocol)) {
            sniff.insert(protocol.into(), json!({"ports": ports}));
        }
    }
    for (protocol, options) in sniff {
        if let Some(map) = options.as_object_mut()
            && map.remove("override-destination").is_some()
        {
            removed(protocol);
        }
    }
}

fn runtime_layer(settings: &RuntimeSettings) -> Value {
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
        "dns": {"enable": true, "ipv6": settings.ipv6},
    });
    if let Some(mtu) = settings.tun.mtu {
        layer["tun"]["mtu"] = json!(mtu);
    }
    let sniffer = settings.sniffer;
    if sniffer.enable {
        layer["sniffer"] = json!({
            "enable": true,
            "sniff": {},
            "override-destination": sniffer.override_destination,
            "force-dns-mapping": sniffer.force_dns_mapping,
            "parse-pure-ip": sniffer.parse_pure_ip,
        });
    }
    layer
}

pub(super) fn apply_settings(
    root: &mut Mapping,
    settings: &RuntimeSettings,
    mut replaced: impl FnMut(&[String], &str),
) {
    if let Value::Object(layer) = runtime_layer(settings) {
        merge(root, layer, &mut replaced);
    }
    if settings.sniffer.enable {
        apply_sniffers(root, |protocol| {
            replaced(
                &["sniffer".into(), "sniff".into(), protocol.into()],
                "override-destination",
            );
        });
    }
    // Fill holes only. Explicit DNS lists never cause a replacement event.
    apply_dns_defaults(root, settings);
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

/// Extract the expected controller readback from a compiled client candidate.
/// # Errors
/// Rejects missing or invalid runtime fields.
pub fn candidate_state(bytes: &[u8]) -> Result<AppliedConfig> {
    expected_state(bytes, &yaml::parse(bytes)?)
}

fn expected_state(bytes: &[u8], root: &Mapping) -> Result<AppliedConfig> {
    let mode = root
        .get("mode")
        .and_then(|v| RoutingMode::deserialize(v).ok())
        .ok_or(ConfigError::Policy("mode"))?;
    let tun_enabled = root
        .get("tun")
        .and_then(|v| v.get("enable"))
        .and_then(Value::as_bool)
        .ok_or(ConfigError::Policy("tun.enable"))?;
    Ok(AppliedConfig {
        digest: crate::digest(bytes),
        runtime: LiveRuntime {
            mixed_port: listener(root)?,
            mode,
            tun_enabled,
        },
    })
}

/// Update the mode in a previously validated candidate without replaying the inbox.
/// # Errors
/// Rejects malformed or oversized configuration.
pub fn with_routing_mode(bytes: &[u8], mode: RoutingMode) -> Result<String> {
    let mut root = yaml::parse(bytes)?;
    root.insert("mode".into(), json!(mode));
    yaml::emit(root)
}

/// Compile an unprivileged candidate with file providers disabled.
///
/// # Errors
/// Rejects malformed input, unsafe settings and invalid regular expressions.
pub fn compile(raw: &[u8], settings: &RuntimeSettings, overrides: Option<&[u8]>) -> Result<String> {
    compile_with_policy(raw, settings, overrides, Policy::default())
}

/// Read the effective port from the validated candidate. Never infer it from raw YAML text.
///
/// # Errors
/// Rejects a missing, disabled, or invalid mixed listener.
pub fn mixed_port(candidate: &str) -> Result<NonZeroU16> {
    listener(&yaml::parse(candidate.as_bytes())?)
}

fn listener(root: &Mapping) -> Result<NonZeroU16> {
    root.get("mixed-port")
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
    layered(
        raw,
        ProfileMode::Preserve,
        false,
        settings,
        Overrides {
            global: overrides,
            profile: None,
        },
        policy,
    )
}

/// Compile the stored source for preview or activation. Only remote
/// proxies-only fragments need synthesized routing in preserve mode.
///
/// # Errors
/// Rejects invalid input, unavailable nodes and unsafe effective settings.
pub fn compile_profile(
    raw: &[u8],
    mode: ProfileMode,
    proxy_fragment: bool,
    settings: &RuntimeSettings,
    overrides: Option<&[u8]>,
) -> Result<String> {
    compile_profile_layered(
        raw,
        mode,
        proxy_fragment,
        settings,
        Overrides {
            global: overrides,
            profile: None,
        },
    )
}

/// Compile a profile with both override documents and the mandatory client policy.
/// # Errors
/// Rejects invalid sources, directives, unsafe candidates and budget violations.
pub fn compile_profile_layered(
    raw: &[u8],
    mode: ProfileMode,
    proxy_fragment: bool,
    settings: &RuntimeSettings,
    overrides: Overrides<'_>,
) -> Result<String> {
    layered(
        raw,
        mode,
        proxy_fragment,
        settings,
        overrides,
        Policy::default(),
    )
}

fn layered(
    raw: &[u8],
    mode: ProfileMode,
    proxy_fragment: bool,
    settings: &RuntimeSettings,
    overrides: Overrides<'_>,
    policy: Policy,
) -> Result<String> {
    let mut budget = yaml::Budget::default();
    let mut root = budget.parse(raw)?;
    match mode {
        ProfileMode::ExtractNodes => root = nodes::extract(root)?,
        ProfileMode::Preserve if proxy_fragment => nodes::complete(&mut root)?,
        ProfileMode::Preserve => {}
    }
    for bytes in [overrides.global, overrides.profile].into_iter().flatten() {
        let mut patch = budget.parse(bytes)?;
        let directives = Directives::extract(&mut patch)?;
        merge(&mut root, patch, |_, _| {});
        directives.apply(&mut root)?;
    }
    apply_settings(&mut root, settings, |_, _| {});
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

/// Prepare the private YAML and the expected public readback from one parse.
/// The digest identifies the candidate before controller credentials are added.
/// # Errors
/// Rejects unsafe profiles and missing runtime fields.
pub fn prepare_for_service(
    candidate: &[u8],
    controller: &ControllerInjection,
    policy: Policy,
) -> Result<(String, AppliedConfig)> {
    let root = yaml::parse(candidate)?;
    let expected = expected_state(candidate, &root)?;
    Ok((finish(root, policy, Some(controller))?, expected))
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
