use std::{collections::BTreeMap, fmt::Debug, slice};

use serde::Deserialize;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn assert_wire(node: &OutboundNode, expected: &str) -> TestResult {
    assert_eq!(to_json(node)?, expected);
    let nodes = slice::from_ref(node);
    assert_eq!(
        to_proxies_json(nodes)?,
        format!(r#"{{"proxies":[{expected}]}}"#)
    );
    assert_eq!(to_proxies_yaml(nodes)?, format!("proxies: [{expected}]\n"));
    Ok(())
}

#[test]
fn presence_unicode_and_ordered_headers() -> TestResult {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "kebab-case")]
    struct HttpWire {
        r#type: String,
        name: String,
        routing_mark: i64,
        tls: bool,
        password: String,
        headers: BTreeMap<String, String>,
    }

    let text = "🚀 \\uD83D\\uDE80 \0\n\"";
    let node = OutboundNode::Http(Box::new(HttpNode {
        basic: BasicOption {
            routing_mark: Some(0),
            ..BasicOption::default()
        },
        name: Some("香港🚀".into()),
        tls: Some(false),
        password: Some(String::new()),
        headers: Some(BTreeMap::from([
            ("Z-🚀".into(), text.into()),
            ("A".into(), "中文".into()),
        ])),
        ..HttpNode::default()
    }));
    assert_wire(
        &node,
        r#"{"type":"http","routing-mark":0,"name":"香港🚀","password":"","tls":false,"headers":{"A":"中文","Z-🚀":"🚀 \\uD83D\\uDE80 \u0000\n\""}}"#,
    )?;
    let decoded: HttpWire = serde_json::from_str(&to_json(&node)?)?;
    assert_eq!(decoded.r#type, "http");
    assert_eq!(decoded.name, "香港🚀");
    assert_eq!(decoded.routing_mark, 0);
    assert!(!decoded.tls);
    assert_eq!(decoded.password, "");
    assert_eq!(decoded.headers["Z-🚀"], text);

    let empty = OutboundNode::Vmess(Box::new(VmessNode {
        alter_id: Some(0),
        alpn: Some(vec![]),
        ws_opts: Some(WsOptions {
            headers: Some(BTreeMap::new()),
            ..WsOptions::default()
        }),
        ..VmessNode::default()
    }));
    assert_wire(
        &empty,
        r#"{"type":"vmess","alterId":0,"alpn":[],"ws-opts":{"headers":{}}}"#,
    )
}

#[test]
fn yaml_line_breaks_and_control_characters_are_lossless() -> TestResult {
    #[derive(Deserialize)]
    struct Proxy {
        name: String,
    }
    let value = "🌟\u{7f}\u{80}\u{85}\u{9f}一\u{2028}二\u{2029}\u{fffe}\u{ffff}";
    let node = OutboundNode::Direct(Box::new(DirectNode {
        name: Some(value.into()),
        ..DirectNode::default()
    }));
    assert_wire(
        &node,
        r#"{"type":"direct","name":"🌟\u007f\u0080\u0085\u009f一\u2028二\u2029\ufffe\uffff"}"#,
    )?;
    let decoded: Proxy = serde_json::from_str(&to_json(&node)?)?;
    assert_eq!(decoded.name, value);
    Ok(())
}

#[test]
fn batch_order_empty_documents_and_shared_smux() -> TestResult {
    assert_eq!(to_proxies_json(&[])?, r#"{"proxies":[]}"#);
    assert_eq!(to_proxies_yaml(&[])?, "proxies: []\n");
    let nodes = [
        OutboundNode::Direct(Box::new(DirectNode {
            smux: Some(SingMuxOption {
                enabled: Some(false),
                max_connections: Some(0),
                brutal_opts: Some(BrutalOption {
                    enabled: Some(true),
                    up: Some("1 Mbps".into()),
                    down: None,
                }),
                ..SingMuxOption::default()
            }),
            ..DirectNode::default()
        })),
        OutboundNode::Dns(Box::default()),
    ];
    let list = r#"[{"type":"direct","smux":{"enabled":false,"max-connections":0,"brutal-opts":{"enabled":true,"up":"1 Mbps"}}},{"type":"dns"}]"#;
    assert_eq!(to_proxies_json(&nodes)?, format!(r#"{{"proxies":{list}}}"#));
    assert_eq!(to_proxies_yaml(&nodes)?, format!("proxies: {list}\n"));
    Ok(())
}

#[test]
fn wireguard_reserved_at_both_levels() -> TestResult {
    let bytes = WireGuardReserved::Bytes(vec![0, 1, 255]);
    let base64 = WireGuardReserved::Base64("AAH/".into());
    for (root, peer, a, b) in [
        (bytes.clone(), base64.clone(), "[0,1,255]", r#""AAH/""#),
        (base64, bytes, r#""AAH/""#, "[0,1,255]"),
        (
            WireGuardReserved::Bytes(vec![]),
            WireGuardReserved::Base64(String::new()),
            "[]",
            r#""""#,
        ),
    ] {
        let node = OutboundNode::WireGuard(Box::new(WireGuardNode {
            reserved: Some(root),
            peers: Some(vec![WireGuardPeerOption {
                reserved: Some(peer),
                ..WireGuardPeerOption::default()
            }]),
            ..WireGuardNode::default()
        }));
        assert_wire(
            &node,
            &format!(r#"{{"type":"wireguard","reserved":{a},"peers":[{{"reserved":{b}}}]}}"#),
        )?;
    }
    Ok(())
}

#[test]
fn ss_plugin_selector_is_a_sibling_of_the_typed_options() -> TestResult {
    use SsPluginOptions as Plugin;
    let cases = [
        (
            "obfs",
            Plugin::Obfs(SsObfsOptions {
                mode: Some("tls".into()),
                host: Some("example.org".into()),
            }),
            r#"{"mode":"tls","host":"example.org"}"#,
        ),
        (
            "v2ray-plugin",
            Plugin::V2rayPlugin(SsV2rayPluginOptions {
                mode: Some("websocket".into()),
                ech_opts: Some(EchOptions {
                    enable: Some(false),
                    ..EchOptions::default()
                }),
                v2ray_http_upgrade_fast_open: Some(true),
                ..SsV2rayPluginOptions::default()
            }),
            r#"{"mode":"websocket","ech-opts":{"enable":false},"v2ray-http-upgrade-fast-open":true}"#,
        ),
        (
            "gost-plugin",
            Plugin::GostPlugin(SsGostPluginOptions {
                mode: Some("websocket".into()),
                mux: Some(false),
                ..SsGostPluginOptions::default()
            }),
            r#"{"mode":"websocket","mux":false}"#,
        ),
        (
            "shadow-tls",
            Plugin::ShadowTls(SsShadowTlsOptions {
                host: Some("host".into()),
                version: Some(3),
                ..SsShadowTlsOptions::default()
            }),
            r#"{"host":"host","version":3}"#,
        ),
        (
            "restls",
            Plugin::Restls(SsRestlsOptions {
                version_hint: Some("chrome".into()),
                force_tls12: Some(false),
                ..SsRestlsOptions::default()
            }),
            r#"{"version-hint":"chrome","force-tls12":false}"#,
        ),
        (
            "jls",
            Plugin::Jls(SsJlsOptions {
                username: Some("user".into()),
                alpn: Some(vec![]),
                ..SsJlsOptions::default()
            }),
            r#"{"username":"user","alpn":[]}"#,
        ),
        (
            "kcptun",
            Plugin::Kcptun(SsKcptunOptions {
                scavengettl: Some(0),
                smuxver: Some(2),
                ..SsKcptunOptions::default()
            }),
            r#"{"scavengettl":0,"smuxver":2}"#,
        ),
    ];
    for (label, options, expected) in cases {
        assert_eq!(options.plugin(), label);
        let node = OutboundNode::Ss(Box::new(SsNode::default().with_plugin(options)));
        assert_wire(
            &node,
            &format!(r#"{{"type":"ss","plugin":"{label}","plugin-opts":{expected}}}"#),
        )?;
    }
    Ok(())
}

#[test]
fn snell_distinguishes_outer_mode_from_obfs_mode() -> TestResult {
    use SnellObfsOptions as Obfs;
    let cases = [
        (Obfs::Simple(SnellSimpleObfsOptions::default()), "{}"),
        (
            Obfs::Simple(SnellSimpleObfsOptions {
                mode: Some(String::new()),
                host: None,
            }),
            r#"{"mode":""}"#,
        ),
        (
            Obfs::Simple(SnellSimpleObfsOptions {
                mode: Some("http".into()),
                host: Some("host".into()),
            }),
            r#"{"mode":"http","host":"host"}"#,
        ),
        (
            Obfs::Simple(SnellSimpleObfsOptions {
                mode: Some("tls".into()),
                host: None,
            }),
            r#"{"mode":"tls"}"#,
        ),
        (
            Obfs::ShadowTls(SnellShadowTlsObfsOptions {
                version: Some(2),
                ..SnellShadowTlsObfsOptions::default()
            }),
            r#"{"mode":"shadow-tls","version":2}"#,
        ),
        (
            Obfs::Restls(SnellRestlsObfsOptions {
                restls_script: Some("script".into()),
                ..SnellRestlsObfsOptions::default()
            }),
            r#"{"mode":"restls","restls-script":"script"}"#,
        ),
        (
            Obfs::Jls(SnellJlsObfsOptions {
                username: Some("user".into()),
                ..SnellJlsObfsOptions::default()
            }),
            r#"{"mode":"jls","username":"user"}"#,
        ),
    ];
    for (options, expected) in cases {
        let node = OutboundNode::Snell(Box::new(SnellNode {
            userkey: Some("key".into()),
            mode: Some("default".into()),
            obfs_opts: Some(options),
            ..SnellNode::default()
        }));
        assert_wire(
            &node,
            &format!(
                r#"{{"type":"snell","userkey":"key","mode":"default","obfs-opts":{expected}}}"#
            ),
        )?;
    }
    Ok(())
}

#[test]
fn naive_and_new_nested_fields_use_the_upstream_spelling() -> TestResult {
    let naive = OutboundNode::Naive(Box::new(NaiveNode {
        name: Some("测试".into()),
        server: Some("host".into()),
        port: Some(443),
        username: Some("user".into()),
        password: Some("pass".into()),
        protocol: Some("h2".into()),
        sni: Some("host".into()),
        ech_opts: Some(EchOptions {
            enable: Some(true),
            ..EchOptions::default()
        }),
        insecure_concurrency: Some(3),
        extra_headers: Some("X-A: 1".into()),
        idle_timeout: Some(0),
        tunnel_timeout: Some(12),
        ca: Some("ca".into()),
        udp: Some(false),
        udp_over_tcp: Some(false),
        udp_over_tcp_version: Some(2),
        ..NaiveNode::default()
    }));
    assert_wire(
        &naive,
        concat!(
            r#"{"type":"naive","name":"测试","server":"host","port":443,"username":"user","password":"pass","#,
            r#""protocol":"h2","sni":"host","ech-opts":{"enable":true},"insecure-concurrency":3,"#,
            r#""extra-headers":"X-A: 1","idle-timeout":0,"tunnel-timeout":12,"ca":"ca","udp":false,"#,
            r#""udp-over-tcp":false,"udp-over-tcp-version":2}"#
        ),
    )?;
    let gost = OutboundNode::GostRelay(Box::new(GostRelayNode {
        ws: Some(true),
        ws_opts: Some(GostRelayWsOptions {
            path: Some("/ws".into()),
            headers: Some(BTreeMap::from([("Host".into(), "example.org".into())])),
        }),
        ..GostRelayNode::default()
    }));
    assert_wire(
        &gost,
        r#"{"type":"gost-relay","ws":true,"ws-opts":{"path":"/ws","headers":{"Host":"example.org"}}}"#,
    )?;
    let tailscale = OutboundNode::Tailscale(Box::new(TailscaleNode {
        advertise_tags: Some(vec!["tag:work".into()]),
        ..TailscaleNode::default()
    }));
    assert_wire(
        &tailscale,
        r#"{"type":"tailscale","advertise-tags":["tag:work"]}"#,
    )?;
    let vless = OutboundNode::Vless(Box::new(VlessNode {
        xhttp_opts: Some(XhttpOptions {
            max_receive_buffer_per_stream: Some(512),
            download_settings: Some(XhttpDownloadSettings {
                max_receive_buffer_per_stream: Some(0),
                ..XhttpDownloadSettings::default()
            }),
            ..XhttpOptions::default()
        }),
        ..VlessNode::default()
    }));
    assert_wire(
        &vless,
        concat!(
            r#"{"type":"vless","xhttp-opts":{"max-receive-buffer-per-stream":512,"#,
            r#""download-settings":{"max-receive-buffer-per-stream":0}}}"#
        ),
    )
}

#[test]
fn deeply_nested_lists_and_multivalue_headers() -> TestResult {
    let step = TlsMirrorTrafficStep {
        headers: Some(vec![TlsMirrorTrafficHeader {
            name: Some("Accept".into()),
            values: Some(vec!["*/*".into()]),
            value: None,
        }]),
        next_step: Some(vec![TlsMirrorTrafficTransferCandidate {
            weight: Some(-1),
            goto_location: Some(0),
        }]),
        ..TlsMirrorTrafficStep::default()
    };
    let node = OutboundNode::Vmess(Box::new(VmessNode {
        tlsmirror_opts: Some(TlsMirrorOptions {
            embedded_traffic_generator: Some(TlsMirrorTrafficGenerator {
                steps: Some(vec![step]),
            }),
            ..TlsMirrorOptions::default()
        }),
        http_opts: Some(HttpOptions {
            headers: Some(BTreeMap::from([(
                "Host".into(),
                vec!["a".into(), "b".into()],
            )])),
            ..HttpOptions::default()
        }),
        ..VmessNode::default()
    }));
    assert_wire(
        &node,
        concat!(
            r#"{"type":"vmess","tlsmirror-opts":{"embedded-traffic-generator":{"steps":[{"#,
            r#""headers":[{"name":"Accept","values":["*/*"]}],"next-step":[{"weight":-1,"goto-location":0}]}]}},"#,
            r#""http-opts":{"headers":{"Host":["a","b"]}}}"#
        ),
    )
}

#[test]
fn sudoku_preserves_fractions_and_rejects_non_finite_rates_in_all_outputs() -> TestResult {
    let build = |rate| {
        OutboundNode::Sudoku(Box::new(SudokuNode {
            padding_rate: Some(rate),
            server_key: Some("key".into()),
            udp_mode: Some("on".into()),
            conns: Some(0),
            ..SudokuNode::default()
        }))
    };
    assert_wire(
        &build(0.375),
        r#"{"type":"sudoku","padding-rate":0.375,"server-key":"key","udp-mode":"on","conns":0}"#,
    )?;
    assert_wire(
        &build(0.0),
        r#"{"type":"sudoku","padding-rate":0.0,"server-key":"key","udp-mode":"on","conns":0}"#,
    )?;
    for rate in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let nodes = [build(0.5), build(rate)];
        assert!(serde_json::to_string(&nodes[1]).is_err());
        for result in [
            to_json(&nodes[1]),
            to_proxies_json(&nodes),
            to_proxies_yaml(&nodes),
        ] {
            assert!(matches!(result, Err(OutboundError::NonFinitePaddingRate)));
        }
    }
    Ok(())
}

fn redacted(value: &impl Debug) {
    for output in [format!("{value:?}"), format!("{value:#?}")] {
        assert!(output.ends_with(" { <redacted> }"));
        assert!(!output.contains("secret-marker"));
        assert!(!output.contains("213"));
    }
}

#[test]
fn debug_never_formats_node_credentials_or_nested_options() -> TestResult {
    let secret = || Some("secret-marker".to_owned());
    let ws = WsOptions {
        path: secret(),
        headers: Some(BTreeMap::from([(
            "Authorization".into(),
            "secret-marker".into(),
        )])),
        ..WsOptions::default()
    };
    redacted(&ws);
    let vless = VlessNode {
        name: secret(),
        uuid: secret(),
        certificate: secret(),
        private_key: secret(),
        ws_opts: Some(ws),
        ..VlessNode::default()
    };
    redacted(&vless);
    let reserved = WireGuardReserved::Base64("secret-marker".into());
    let bytes = WireGuardReserved::Bytes(vec![213, 214, 215]);
    redacted(&reserved);
    redacted(&bytes);
    let peer = WireGuardPeerOption {
        public_key: secret(),
        pre_shared_key: secret(),
        reserved: Some(bytes),
        ..WireGuardPeerOption::default()
    };
    redacted(&peer);
    let wg = WireGuardNode {
        peers: Some(vec![peer]),
        reserved: Some(reserved),
        private_key: secret(),
        ..WireGuardNode::default()
    };
    redacted(&wg);
    let shadow = SsShadowTlsOptions {
        certificate: secret(),
        private_key: secret(),
        password: secret(),
        ..SsShadowTlsOptions::default()
    };
    redacted(&shadow);
    let plugin = SsPluginOptions::ShadowTls(shadow);
    redacted(&plugin);
    let ss = SsNode {
        password: secret(),
        ..SsNode::default()
    }
    .with_plugin(plugin);
    redacted(&ss);
    let jls = SnellJlsObfsOptions {
        username: secret(),
        password: secret(),
        ..SnellJlsObfsOptions::default()
    };
    redacted(&jls);
    let obfs = SnellObfsOptions::Jls(jls);
    redacted(&obfs);
    let snell = SnellNode {
        psk: secret(),
        userkey: secret(),
        obfs_opts: Some(obfs),
        ..SnellNode::default()
    };
    redacted(&snell);
    for node in [
        OutboundNode::Vless(Box::new(vless)),
        OutboundNode::WireGuard(Box::new(wg)),
        OutboundNode::Ss(Box::new(ss)),
        OutboundNode::Snell(Box::new(snell)),
    ] {
        redacted(&node);
        assert!(to_json(&node)?.contains("secret-marker"));
    }
    Ok(())
}
