//! Independent inventory checks for the pinned Go decoder graph.

use std::{
    collections::{BTreeMap, BTreeSet},
    process::Command,
};

use mihomo_outbound::{OutboundNode as Node, to_json};
use serde::Deserialize;

#[derive(Deserialize)]
struct Spec {
    core_version: String,
    commit: String,
    protocols: Vec<Protocol>,
    shared_secondary_decoder: Branch,
    objects: BTreeMap<String, Object>,
}

#[derive(Deserialize)]
struct Protocol {
    #[serde(rename = "type")]
    kind: String,
    build_variants: Vec<Variant>,
    #[serde(default)]
    secondary_decoders: Vec<Branch>,
}

#[derive(Deserialize)]
struct Variant {
    go_build: Option<String>,
    object: String,
}

#[derive(Deserialize)]
struct Branch {
    key: String,
    object: String,
    selector_path: Option<String>,
    #[serde(default)]
    selector_values: Vec<String>,
}

#[derive(Deserialize)]
struct Object {
    go_name: String,
    go_build: Option<String>,
    decoder_tag: String,
    fields: Vec<Field>,
}

#[derive(Deserialize)]
struct Field {
    key: String,
    shape: Shape,
    #[serde(default)]
    excluded: bool,
}

#[derive(Deserialize)]
struct Shape {
    kind: String,
    go_type: String,
    object: Option<String>,
    element: Option<Box<Self>>,
    key: Option<Box<Self>>,
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn snapshot() -> serde_json::Result<Spec> {
    serde_json::from_str(include_str!("../spec/outbound.json"))
}

#[test]
fn generated_models_are_current() -> TestResult {
    let python = std::env::var_os("PYTHON")
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
    let output = Command::new(python)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["tools/generate.py", "--check"])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn every_protocol_has_the_exact_wire_discriminator_and_decoder() -> TestResult {
    let spec = snapshot()?;
    assert_eq!(spec.core_version, "v1.19.36");
    assert_eq!(spec.commit, "d3dadabf36a8bc9b957f3b023e2b41d47cc17cd0");
    let protocols: BTreeMap<_, _> = spec
        .protocols
        .iter()
        .map(|p| (p.kind.as_str(), p))
        .collect();
    assert_eq!(spec.protocols.len(), 29);
    assert_eq!(protocols.len(), 29);
    let cases = [
        ("ss", "ShadowSocksOption", Node::Ss(Box::default())),
        ("ssr", "ShadowSocksROption", Node::Ssr(Box::default())),
        ("socks5", "Socks5Option", Node::Socks5(Box::default())),
        ("http", "HttpOption", Node::Http(Box::default())),
        ("vmess", "VmessOption", Node::Vmess(Box::default())),
        ("vless", "VlessOption", Node::Vless(Box::default())),
        ("snell", "SnellOption", Node::Snell(Box::default())),
        ("trojan", "TrojanOption", Node::Trojan(Box::default())),
        ("hysteria", "HysteriaOption", Node::Hysteria(Box::default())),
        (
            "hysteria2",
            "Hysteria2Option",
            Node::Hysteria2(Box::default()),
        ),
        (
            "wireguard",
            "WireGuardOption",
            Node::WireGuard(Box::default()),
        ),
        ("tuic", "TuicOption", Node::Tuic(Box::default())),
        (
            "shadowquic",
            "ShadowQuicOption",
            Node::ShadowQuic(Box::default()),
        ),
        (
            "gost-relay",
            "GostRelayOption",
            Node::GostRelay(Box::default()),
        ),
        ("direct", "DirectOption", Node::Direct(Box::default())),
        ("dns", "DnsOption", Node::Dns(Box::default())),
        ("reject", "RejectOption", Node::Reject(Box::default())),
        ("rematch", "RematchOption", Node::Rematch(Box::default())),
        ("ssh", "SshOption", Node::Ssh(Box::default())),
        ("mieru", "MieruOption", Node::Mieru(Box::default())),
        ("anytls", "AnyTLSOption", Node::Anytls(Box::default())),
        ("sudoku", "SudokuOption", Node::Sudoku(Box::default())),
        ("masque", "MasqueOption", Node::Masque(Box::default())),
        (
            "trusttunnel",
            "TrustTunnelOption",
            Node::TrustTunnel(Box::default()),
        ),
        ("openvpn", "OpenVPNOption", Node::OpenVpn(Box::default())),
        (
            "tailscale",
            "TailscaleOption",
            Node::Tailscale(Box::default()),
        ),
        ("zerotier", "ZeroTierOption", Node::ZeroTier(Box::default())),
        ("easytier", "EasyTierOption", Node::EasyTier(Box::default())),
        ("naive", "NaiveOption", Node::Naive(Box::default())),
    ];
    assert_eq!(cases.len(), protocols.len());
    for (key, option, node) in cases {
        assert_eq!(to_json(&node)?, format!(r#"{{"type":"{key}"}}"#));
        let variants = &protocols[key].build_variants;
        let mut tags = BTreeSet::new();
        for v in variants {
            let obj = &spec.objects[&v.object];
            assert_eq!(obj.go_name, option);
            assert_eq!(obj.decoder_tag, "proxy");
            assert_eq!(obj.go_build, v.go_build);
            assert!(tags.insert(v.go_build.as_deref().unwrap_or_default()));
        }
        let expected = match key {
            "naive" => BTreeSet::from(["!no_naive", "no_naive"]),
            "tailscale" => BTreeSet::from([
                "with_gvisor && !no_tailscale",
                "!with_gvisor || no_tailscale",
            ]),
            "zerotier" => BTreeSet::from(["!no_zerotier", "no_zerotier"]),
            "easytier" => BTreeSet::from(["!no_easytier", "no_easytier"]),
            _ => BTreeSet::from([""]),
        };
        assert_eq!(tags, expected);
    }
    Ok(())
}

fn walk(spec: &Spec, id: &str, visited: &mut BTreeSet<String>) -> TestResult {
    if !visited.insert(id.to_owned()) {
        return Ok(());
    }
    let obj = &spec.objects[id];
    for field in obj.fields.iter().filter(|f| !f.excluded) {
        let mut pending = vec![&field.shape];
        while let Some(shape) = pending.pop() {
            match shape.kind.as_str() {
                "object" => {
                    let child = shape.object.as_deref().ok_or("missing object reference")?;
                    assert_eq!(spec.objects[child].decoder_tag, obj.decoder_tag);
                    walk(spec, child, visited)?;
                }
                "map" => {
                    pending.push(shape.key.as_deref().ok_or("missing map key")?);
                    pending.push(shape.element.as_deref().ok_or("missing map element")?);
                }
                "list" => pending.push(shape.element.as_deref().ok_or("missing list element")?),
                "any" => assert!(matches!(field.key.as_str(), "plugin-opts" | "obfs-opts")),
                "bool" | "string" | "text" | "int" | "int32" | "int64" | "uint8" | "uint16"
                | "uint32" | "uint64" | "float64" => {}
                other => return Err(format!("unhandled shape {other} in {id}").into()),
            }
        }
    }
    Ok(())
}

#[test]
fn all_objects_are_reachable_including_secondary_decoders() -> TestResult {
    let spec = snapshot()?;
    let mut visited = BTreeSet::new();
    let shared = &spec.shared_secondary_decoder;
    assert_eq!(shared.key, "smux");
    assert_eq!(spec.objects[&shared.object].go_name, "SingMuxOption");
    walk(&spec, &shared.object, &mut visited)?;

    for p in &spec.protocols {
        for v in &p.build_variants {
            walk(&spec, &v.object, &mut visited)?;
        }
        let selectors: &[(&str, &str)] = match p.kind.as_str() {
            "ss" => &[
                ("obfs", "simpleObfsOption"),
                ("v2ray-plugin", "v2rayObfsOption"),
                ("gost-plugin", "gostObfsOption"),
                ("shadow-tls", "shadowTLSOption"),
                ("restls", "restlsOption"),
                ("jls", "jlsOption"),
                ("kcptun", "kcpTunOption"),
            ],
            "snell" => &[
                ("", "simpleObfsOption"),
                ("shadow-tls", "shadowTLSOption"),
                ("restls", "restlsOption"),
                ("jls", "jlsOption"),
            ],
            _ => &[],
        };
        assert_eq!(p.secondary_decoders.len(), selectors.len());
        for (branch, &(label, name)) in p.secondary_decoders.iter().zip(selectors) {
            let (key, path) = if p.kind == "ss" {
                ("plugin-opts", "plugin")
            } else {
                ("obfs-opts", "obfs-opts.mode")
            };
            assert_eq!(branch.key, key);
            assert_eq!(
                branch.selector_path.as_deref(),
                (!label.is_empty()).then_some(path)
            );
            assert_eq!(
                branch.selector_values,
                label.split_whitespace().collect::<Vec<_>>()
            );
            assert_eq!(spec.objects[&branch.object].go_name, name);
            assert_eq!(spec.objects[&branch.object].decoder_tag, "obfs");
            walk(&spec, &branch.object, &mut visited)?;
        }
    }
    assert_eq!(visited.len(), 75);
    assert_eq!(visited.len(), spec.objects.len());
    assert_eq!(
        spec.objects
            .values()
            .filter(|o| o.decoder_tag == "obfs")
            .count(),
        8
    );
    assert_eq!(
        spec.objects.values().map(|o| o.fields.len()).sum::<usize>(),
        909
    );
    let names = spec
        .objects
        .values()
        .map(|o| o.go_name.as_str())
        .collect::<BTreeSet<_>>();
    let expected = "
        AmneziaWGOption AnyTLSOption BasicOption BrutalOption DirectOption DnsOption ECHOptions
        EasyTierOption GostRelayOption GostRelayWSOptions GrpcOptions HTTP2Options HTTPOptions
        HttpOption Hysteria2Option Hysteria2RealmOption HysteriaOption IPStackOption JLSOptions
        MKCPOptions MasqueOption MekyaOptions MieruOption NaiveOption OpenVPNOption RealityOptions
        RejectOption RematchOption RestlsOptions ShadowQuicOption ShadowSocksOption ShadowSocksROption
        ShadowTLSOptions SingMuxOption SnellOption Socks5Option SshOption SudokuHTTPMaskOptions
        SudokuOption TLSMirrorConnectionEnrolment TLSMirrorOptions TLSMirrorTimeSpec
        TLSMirrorTrafficGenerator TLSMirrorTrafficHeader TLSMirrorTrafficStep
        TLSMirrorTrafficTransferCandidate TLSMirrorTransportLayerPadding TailscaleOption TrojanOption
        TrojanSSOption TrustTunnelOption TuicOption VlessOption VmessOption WSOptions WireGuardOption
        WireGuardPeerOption XHTTPDownloadSettings XHTTPOptions XHTTPReuseSettings ZeroTierOption
        ZeroTierOrbitOption gostObfsOption jlsOption kcpTunOption restlsOption shadowTLSOption
        simpleObfsOption v2rayObfsOption";
    assert_eq!(names, expected.split_whitespace().collect());
    Ok(())
}

#[test]
fn pinned_field_changes_have_the_native_types() -> TestResult {
    let spec = snapshot()?;
    for (name, key, ty) in [
        ("GostRelayOption", "ws", "bool"),
        ("GostRelayOption", "ws-opts", "GostRelayWSOptions"),
        ("GostRelayWSOptions", "path", "string"),
        ("GostRelayWSOptions", "headers", "map[string]string"),
        ("SnellOption", "userkey", "string"),
        ("SudokuOption", "padding-rate", "float64"),
        ("SudokuOption", "server-key", "string"),
        ("SudokuOption", "udp-mode", "string"),
        ("SudokuOption", "conns", "int"),
        ("TailscaleOption", "advertise-tags", "[]string"),
        ("XHTTPOptions", "max-receive-buffer-per-stream", "int"),
        (
            "XHTTPDownloadSettings",
            "max-receive-buffer-per-stream",
            "*int",
        ),
        ("NaiveOption", "insecure-concurrency", "int"),
        ("NaiveOption", "extra-headers", "string"),
        ("NaiveOption", "ech-opts", "ECHOptions"),
    ] {
        let mut matches = spec
            .objects
            .values()
            .filter(|obj| obj.go_name == name)
            .peekable();
        assert!(matches.peek().is_some());
        for obj in matches {
            let field = obj
                .fields
                .iter()
                .find(|f| f.key == key)
                .ok_or_else(|| format!("missing {name}.{key}"))?;
            assert_eq!(field.shape.go_type, ty);
            if name == "SudokuOption" {
                assert!(
                    !obj.fields
                        .iter()
                        .any(|f| matches!(f.key.as_str(), "padding-min" | "padding-max"))
                );
            }
        }
    }
    Ok(())
}
