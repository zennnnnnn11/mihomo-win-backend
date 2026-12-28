//! Typed contract cases from the reference example and verification inventories.
//! Identical example and upstream cases share a constructor. Additional
//! cases cover the adapter options introduced in v1.19.36.

use mihomo_outbound::{
    AnytlsNode, BasicOption, DirectNode, DnsNode, EasyTierNode, GostRelayNode, GostRelayWsOptions,
    GrpcOptions, Http2Options, HttpNode, Hysteria2Node, HysteriaNode, MasqueNode, MekyaOptions,
    MieruNode, MkcpOptions, NaiveNode, OpenVpnNode, OutboundNode, RealityOptions, RejectNode,
    RematchNode, ShadowQuicNode, SingMuxOption, SnellJlsObfsOptions, SnellNode, SnellObfsOptions,
    SnellRestlsObfsOptions, SnellShadowTlsObfsOptions, Socks5Node, SsGostPluginOptions,
    SsJlsOptions, SsKcptunOptions, SsNode, SsObfsOptions, SsPluginOptions, SsRestlsOptions,
    SsShadowTlsOptions, SsV2rayPluginOptions, SshNode, SsrNode, SudokuHttpMaskOptions, SudokuNode,
    TailscaleNode, TrojanNode, TrustTunnelNode, TuicNode, VlessNode, VmessNode, WireGuardNode,
    WireGuardReserved, WsOptions, XhttpDownloadSettings, XhttpOptions, ZeroTierNode,
};

type Fixture = fn() -> (Vec<OutboundNode>, &'static str);

pub(super) const EXAMPLES: &[(&str, Fixture)] = &[
    ("example:anytls", example_anytls),
    ("example:direct", example_direct),
    ("example:dns", example_dns),
    ("example:easytier", example_easytier),
    ("example:gost-relay", example_gost_relay),
    ("example:http", example_http),
    ("example:hysteria", example_hysteria),
    ("example:hysteria2", example_hysteria2),
    ("example:masque", example_masque),
    ("example:mieru", example_mieru),
    ("example:openvpn", example_openvpn),
    ("example:reject", example_reject),
    ("example:rematch", example_rematch),
    ("example:shadowquic", example_shadowquic),
    ("example:snell", example_snell),
    ("example:socks5", example_socks5),
    ("example:ss", example_ss),
    ("example:ssh", example_ssh),
    ("example:ssr", example_ssr),
    ("example:sudoku", example_sudoku),
    ("example:tailscale", example_tailscale),
    ("example:trojan", example_trojan),
    ("example:trusttunnel", example_trusttunnel),
    ("example:tuic", example_tuic),
    ("example:vless", example_vless),
    ("example:vmess", example_vmess),
    ("example:wireguard", example_wireguard),
    ("example:zerotier", example_zerotier),
    ("example:naive", example_naive),
];

pub(super) const ADDITIONAL: &[(&str, Fixture)] = &[
    ("upstream-socks", example_socks5),
    ("upstream-http", example_http),
    ("upstream-snell", example_snell),
    ("upstream-snell-shadow-tls", upstream_snell_shadow_tls),
    ("upstream-snell-restls", upstream_snell_restls),
    ("upstream-snell-jls", upstream_snell_jls),
    ("upstream-ss1", example_ss),
    ("upstream-ss2", upstream_ss2),
    ("upstream-ss3", upstream_ss3),
    ("upstream-ss4-shadow-tls", upstream_ss4_shadow_tls),
    ("upstream-ss5", upstream_ss5),
    ("upstream-ss-jls", upstream_ss_jls),
    ("upstream-gost-relay-hop", example_gost_relay),
    ("upstream-ss-restls-tls13", upstream_ss_restls_tls13),
    ("upstream-ss-restls-tls12", upstream_ss_restls_tls12),
    ("upstream-ss-kcptun", upstream_ss_kcptun),
    ("upstream-vmess", example_vmess),
    ("upstream-vmess-mkcp", upstream_vmess_mkcp),
    ("upstream-vmess-mekya", upstream_vmess_mekya),
    ("upstream-vmess-h2", upstream_vmess_h2),
    ("upstream-vmess-http", upstream_vmess_http),
    ("upstream-vmess-grpc", upstream_vmess_grpc),
    ("upstream-vless-tcp", example_vless),
    ("upstream-vless-vision", upstream_vless_vision),
    ("upstream-vless-ws", upstream_vless_ws),
    ("upstream-vless-xhttp", upstream_vless_xhttp),
    ("upstream-trojan", example_trojan),
    ("upstream-trojan-grpc", upstream_trojan_grpc),
    ("upstream-trojan-ws", upstream_trojan_ws),
    ("upstream-trojan-xtls", upstream_trojan_xtls),
    ("upstream-hysteria", example_hysteria),
    ("upstream-hysteria2", example_hysteria2),
    ("upstream-wg", example_wireguard),
    ("upstream-tailscale", example_tailscale),
    ("upstream-zerotier", example_zerotier),
    ("upstream-easytier", example_easytier),
    ("upstream-masque", example_masque),
    ("upstream-masque-h3-l4proxy", upstream_masque_h3_l4proxy),
    ("upstream-masque-h2", upstream_masque_h2),
    ("upstream-tuic", example_tuic),
    ("upstream-shadowquic", example_shadowquic),
    ("upstream-ssr", example_ssr),
    ("upstream-mieru", example_mieru),
    ("upstream-sudoku", example_sudoku),
    ("upstream-anytls", example_anytls),
    ("upstream-trusttunnel", example_trusttunnel),
    ("upstream-dns-out", example_dns),
    ("upstream-rematch", example_rematch),
    ("upstream-en1-direct", example_direct),
    ("positive-dialer-reference", positive_dialer_reference),
    (
        "accept-distinct-case-sensitive-names",
        accept_distinct_case_sensitive_names,
    ),
    ("accept-empty-by-decoder", accept_empty_by_decoder),
    ("accept-direct-ignores-dialer", accept_direct_ignores_dialer),
    ("accept-dialer-builtin", accept_dialer_builtin),
    ("accept-smux-wrapper", accept_smux_wrapper),
    (
        "accept-smux-disabled-unknown-protocol",
        accept_smux_disabled_unknown_protocol,
    ),
    ("accept-snell-v6", accept_snell_v6),
    (
        "accept-rematch-target-empty-but-present",
        accept_rematch_target_empty_but_present,
    ),
    ("accept-reality-key-shape", accept_reality_key_shape),
    ("accept-xhttp-nested-output", upstream_vless_xhttp),
    ("accept-gost-relay-ws", accept_gost_relay_ws),
    ("accept-snell-v6-userkey", accept_snell_v6_userkey),
    ("accept-tailscale-tags", accept_tailscale_tags),
    ("accept-sudoku-v2", accept_sudoku_v2),
    ("accept-xhttp-receive-buffers", accept_xhttp_receive_buffers),
];

fn example_anytls() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Anytls(Box::new(AnytlsNode {
            name: Some("anytls".into()),
            server: Some("1.2.3.4".into()),
            port: Some(443),
            password: Some("<your password>".into()),
            udp: Some(true),
            ..AnytlsNode::default()
        }))],
        concat!(
            r#"[{"type":"anytls","name":"anytls","server":"1.2.3.4","port":443,"password":"<your"#,
            r#" password>","udp":true}]"#,
        ),
    )
}

fn example_direct() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Direct(Box::new(DirectNode {
            basic: BasicOption {
                interface_name: Some("en1".into()),
                routing_mark: Some(6667),
                ..BasicOption::default()
            },
            name: Some("en1-direct".into()),
            ..DirectNode::default()
        }))],
        r#"[{"type":"direct","interface-name":"en1","routing-mark":6667,"name":"en1-direct"}]"#,
    )
}

fn example_dns() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Dns(Box::new(DnsNode {
            name: Some("dns-out".into()),
            ..DnsNode::default()
        }))],
        r#"[{"type":"dns","name":"dns-out"}]"#,
    )
}

fn example_easytier() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::EasyTier(Box::new(EasyTierNode {
            name: Some("easytier".into()),
            network_name: Some("example".into()),
            network_secret: Some("secret".into()),
            peers: Some(vec![
                "tcp://192.0.2.10:11010".into(),
                "udp://192.0.2.11:11010".into(),
            ]),
            udp: Some(true),
            ..EasyTierNode::default()
        }))],
        concat!(
            r#"[{"type":"easytier","name":"easytier","network-name":"example","network-secret":"secret","#,
            r#""peers":["tcp://192.0.2.10:11010","udp://192.0.2.11:11010"],"udp":true}]"#,
        ),
    )
}

fn example_gost_relay() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::GostRelay(Box::new(GostRelayNode {
            name: Some("gost-relay-hop".into()),
            server: Some("relay.example.com".into()),
            port: Some(443),
            udp: Some(true),
            tls: Some(true),
            ..GostRelayNode::default()
        }))],
        concat!(
            r#"[{"type":"gost-relay","name":"gost-relay-hop","server":"relay.example.com","port":443,"#,
            r#""udp":true,"tls":true}]"#,
        ),
    )
}

fn example_http() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Http(Box::new(HttpNode {
            name: Some("http".into()),
            server: Some("server".into()),
            port: Some(443),
            ..HttpNode::default()
        }))],
        r#"[{"type":"http","name":"http","server":"server","port":443}]"#,
    )
}

fn example_hysteria() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Hysteria(Box::new(HysteriaNode {
            name: Some("hysteria".into()),
            server: Some("server.com".into()),
            port: Some(443),
            protocol: Some("udp".into()),
            up: Some("30 Mbps".into()),
            down: Some("200 Mbps".into()),
            auth_str: Some("yourpassword".into()),
            ..HysteriaNode::default()
        }))],
        concat!(
            r#"[{"type":"hysteria","name":"hysteria","server":"server.com","port":443,"protocol":"udp","#,
            r#""up":"30 Mbps","down":"200 Mbps","auth-str":"yourpassword"}]"#,
        ),
    )
}

fn example_hysteria2() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Hysteria2(Box::new(Hysteria2Node {
            name: Some("hysteria2".into()),
            server: Some("server.com".into()),
            port: Some(443),
            password: Some("yourpassword".into()),
            ..Hysteria2Node::default()
        }))],
        concat!(
            r#"[{"type":"hysteria2","name":"hysteria2","server":"server.com","port":443,"password""#,
            r#":"yourpassword"}]"#,
        ),
    )
}

fn example_masque() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![
OutboundNode::Masque(Box::new(MasqueNode{
name:Some("masque".into()),
server:Some("162.159.198.1".into()),
port:Some(443),
private_key:Some(concat!(
"MHcCAQEEILI1eOtnbEIh89Fj4yNDuFR6UjayCKI3NdLl3DhetimWoAoGCCqGSM49AwEHoUQDQgAEgyXrE8v+hHsH",
"y3ewSb3WcRjYgCrM9T9hiE0Uv6k2DZ1+4kefrDT9v1Q/8wdRigTf6t6gGNUV8W+IUMdrfUt+9g==",
).into()),
public_key:Some(concat!(
"MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEIaU7MToJm9NKp8YfGxR6r+/h4mcG7SxI8tsW8OR1A5tv",
"/zCzVbCRRh2t87/kxnP6lAy0lkr7qYwu+ox+k3dr6w==",
).into()),
ip:Some("172.16.0.2".into()),
ipv6:Some("2606:4700:110:84c0:163a:4914:a0ad:3342".into()),
mtu:Some(1280),
udp:Some(true),
..MasqueNode::default()
})),
],
        concat!(
            r#"[{"type":"masque","name":"masque","server":"162.159.198.1","port":443,"private-key""#,
            r#":"MHcCAQEEILI1eOtnbEIh89Fj4yNDuFR6UjayCKI3NdLl3DhetimWoAoGCCqGSM49AwEHoUQDQgAEgyXrE8v+hH"#,
            r#"sHy3ewSb3WcRjYgCrM9T9hiE0Uv6k2DZ1+4kefrDT9v1Q/8wdRigTf6t6gGNUV8W+IUMdrfUt+9g==","#,
            r#""public-key":"MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEIaU7MToJm9NKp8YfGxR6r+"#,
            r#"/h4mcG7SxI8tsW8OR1A5tv/zCzVbCRRh2t87/kxnP6lAy0lkr7qYwu+ox+k3dr6w==","ip":"172.16.0.2","#,
            r#""ipv6":"2606:4700:110:84c0:163a:4914:a0ad:3342","mtu":1280,"udp":true}]"#,
        ),
    )
}

fn example_mieru() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Mieru(Box::new(MieruNode {
            name: Some("mieru".into()),
            server: Some("1.2.3.4".into()),
            port: Some(2999),
            transport: Some("TCP".into()),
            udp: Some(true),
            username: Some("user".into()),
            password: Some("password".into()),
            ..MieruNode::default()
        }))],
        concat!(
            r#"[{"type":"mieru","name":"mieru","server":"1.2.3.4","port":2999,"transport":"TCP","udp""#,
            r#":true,"username":"user","password":"password"}]"#,
        ),
    )
}

fn example_openvpn() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![
OutboundNode::OpenVpn(Box::new(OpenVpnNode{
name:Some("openvpn-example".into()),
server:Some("192.0.2.9".into()),
port:Some(1194),
ca:Some(concat!(
"-----BEGIN CERTIFICATE-----\nMIIESzCCArOgAwIBAgIQIi5xRZvFZaSweWU9Y5mExjANBgkqhkiG9w0BAQsF",
"ADCB\nhzEeMBwGA1UEChMVbWtjZXJ0IGRldmVsb3BtZW50IENBMS4wLAYDVQQLDCVkcmVh\nbWFjcm9ARHJlYW1hY3",
"JvLmxvY2FsIChEcmVhbWFjcm8pMTUwMwYDVQQDDCxta2Nl\ncnQgZHJlYW1hY3JvQERyZWFtYWNyby5sb2NhbCAoR",
"HJlYW1hY3JvKTAeFw0yMTAz\nMTcxNDQwMzZaFw0yMzA2MTcxNDQwMzZaMFkxJzAlBgNVBAoTHm1rY2VydCBkZXZl",
"\nbG9wbWVudCBjZXJ0aWZpY2F0ZTEuMCwGA1UECwwlZHJlYW1hY3JvQERyZWFtYWNy\nby5sb2NhbCAoRHJlYW1hY3",
"JvKTCCASIwDQYJKoZIhvcNAQEBBQADggEPADCCAQoC\nggEBAND5z74uQNN1rDnmykK70xYxy9V2tgFlnmpnLsOyS",
"mFJRJCnblwi7fgYldU8\n3G1tbHUJAKZ0uXCpe+g99S3n+nP2qx+F0BvMV25lCAZ3sZNA5MkEOsCGbb6JWxDI\nYce",
"EXrya435KBP4C1ESwnJmgc1i2ONYQgdD74UcQOrBRWePpS330seXJ8KM5nn5b\nIGIoKPIw2i2z+AN6ntGLhfaQxO",
"o0wgio9RwBo/kRCTjVslsWEp73Xmo31vV1EhIo\nUqaJZ46zGBMH878RovkuwFjBn8GIgwOTfRpm",
"/NEl6WhqwhHfPiGspCoF8HSV94h2\nI+kkizmtclASJYfz2B6CmWwtt+sCAwEAAaNgMF4wDgYDVR0PAQH",
"/BAQDAgWgMBMG\nA1UdJQQMMAoGCCsGAQUFBwMBMB8GA1UdIwQYMBaAFO800LQ6Pa85RH4EbMmFH6ln\nF150MBYGA",
"1UdEQQPMA2CC2V4YW1wbGUub3JnMA0GCSqGSIb3DQEBCwUAA4IBgQAP\nTsF53h7bvJcUXT3Y9yZ2vnW6xr9r92tN",
"nM1Gfo3D2Yyn9oLf2YrfJng6WZ04Fhqa\nWh0HOvE0n6yPNpm/Q7mh64DrgolZ8Ce5H4RTJDAabHU9XhEzfGSVtzR",
"SFsz+szu1\nY30IV+08DxxqMmNPspYdpAET2Lwyk2WhnARGiGw11CRkQCEkVEe6d702vS9UGBUz\nDu6lmCYCm0SbF",
"rZ0CGgmHSHoTcCtf3EjVam7dPg3yWiPbWjvhXxgip6hz9sCqkhG\nWA5f+fPgSZ1I9U4i+uYnqjfrzwgC08RwUYor",
"dm15F6gPvXw+KVwDO8yUYQoEH0b6\nAFJtbzoAXDysvBC6kWYFFOr62EaisaEkELTS",
"/NrPD9ux1eKbxcxHCwEtVjgC0CL6\ngAxEAQ+9maJMbrAFhsOBbGGFC+mMCGg4eEyx6+iMB0oQe0W7QFeRUAFi7Pt",
"c/ocS\ntZ9lbrfX1/wrcTTWIYWE+xH6oeb4fhs29kxjHcf2l+tQzmpl0aP3Z/bMW4BSB+w=\n-----END",
" CERTIFICATE-----\n",
).into()),
username:Some("example".into()),
password:Some("fixture-only".into()),
..OpenVpnNode::default()
})),
],
        concat!(
            r#"[{"type":"openvpn","name":"openvpn-example","server":"192.0.2.9","port":1194,"ca""#,
            r#":"-----BEGIN CERTIFICATE-----\nMIIESzCCArOgAwIBAgIQIi5xRZvFZaSweWU9Y5mExjANBgkqhkiG9w0BA"#,
            r#"QsFADCB\nhzEeMBwGA1UEChMVbWtjZXJ0IGRldmVsb3BtZW50IENBMS4wLAYDVQQLDCVkcmVh\nbWFjcm9ARHJlY"#,
            r#"W1hY3JvLmxvY2FsIChEcmVhbWFjcm8pMTUwMwYDVQQDDCxta2Nl\ncnQgZHJlYW1hY3JvQERyZWFtYWNyby5sb2N"#,
            r#"hbCAoRHJlYW1hY3JvKTAeFw0yMTAz\nMTcxNDQwMzZaFw0yMzA2MTcxNDQwMzZaMFkxJzAlBgNVBAoTHm1rY2Vyd"#,
            r#"CBkZXZl\nbG9wbWVudCBjZXJ0aWZpY2F0ZTEuMCwGA1UECwwlZHJlYW1hY3JvQERyZWFtYWNy\nby5sb2NhbCAoR"#,
            r#"HJlYW1hY3JvKTCCASIwDQYJKoZIhvcNAQEBBQADggEPADCCAQoC\nggEBAND5z74uQNN1rDnmykK70xYxy9V2tgF"#,
            r#"lnmpnLsOySmFJRJCnblwi7fgYldU8\n3G1tbHUJAKZ0uXCpe+g99S3n+nP2qx+F0BvMV25lCAZ3sZNA5MkEOsCGb"#,
            r#"b6JWxDI\nYceEXrya435KBP4C1ESwnJmgc1i2ONYQgdD74UcQOrBRWePpS330seXJ8KM5nn5b\nIGIoKPIw2i2z+"#,
            r#"AN6ntGLhfaQxOo0wgio9RwBo/kRCTjVslsWEp73Xmo31vV1EhIo\nUqaJZ46zGBMH878RovkuwFjBn8GIgwOTfRp"#,
            r#"m/NEl6WhqwhHfPiGspCoF8HSV94h2\nI+kkizmtclASJYfz2B6CmWwtt+sCAwEAAaNgMF4wDgYDVR0PAQH"#,
            r#"/BAQDAgWgMBMG\nA1UdJQQMMAoGCCsGAQUFBwMBMB8GA1UdIwQYMBaAFO800LQ6Pa85RH4EbMmFH6ln\nF150MBY"#,
            r#"GA1UdEQQPMA2CC2V4YW1wbGUub3JnMA0GCSqGSIb3DQEBCwUAA4IBgQAP\nTsF53h7bvJcUXT3Y9yZ2vnW6xr9r9"#,
            r#"2tNnM1Gfo3D2Yyn9oLf2YrfJng6WZ04Fhqa\nWh0HOvE0n6yPNpm/Q7mh64DrgolZ8Ce5H4RTJDAabHU9XhEzfGS"#,
            r#"VtzRSFsz+szu1\nY30IV+08DxxqMmNPspYdpAET2Lwyk2WhnARGiGw11CRkQCEkVEe6d702vS9UGBUz\nDu6lmCY"#,
            r#"Cm0SbFrZ0CGgmHSHoTcCtf3EjVam7dPg3yWiPbWjvhXxgip6hz9sCqkhG\nWA5f+fPgSZ1I9U4i+uYnqjfrzwgC0"#,
            r#"8RwUYordm15F6gPvXw+KVwDO8yUYQoEH0b6\nAFJtbzoAXDysvBC6kWYFFOr62EaisaEkELTS"#,
            r#"/NrPD9ux1eKbxcxHCwEtVjgC0CL6\ngAxEAQ+9maJMbrAFhsOBbGGFC+mMCGg4eEyx6+iMB0oQe0W7QFeRUAFi7P"#,
            r#"tc/ocS\ntZ9lbrfX1/wrcTTWIYWE+xH6oeb4fhs29kxjHcf2l+tQzmpl0aP3Z/bMW4BSB+w=\n-----END"#,
            r#" CERTIFICATE-----\n","username":"example","password":"fixture-only"}]"#,
        ),
    )
}

fn example_reject() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Reject(Box::new(RejectNode {
            name: Some("reject-example".into()),
            ..RejectNode::default()
        }))],
        r#"[{"type":"reject","name":"reject-example"}]"#,
    )
}

fn example_rematch() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Rematch(Box::new(RematchNode {
            name: Some("rematch".into()),
            target_rematch_name: Some("rematch1".into()),
            target_sub_rule: Some("sub-rule1".into()),
            ..RematchNode::default()
        }))],
        concat!(
            r#"[{"type":"rematch","name":"rematch","target-rematch-name":"rematch1","target-sub-rule""#,
            r#":"sub-rule1"}]"#,
        ),
    )
}

fn example_shadowquic() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::ShadowQuic(Box::new(ShadowQuicNode {
            name: Some("shadowquic".into()),
            server: Some("www.example.com".into()),
            port: Some(10443),
            username: Some("username".into()),
            password: Some("password".into()),
            ..ShadowQuicNode::default()
        }))],
        concat!(
            r#"[{"type":"shadowquic","name":"shadowquic","server":"www.example.com","port":10443,"#,
            r#""username":"username","password":"password"}]"#,
        ),
    )
}

fn example_snell() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Snell(Box::new(SnellNode {
            name: Some("snell".into()),
            server: Some("server".into()),
            port: Some(44046),
            psk: Some("yourpsk".into()),
            ..SnellNode::default()
        }))],
        r#"[{"type":"snell","name":"snell","server":"server","port":44046,"psk":"yourpsk"}]"#,
    )
}

fn example_socks5() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Socks5(Box::new(Socks5Node {
            name: Some("socks".into()),
            server: Some("server".into()),
            port: Some(443),
            ..Socks5Node::default()
        }))],
        r#"[{"type":"socks5","name":"socks","server":"server","port":443}]"#,
    )
}

fn example_ss() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss1".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("password".into()),
            cipher: Some("chacha20-ietf-poly1305".into()),
            smux: Some(SingMuxOption {
                enabled: Some(false),
                protocol: Some("smux".into()),
                ..SingMuxOption::default()
            }),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss1","server":"server","port":443,"password":"password","cipher""#,
            r#":"chacha20-ietf-poly1305","smux":{"enabled":false,"protocol":"smux"}}]"#,
        ),
    )
}

fn example_ssh() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ssh(Box::new(SshNode {
            name: Some("ssh-example".into()),
            server: Some("192.0.2.8".into()),
            port: Some(22),
            username: Some("example".into()),
            password: Some("fixture-only".into()),
            ..SshNode::default()
        }))],
        concat!(
            r#"[{"type":"ssh","name":"ssh-example","server":"192.0.2.8","port":22,"username":"example","#,
            r#""password":"fixture-only"}]"#,
        ),
    )
}

fn example_ssr() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ssr(Box::new(SsrNode {
            name: Some("ssr".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("password".into()),
            cipher: Some("chacha20-ietf".into()),
            obfs: Some("tls1.2_ticket_auth".into()),
            protocol: Some("auth_sha1_v4".into()),
            ..SsrNode::default()
        }))],
        concat!(
            r#"[{"type":"ssr","name":"ssr","server":"server","port":443,"password":"password","cipher""#,
            r#":"chacha20-ietf","obfs":"tls1.2_ticket_auth","protocol":"auth_sha1_v4"}]"#,
        ),
    )
}

fn example_sudoku() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Sudoku(Box::new(SudokuNode {
            name: Some("sudoku".into()),
            server: Some("server_ip/domain".into()),
            port: Some(443),
            key: Some("<client_key>".into()),
            aead_method: Some("chacha20-poly1305".into()),
            padding_rate: Some(0.25),
            table_type: Some("prefer_ascii".into()),
            enable_pure_downlink: Some(false),
            httpmask: Some(SudokuHttpMaskOptions {
                disable: Some(false),
                mode: Some("legacy".into()),
                ..SudokuHttpMaskOptions::default()
            }),
            ..SudokuNode::default()
        }))],
        concat!(
            r#"[{"type":"sudoku","name":"sudoku","server":"server_ip/domain","port":443,"key""#,
            r#":"<client_key>","aead-method":"chacha20-poly1305","padding-rate":0.25,"table-type""#,
            r#":"prefer_ascii","enable-pure-downlink":false,"httpmask":{"disable":false,"mode""#,
            r#":"legacy"}}]"#,
        ),
    )
}

fn example_tailscale() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Tailscale(Box::new(TailscaleNode {
            name: Some("tailscale".into()),
            udp: Some(true),
            ..TailscaleNode::default()
        }))],
        r#"[{"type":"tailscale","name":"tailscale","udp":true}]"#,
    )
}

fn example_trojan() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Trojan(Box::new(TrojanNode {
            name: Some("trojan".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("yourpsk".into()),
            ..TrojanNode::default()
        }))],
        r#"[{"type":"trojan","name":"trojan","server":"server","port":443,"password":"yourpsk"}]"#,
    )
}

fn example_trusttunnel() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::TrustTunnel(Box::new(TrustTunnelNode {
            name: Some("trusttunnel".into()),
            server: Some("1.2.3.4".into()),
            port: Some(443),
            username: Some("username".into()),
            password: Some("password".into()),
            udp: Some(true),
            health_check: Some(true),
            ..TrustTunnelNode::default()
        }))],
        concat!(
            r#"[{"type":"trusttunnel","name":"trusttunnel","server":"1.2.3.4","port":443,"username""#,
            r#":"username","password":"password","udp":true,"health-check":true}]"#,
        ),
    )
}

fn example_tuic() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Tuic(Box::new(TuicNode {
            name: Some("tuic".into()),
            server: Some("www.example.com".into()),
            port: Some(10443),
            token: Some("TOKEN".into()),
            uuid: Some("00000000-0000-0000-0000-000000000001".into()),
            password: Some("PASSWORD_1".into()),
            reduce_rtt: Some(true),
            request_timeout: Some(8000),
            udp_relay_mode: Some("native".into()),
            disable_sni: Some(true),
            ..TuicNode::default()
        }))],
        concat!(
            r#"[{"type":"tuic","name":"tuic","server":"www.example.com","port":10443,"token":"TOKEN","#,
            r#""uuid":"00000000-0000-0000-0000-000000000001","password":"PASSWORD_1","reduce-rtt":true,"#,
            r#""request-timeout":8000,"udp-relay-mode":"native","disable-sni":true}]"#,
        ),
    )
}

fn example_vless() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vless(Box::new(VlessNode {
            name: Some("vless-tcp".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            network: Some("tcp".into()),
            servername: Some("example.com".into()),
            ..VlessNode::default()
        }))],
        concat!(
            r#"[{"type":"vless","name":"vless-tcp","server":"server","port":443,"uuid":"uuid","network""#,
            r#":"tcp","servername":"example.com"}]"#,
        ),
    )
}

fn example_vmess() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vmess(Box::new(VmessNode {
            name: Some("vmess".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            alter_id: Some(32),
            cipher: Some("auto".into()),
            ..VmessNode::default()
        }))],
        concat!(
            r#"[{"type":"vmess","name":"vmess","server":"server","port":443,"uuid":"uuid","alterId":32,"#,
            r#""cipher":"auto"}]"#,
        ),
    )
}

fn example_wireguard() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::WireGuard(Box::new(WireGuardNode {
            server: Some("162.159.192.1".into()),
            port: Some(2480),
            public_key: Some("Cr8hWlKvtDt7nrvf+f0brNQQzabAqrjfBvas9pmowjo=".into()),
            reserved: Some(WireGuardReserved::Base64("U4An".into())),
            name: Some("wg".into()),
            ip: Some("172.16.0.2".into()),
            ipv6: Some("fd01:5ca1:ab1e:80fa:ab85:6eea:213f:f4a5".into()),
            private_key: Some("eCtXsJZ27+4PbhDkHnB923tkUn2Gj59wZw5wFA75MnU=".into()),
            udp: Some(true),
            ..WireGuardNode::default()
        }))],
        concat!(
            r#"[{"type":"wireguard","server":"162.159.192.1","port":2480,"public-key""#,
            r#":"Cr8hWlKvtDt7nrvf+f0brNQQzabAqrjfBvas9pmowjo=","reserved":"U4An","name":"wg","ip""#,
            r#":"172.16.0.2","ipv6":"fd01:5ca1:ab1e:80fa:ab85:6eea:213f:f4a5","private-key""#,
            r#":"eCtXsJZ27+4PbhDkHnB923tkUn2Gj59wZw5wFA75MnU=","udp":true}]"#,
        ),
    )
}

fn example_zerotier() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::ZeroTier(Box::new(ZeroTierNode {
            name: Some("zerotier".into()),
            network: Some("0123456789abcdef".into()),
            udp: Some(true),
            ..ZeroTierNode::default()
        }))],
        r#"[{"type":"zerotier","name":"zerotier","network":"0123456789abcdef","udp":true}]"#,
    )
}

fn example_naive() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Naive(Box::new(NaiveNode {
            name: Some("naive".into()),
            server: Some("192.0.2.1".into()),
            port: Some(443),
            username: Some("user".into()),
            password: Some("fixture-only".into()),
            protocol: Some("https".into()),
            ..NaiveNode::default()
        }))],
        concat!(
            r#"[{"type":"naive","name":"naive","server":"192.0.2.1","port":443,"username":"user","#,
            r#""password":"fixture-only","protocol":"https"}]"#,
        ),
    )
}

fn upstream_snell_shadow_tls() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Snell(Box::new(SnellNode {
            name: Some("snell-shadow-tls".into()),
            server: Some("server".into()),
            port: Some(44046),
            psk: Some("yourpsk".into()),
            obfs_opts: Some(SnellObfsOptions::ShadowTls(SnellShadowTlsObfsOptions {
                password: Some("shadow_tls_password".into()),
                host: Some("bing.com".into()),
                version: Some(2),
                alpn: Some(vec!["h2".into(), "http/1.1".into()]),
                ..SnellShadowTlsObfsOptions::default()
            })),
            ..SnellNode::default()
        }))],
        concat!(
            r#"[{"type":"snell","name":"snell-shadow-tls","server":"server","port":44046,"psk""#,
            r#":"yourpsk","obfs-opts":{"mode":"shadow-tls","password":"shadow_tls_password","host""#,
            r#":"bing.com","version":2,"alpn":["h2","http/1.1"]}}]"#,
        ),
    )
}

fn upstream_snell_restls() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Snell(Box::new(SnellNode {
            name: Some("snell-restls".into()),
            server: Some("server".into()),
            port: Some(44046),
            psk: Some("yourpsk".into()),
            obfs_opts: Some(SnellObfsOptions::Restls(SnellRestlsObfsOptions {
                password: Some("restls_password".into()),
                host: Some("bing.com".into()),
                version_hint: Some("tls13".into()),
                ..SnellRestlsObfsOptions::default()
            })),
            ..SnellNode::default()
        }))],
        concat!(
            r#"[{"type":"snell","name":"snell-restls","server":"server","port":44046,"psk":"yourpsk","#,
            r#""obfs-opts":{"mode":"restls","password":"restls_password","host":"bing.com","#,
            r#""version-hint":"tls13"}}]"#,
        ),
    )
}

fn upstream_snell_jls() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Snell(Box::new(SnellNode {
            name: Some("snell-jls".into()),
            server: Some("server".into()),
            port: Some(44046),
            psk: Some("yourpsk".into()),
            obfs_opts: Some(SnellObfsOptions::Jls(SnellJlsObfsOptions {
                host: Some("bing.com".into()),
                username: Some("jls-user".into()),
                password: Some("jls_password".into()),
                ..SnellJlsObfsOptions::default()
            })),
            ..SnellNode::default()
        }))],
        concat!(
            r#"[{"type":"snell","name":"snell-jls","server":"server","port":44046,"psk":"yourpsk","#,
            r#""obfs-opts":{"mode":"jls","host":"bing.com","username":"jls-user","password""#,
            r#":"jls_password"}}]"#,
        ),
    )
}

fn upstream_ss2() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss2".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("password".into()),
            cipher: Some("chacha20-ietf-poly1305".into()),
            plugin: Some("obfs".into()),
            plugin_opts: Some(SsPluginOptions::Obfs(SsObfsOptions {
                mode: Some("tls".into()),
                ..SsObfsOptions::default()
            })),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss2","server":"server","port":443,"password":"password","cipher""#,
            r#":"chacha20-ietf-poly1305","plugin":"obfs","plugin-opts":{"mode":"tls"}}]"#,
        ),
    )
}

fn upstream_ss3() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss3".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("password".into()),
            cipher: Some("chacha20-ietf-poly1305".into()),
            plugin: Some("v2ray-plugin".into()),
            plugin_opts: Some(SsPluginOptions::V2rayPlugin(SsV2rayPluginOptions {
                mode: Some("websocket".into()),
                ..SsV2rayPluginOptions::default()
            })),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss3","server":"server","port":443,"password":"password","cipher""#,
            r#":"chacha20-ietf-poly1305","plugin":"v2ray-plugin","plugin-opts":{"mode":"websocket"}}]"#,
        ),
    )
}

fn upstream_ss4_shadow_tls() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss4-shadow-tls".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("password".into()),
            cipher: Some("chacha20-ietf-poly1305".into()),
            plugin: Some("shadow-tls".into()),
            plugin_opts: Some(SsPluginOptions::ShadowTls(SsShadowTlsOptions {
                password: Some("shadow_tls_password".into()),
                host: Some("cloud.tencent.com".into()),
                version: Some(2),
                ..SsShadowTlsOptions::default()
            })),
            client_fingerprint: Some("chrome".into()),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss4-shadow-tls","server":"server","port":443,"password":"password","#,
            r#""cipher":"chacha20-ietf-poly1305","plugin":"shadow-tls","plugin-opts":{"password""#,
            r#":"shadow_tls_password","host":"cloud.tencent.com","version":2},"client-fingerprint""#,
            r#":"chrome"}]"#,
        ),
    )
}

fn upstream_ss5() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss5".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("password".into()),
            cipher: Some("chacha20-ietf-poly1305".into()),
            plugin: Some("gost-plugin".into()),
            plugin_opts: Some(SsPluginOptions::GostPlugin(SsGostPluginOptions {
                mode: Some("websocket".into()),
                ..SsGostPluginOptions::default()
            })),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss5","server":"server","port":443,"password":"password","cipher""#,
            r#":"chacha20-ietf-poly1305","plugin":"gost-plugin","plugin-opts":{"mode":"websocket"}}]"#,
        ),
    )
}

fn upstream_ss_jls() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss-jls".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("password".into()),
            cipher: Some("chacha20-ietf-poly1305".into()),
            plugin: Some("jls".into()),
            plugin_opts: Some(SsPluginOptions::Jls(SsJlsOptions {
                host: Some("www.example.com".into()),
                username: Some("jls-user".into()),
                password: Some("jls-password".into()),
                ..SsJlsOptions::default()
            })),
            client_fingerprint: Some("chrome".into()),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss-jls","server":"server","port":443,"password":"password","#,
            r#""cipher":"chacha20-ietf-poly1305","plugin":"jls","plugin-opts":{"host":"www.example.com","#,
            r#""username":"jls-user","password":"jls-password"},"client-fingerprint":"chrome"}]"#,
        ),
    )
}

fn upstream_ss_restls_tls13() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss-restls-tls13".into()),
            server: Some("192.0.2.7".into()),
            port: Some(443),
            password: Some("fixture-only".into()),
            cipher: Some("chacha20-ietf-poly1305".into()),
            plugin: Some("restls".into()),
            plugin_opts: Some(SsPluginOptions::Restls(SsRestlsOptions {
                password: Some("fixture-only".into()),
                host: Some("www.microsoft.com".into()),
                version_hint: Some("tls13".into()),
                restls_script: Some("300?100<1,400~100,350~100,600~100,300~200,300~100".into()),
                ..SsRestlsOptions::default()
            })),
            client_fingerprint: Some("chrome".into()),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss-restls-tls13","server":"192.0.2.7","port":443,"password""#,
            r#":"fixture-only","cipher":"chacha20-ietf-poly1305","plugin":"restls","plugin-opts""#,
            r#":{"password":"fixture-only","host":"www.microsoft.com","version-hint":"tls13","#,
            r#""restls-script":"300?100<1,400~100,350~100,600~100,300~200,300~100"},"#,
            r#""client-fingerprint":"chrome"}]"#,
        ),
    )
}

fn upstream_ss_restls_tls12() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss-restls-tls12".into()),
            server: Some("192.0.2.7".into()),
            port: Some(443),
            password: Some("fixture-only".into()),
            cipher: Some("chacha20-ietf-poly1305".into()),
            plugin: Some("restls".into()),
            plugin_opts: Some(SsPluginOptions::Restls(SsRestlsOptions {
                password: Some("fixture-only".into()),
                host: Some("vscode.dev".into()),
                version_hint: Some("tls12".into()),
                restls_script: Some("1000?100<1,500~100,350~100,600~100,400~200".into()),
                ..SsRestlsOptions::default()
            })),
            client_fingerprint: Some("chrome".into()),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss-restls-tls12","server":"192.0.2.7","port":443,"password""#,
            r#":"fixture-only","cipher":"chacha20-ietf-poly1305","plugin":"restls","plugin-opts""#,
            r#":{"password":"fixture-only","host":"vscode.dev","version-hint":"tls12","restls-script""#,
            r#":"1000?100<1,500~100,350~100,600~100,400~200"},"client-fingerprint":"chrome"}]"#,
        ),
    )
}

fn upstream_ss_kcptun() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss-kcptun".into()),
            server: Some("192.0.2.7".into()),
            port: Some(443),
            password: Some("fixture-only".into()),
            cipher: Some("chacha20-ietf-poly1305".into()),
            plugin: Some("kcptun".into()),
            plugin_opts: Some(SsPluginOptions::Kcptun(SsKcptunOptions {
                key: Some("it's a secrect".into()),
                crypt: Some("aes".into()),
                mode: Some("fast".into()),
                conn: Some(1),
                autoexpire: Some(0),
                scavengettl: Some(600),
                mtu: Some(1350),
                ratelimit: Some(0),
                sndwnd: Some(128),
                rcvwnd: Some(512),
                datashard: Some(10),
                parityshard: Some(3),
                dscp: Some(0),
                nocomp: Some(false),
                acknodelay: Some(false),
                nodelay: Some(0),
                interval: Some(50),
                resend: Some(0),
                sockbuf: Some(4_194_304),
                smuxver: Some(1),
                smuxbuf: Some(4_194_304),
                framesize: Some(8192),
                streambuf: Some(2_097_152),
                keepalive: Some(10),
                ..SsKcptunOptions::default()
            })),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss-kcptun","server":"192.0.2.7","port":443,"password""#,
            r#":"fixture-only","cipher":"chacha20-ietf-poly1305","plugin":"kcptun","plugin-opts":{"key""#,
            r#":"it's a secrect","crypt":"aes","mode":"fast","conn":1,"autoexpire":0,"scavengettl":600,"#,
            r#""mtu":1350,"ratelimit":0,"sndwnd":128,"rcvwnd":512,"datashard":10,"parityshard":3,"dscp""#,
            r#":0,"nocomp":false,"acknodelay":false,"nodelay":0,"interval":50,"resend":0,"sockbuf""#,
            r#":4194304,"smuxver":1,"smuxbuf":4194304,"framesize":8192,"streambuf":2097152,"keepalive""#,
            r#":10}}]"#,
        ),
    )
}

fn upstream_vmess_mkcp() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vmess(Box::new(VmessNode {
            name: Some("vmess-mkcp".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            alter_id: Some(32),
            cipher: Some("auto".into()),
            network: Some("mkcp".into()),
            mkcp_opts: Some(MkcpOptions {
                mtu: Some(1350),
                tti: Some(50),
                uplink_capacity: Some(5),
                downlink_capacity: Some(20),
                congestion: Some(false),
                write_buffer: Some(2_097_152),
                read_buffer: Some(2_097_152),
                seed: Some(String::new()),
                header: Some(String::new()),
            }),
            ..VmessNode::default()
        }))],
        concat!(
            r#"[{"type":"vmess","name":"vmess-mkcp","server":"server","port":443,"uuid":"uuid","#,
            r#""alterId":32,"cipher":"auto","network":"mkcp","mkcp-opts":{"mtu":1350,"tti":50,"#,
            r#""uplink-capacity":5,"downlink-capacity":20,"congestion":false,"write-buffer":2097152,"#,
            r#""read-buffer":2097152,"seed":"","header":""}}]"#,
        ),
    )
}

fn upstream_vmess_mekya() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vmess(Box::new(VmessNode {
            name: Some("vmess-mekya".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            alter_id: Some(32),
            cipher: Some("auto".into()),
            network: Some("mekya".into()),
            tls: Some(true),
            mekya_opts: Some(MekyaOptions {
                url: Some("https://server:443/mekya".into()),
                h2_pool_size: Some(8),
                max_write_delay: Some(80),
                max_request_size: Some(96000),
                polling_interval_initial: Some(200),
                kcp: Some(MkcpOptions {
                    mtu: Some(1350),
                    tti: Some(15),
                    uplink_capacity: Some(40),
                    downlink_capacity: Some(2000),
                    congestion: Some(false),
                    write_buffer: Some(67_108_864),
                    read_buffer: Some(67_108_864),
                    seed: Some(String::new()),
                    header: Some(String::new()),
                }),
                ..MekyaOptions::default()
            }),
            ..VmessNode::default()
        }))],
        concat!(
            r#"[{"type":"vmess","name":"vmess-mekya","server":"server","port":443,"uuid":"uuid","#,
            r#""alterId":32,"cipher":"auto","network":"mekya","tls":true,"mekya-opts":{"url":"https:/"#,
            r#"/server:443/mekya","h2-pool-size":8,"max-write-delay":80,"max-request-size":96000,"#,
            r#""polling-interval-initial":200,"kcp":{"mtu":1350,"tti":15,"uplink-capacity":40,"#,
            r#""downlink-capacity":2000,"congestion":false,"write-buffer":67108864,"read-buffer""#,
            r#":67108864,"seed":"","header":""}}}]"#,
        ),
    )
}

fn upstream_vmess_h2() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vmess(Box::new(VmessNode {
            name: Some("vmess-h2".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            alter_id: Some(32),
            cipher: Some("auto".into()),
            network: Some("h2".into()),
            tls: Some(true),
            h2_opts: Some(Http2Options {
                host: Some(vec![
                    "http.example.com".into(),
                    "http-alt.example.com".into(),
                ]),
                path: Some("/".into()),
            }),
            ..VmessNode::default()
        }))],
        concat!(
            r#"[{"type":"vmess","name":"vmess-h2","server":"server","port":443,"uuid":"uuid","alterId""#,
            r#":32,"cipher":"auto","network":"h2","tls":true,"h2-opts":{"host":["http.example.com","#,
            r#""http-alt.example.com"],"path":"/"}}]"#,
        ),
    )
}

fn upstream_vmess_http() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vmess(Box::new(VmessNode {
            name: Some("vmess-http".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            alter_id: Some(32),
            cipher: Some("auto".into()),
            ..VmessNode::default()
        }))],
        concat!(
            r#"[{"type":"vmess","name":"vmess-http","server":"server","port":443,"uuid":"uuid","#,
            r#""alterId":32,"cipher":"auto"}]"#,
        ),
    )
}

fn upstream_vmess_grpc() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vmess(Box::new(VmessNode {
            name: Some("vmess-grpc".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            alter_id: Some(32),
            cipher: Some("auto".into()),
            network: Some("grpc".into()),
            tls: Some(true),
            servername: Some("example.com".into()),
            grpc_opts: Some(GrpcOptions {
                grpc_service_name: Some("example".into()),
                ..GrpcOptions::default()
            }),
            ..VmessNode::default()
        }))],
        concat!(
            r#"[{"type":"vmess","name":"vmess-grpc","server":"server","port":443,"uuid":"uuid","#,
            r#""alterId":32,"cipher":"auto","network":"grpc","tls":true,"servername":"example.com","#,
            r#""grpc-opts":{"grpc-service-name":"example"}}]"#,
        ),
    )
}

fn upstream_vless_vision() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vless(Box::new(VlessNode {
            name: Some("vless-vision".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            flow: Some("xtls-rprx-vision".into()),
            tls: Some(true),
            udp: Some(true),
            network: Some("tcp".into()),
            client_fingerprint: Some("chrome".into()),
            ..VlessNode::default()
        }))],
        concat!(
            r#"[{"type":"vless","name":"vless-vision","server":"server","port":443,"uuid":"uuid","flow""#,
            r#":"xtls-rprx-vision","tls":true,"udp":true,"network":"tcp","client-fingerprint""#,
            r#":"chrome"}]"#,
        ),
    )
}

fn upstream_vless_ws() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vless(Box::new(VlessNode {
            name: Some("vless-ws".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            tls: Some(true),
            udp: Some(true),
            network: Some("ws".into()),
            ws_opts: Some(WsOptions {
                path: Some("/".into()),
                headers: Some(std::collections::BTreeMap::from([(
                    "Host".into(),
                    "example.com".into(),
                )])),
                ..WsOptions::default()
            }),
            servername: Some("example.com".into()),
            ..VlessNode::default()
        }))],
        concat!(
            r#"[{"type":"vless","name":"vless-ws","server":"server","port":443,"uuid":"uuid","tls":true,"#,
            r#""udp":true,"network":"ws","ws-opts":{"path":"/","headers":{"Host":"example.com"}},"#,
            r#""servername":"example.com"}]"#,
        ),
    )
}

fn upstream_vless_xhttp() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vless(Box::new(VlessNode {
            name: Some("vless-xhttp".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            tls: Some(true),
            alpn: Some(vec!["h2".into()]),
            udp: Some(true),
            encryption: Some(String::new()),
            network: Some("xhttp".into()),
            xhttp_opts: Some(XhttpOptions {
                path: Some("/".into()),
                host: Some("xxx.com".into()),
                ..XhttpOptions::default()
            }),
            servername: Some("xxx.com".into()),
            client_fingerprint: Some("chrome".into()),
            ..VlessNode::default()
        }))],
        concat!(
            r#"[{"type":"vless","name":"vless-xhttp","server":"server","port":443,"uuid":"uuid","tls""#,
            r#":true,"alpn":["h2"],"udp":true,"encryption":"","network":"xhttp","xhttp-opts":{"path":""#,
            r#"/","host":"xxx.com"},"servername":"xxx.com","client-fingerprint":"chrome"}]"#,
        ),
    )
}

fn upstream_trojan_grpc() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Trojan(Box::new(TrojanNode {
            name: Some("trojan-grpc".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("example".into()),
            sni: Some("example.com".into()),
            udp: Some(true),
            network: Some("grpc".into()),
            grpc_opts: Some(GrpcOptions {
                grpc_service_name: Some("example".into()),
                ..GrpcOptions::default()
            }),
            ..TrojanNode::default()
        }))],
        concat!(
            r#"[{"type":"trojan","name":"trojan-grpc","server":"server","port":443,"password":"example","#,
            r#""sni":"example.com","udp":true,"network":"grpc","grpc-opts":{"grpc-service-name""#,
            r#":"example"}}]"#,
        ),
    )
}

fn upstream_trojan_ws() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Trojan(Box::new(TrojanNode {
            name: Some("trojan-ws".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("example".into()),
            sni: Some("example.com".into()),
            udp: Some(true),
            network: Some("ws".into()),
            ..TrojanNode::default()
        }))],
        concat!(
            r#"[{"type":"trojan","name":"trojan-ws","server":"server","port":443,"password":"example","#,
            r#""sni":"example.com","udp":true,"network":"ws"}]"#,
        ),
    )
}

fn upstream_trojan_xtls() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Trojan(Box::new(TrojanNode {
            name: Some("trojan-xtls".into()),
            server: Some("server".into()),
            port: Some(443),
            password: Some("yourpsk".into()),
            ..TrojanNode::default()
        }))],
        concat!(
            r#"[{"type":"trojan","name":"trojan-xtls","server":"server","port":443,"password""#,
            r#":"yourpsk"}]"#,
        ),
    )
}

fn upstream_masque_h3_l4proxy() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![
OutboundNode::Masque(Box::new(MasqueNode{
name:Some("masque-h3-l4proxy".into()),
server:Some("162.159.198.1".into()),
port:Some(443),
private_key:Some(concat!(
"MHcCAQEEILI1eOtnbEIh89Fj4yNDuFR6UjayCKI3NdLl3DhetimWoAoGCCqGSM49AwEHoUQDQgAEgyXrE8v+hHsH",
"y3ewSb3WcRjYgCrM9T9hiE0Uv6k2DZ1+4kefrDT9v1Q/8wdRigTf6t6gGNUV8W+IUMdrfUt+9g==",
).into()),
public_key:Some(concat!(
"MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEIaU7MToJm9NKp8YfGxR6r+/h4mcG7SxI8tsW8OR1A5tv",
"/zCzVbCRRh2t87/kxnP6lAy0lkr7qYwu+ox+k3dr6w==",
).into()),
udp:Some(false),
network:Some("h3-l4proxy".into()),
..MasqueNode::default()
})),
],
        concat!(
            r#"[{"type":"masque","name":"masque-h3-l4proxy","server":"162.159.198.1","port":443,"#,
            r#""private-key":"MHcCAQEEILI1eOtnbEIh89Fj4yNDuFR6UjayCKI3NdLl3DhetimWoAoGCCqGSM49AwEHoUQDQ"#,
            r#"gAEgyXrE8v+hHsHy3ewSb3WcRjYgCrM9T9hiE0Uv6k2DZ1+4kefrDT9v1Q/8wdRigTf6t6gGNUV8W+IUMdrfUt+9"#,
            r#"g==","public-key":"MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEIaU7MToJm9NKp8YfGxR6r+"#,
            r#"/h4mcG7SxI8tsW8OR1A5tv/zCzVbCRRh2t87/kxnP6lAy0lkr7qYwu+ox+k3dr6w==","udp":false,"#,
            r#""network":"h3-l4proxy"}]"#,
        ),
    )
}

fn upstream_masque_h2() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![
OutboundNode::Masque(Box::new(MasqueNode{
name:Some("masque-h2".into()),
server:Some("162.159.198.2".into()),
port:Some(443),
private_key:Some(concat!(
"MHcCAQEEILI1eOtnbEIh89Fj4yNDuFR6UjayCKI3NdLl3DhetimWoAoGCCqGSM49AwEHoUQDQgAEgyXrE8v+hHsH",
"y3ewSb3WcRjYgCrM9T9hiE0Uv6k2DZ1+4kefrDT9v1Q/8wdRigTf6t6gGNUV8W+IUMdrfUt+9g==",
).into()),
public_key:Some(concat!(
"MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEIaU7MToJm9NKp8YfGxR6r+/h4mcG7SxI8tsW8OR1A5tv",
"/zCzVbCRRh2t87/kxnP6lAy0lkr7qYwu+ox+k3dr6w==",
).into()),
ip:Some("172.16.0.2".into()),
ipv6:Some("2606:4700:110:84c0:163a:4914:a0ad:3342".into()),
mtu:Some(1280),
udp:Some(true),
network:Some("h2".into()),
..MasqueNode::default()
})),
],
        concat!(
            r#"[{"type":"masque","name":"masque-h2","server":"162.159.198.2","port":443,"private-key""#,
            r#":"MHcCAQEEILI1eOtnbEIh89Fj4yNDuFR6UjayCKI3NdLl3DhetimWoAoGCCqGSM49AwEHoUQDQgAEgyXrE8v+hH"#,
            r#"sHy3ewSb3WcRjYgCrM9T9hiE0Uv6k2DZ1+4kefrDT9v1Q/8wdRigTf6t6gGNUV8W+IUMdrfUt+9g==","#,
            r#""public-key":"MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEIaU7MToJm9NKp8YfGxR6r+"#,
            r#"/h4mcG7SxI8tsW8OR1A5tv/zCzVbCRRh2t87/kxnP6lAy0lkr7qYwu+ox+k3dr6w==","ip":"172.16.0.2","#,
            r#""ipv6":"2606:4700:110:84c0:163a:4914:a0ad:3342","mtu":1280,"udp":true,"network":"h2"}]"#,
        ),
    )
}

fn positive_dialer_reference() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![
            OutboundNode::GostRelay(Box::new(GostRelayNode {
                name: Some("gost-relay-hop".into()),
                server: Some("relay.example.com".into()),
                port: Some(443),
                udp: Some(true),
                tls: Some(true),
                ..GostRelayNode::default()
            })),
            OutboundNode::Ss(Box::new(SsNode {
                basic: BasicOption {
                    dialer_proxy: Some("gost-relay-hop".into()),
                    ..BasicOption::default()
                },
                name: Some("ss6-gost-relay".into()),
                server: Some("127.0.0.1".into()),
                port: Some(12345),
                password: Some("password".into()),
                cipher: Some("chacha20-ietf-poly1305".into()),
                udp: Some(true),
                ..SsNode::default()
            })),
        ],
        concat!(
            r#"[{"type":"gost-relay","name":"gost-relay-hop","server":"relay.example.com","port":443,"#,
            r#""udp":true,"tls":true},{"type":"ss","dialer-proxy":"gost-relay-hop","name""#,
            r#":"ss6-gost-relay","server":"127.0.0.1","port":12345,"password":"password","cipher""#,
            r#":"chacha20-ietf-poly1305","udp":true}]"#,
        ),
    )
}

fn accept_distinct_case_sensitive_names() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![
            OutboundNode::Direct(Box::new(DirectNode {
                name: Some("direct-example".into()),
                ..DirectNode::default()
            })),
            OutboundNode::Direct(Box::new(DirectNode {
                name: Some("DIRECT-EXAMPLE".into()),
                ..DirectNode::default()
            })),
        ],
        r#"[{"type":"direct","name":"direct-example"},{"type":"direct","name":"DIRECT-EXAMPLE"}]"#,
    )
}

fn accept_empty_by_decoder() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Direct(Box::new(DirectNode {
            name: Some(String::new()),
            ..DirectNode::default()
        }))],
        r#"[{"type":"direct","name":""}]"#,
    )
}

fn accept_direct_ignores_dialer() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Direct(Box::new(DirectNode {
            basic: BasicOption {
                dialer_proxy: Some("missing".into()),
                ..BasicOption::default()
            },
            name: Some("direct-example".into()),
            ..DirectNode::default()
        }))],
        r#"[{"type":"direct","dialer-proxy":"missing","name":"direct-example"}]"#,
    )
}

fn accept_dialer_builtin() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Socks5(Box::new(Socks5Node {
            basic: BasicOption {
                dialer_proxy: Some("DIRECT".into()),
                ..BasicOption::default()
            },
            name: Some("dial-outbound".into()),
            server: Some("server".into()),
            port: Some(443),
            ..Socks5Node::default()
        }))],
        concat!(
            r#"[{"type":"socks5","dialer-proxy":"DIRECT","name":"dial-outbound","server":"server","#,
            r#""port":443}]"#,
        ),
    )
}

fn accept_smux_wrapper() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss-base".into()),
            server: Some("192.0.2.10".into()),
            port: Some(443),
            password: Some("fixture-only".into()),
            cipher: Some("aes-128-gcm".into()),
            smux: Some(SingMuxOption {
                enabled: Some(true),
                protocol: Some("yamux".into()),
                only_tcp: Some(true),
                ..SingMuxOption::default()
            }),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss-base","server":"192.0.2.10","port":443,"password""#,
            r#":"fixture-only","cipher":"aes-128-gcm","smux":{"enabled":true,"protocol":"yamux","#,
            r#""only-tcp":true}}]"#,
        ),
    )
}

fn accept_smux_disabled_unknown_protocol() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Ss(Box::new(SsNode {
            name: Some("ss-base".into()),
            server: Some("192.0.2.10".into()),
            port: Some(443),
            password: Some("fixture-only".into()),
            cipher: Some("aes-128-gcm".into()),
            smux: Some(SingMuxOption {
                enabled: Some(false),
                protocol: Some("unknown".into()),
                ..SingMuxOption::default()
            }),
            ..SsNode::default()
        }))],
        concat!(
            r#"[{"type":"ss","name":"ss-base","server":"192.0.2.10","port":443,"password""#,
            r#":"fixture-only","cipher":"aes-128-gcm","smux":{"enabled":false,"protocol":"unknown"}}]"#,
        ),
    )
}

fn accept_snell_v6() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Snell(Box::new(SnellNode {
            name: Some("snell-6-example".into()),
            server: Some("192.0.2.1".into()),
            port: Some(443),
            psk: Some("public-placeholder-for-fixture-length".into()),
            udp: Some(true),
            version: Some(6),
            ..SnellNode::default()
        }))],
        concat!(
            r#"[{"type":"snell","name":"snell-6-example","server":"192.0.2.1","port":443,"psk""#,
            r#":"public-placeholder-for-fixture-length","udp":true,"version":6}]"#,
        ),
    )
}

fn accept_rematch_target_empty_but_present() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Rematch(Box::new(RematchNode {
            name: Some("r".into()),
            target_rematch_name: Some(String::new()),
            ..RematchNode::default()
        }))],
        r#"[{"type":"rematch","name":"r","target-rematch-name":""}]"#,
    )
}

fn accept_reality_key_shape() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vless(Box::new(VlessNode {
            name: Some("vless-tcp".into()),
            server: Some("server".into()),
            port: Some(443),
            uuid: Some("uuid".into()),
            tls: Some(true),
            network: Some("tcp".into()),
            reality_opts: Some(RealityOptions {
                public_key: Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into()),
                short_id: Some("0102".into()),
                ..RealityOptions::default()
            }),
            servername: Some("example.com".into()),
            ..VlessNode::default()
        }))],
        concat!(
            r#"[{"type":"vless","name":"vless-tcp","server":"server","port":443,"uuid":"uuid","tls""#,
            r#":true,"network":"tcp","reality-opts":{"public-key":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"#,
            r#"AAAAAAA","short-id":"0102"},"servername":"example.com"}]"#,
        ),
    )
}

fn accept_gost_relay_ws() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::GostRelay(Box::new(GostRelayNode {
            name: Some("gost-ws".into()),
            server: Some("192.0.2.1".into()),
            port: Some(443),
            ws: Some(true),
            ws_opts: Some(GostRelayWsOptions {
                path: Some("/relay".into()),
                headers: Some(std::collections::BTreeMap::from([(
                    "Host".into(),
                    "relay.example.test".into(),
                )])),
            }),
            tls: Some(true),
            sni: Some("relay.example.test".into()),
            name_cert_verify: Some("cert.example.test".into()),
            ..GostRelayNode::default()
        }))],
        concat!(
            r#"[{"type":"gost-relay","name":"gost-ws","server":"192.0.2.1","port":443,"ws":true,"#,
            r#""ws-opts":{"path":"/relay","headers":{"Host":"relay.example.test"}},"tls":true,"#,
            r#""sni":"relay.example.test","name-cert-verify":"cert.example.test"}]"#,
        ),
    )
}

fn accept_snell_v6_userkey() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Snell(Box::new(SnellNode {
            name: Some("snell-user".into()),
            server: Some("192.0.2.1".into()),
            port: Some(443),
            psk: Some("fixture-only-psk".into()),
            userkey: Some("fixture-user".into()),
            version: Some(6),
            ..SnellNode::default()
        }))],
        concat!(
            r#"[{"type":"snell","name":"snell-user","server":"192.0.2.1","port":443,"#,
            r#""psk":"fixture-only-psk","userkey":"fixture-user","version":6}]"#,
        ),
    )
}

fn accept_tailscale_tags() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Tailscale(Box::new(TailscaleNode {
            name: Some("tailscale-tags".into()),
            advertise_tags: Some(vec!["tag:relay".into(), "tag:lab-1".into()]),
            ..TailscaleNode::default()
        }))],
        concat!(
            r#"[{"type":"tailscale","name":"tailscale-tags","#,
            r#""advertise-tags":["tag:relay","tag:lab-1"]}]"#,
        ),
    )
}

fn accept_sudoku_v2() -> (Vec<OutboundNode>, &'static str) {
    // Fixture-only X25519 client private key and server public key, unpadded base64url.
    (
        vec![OutboundNode::Sudoku(Box::new(SudokuNode {
            name: Some("sudoku-v2".into()),
            server: Some("192.0.2.1".into()),
            port: Some(443),
            key: Some("Xu5YPadMo6x2ANVEF7E8AOgNXasTia4SgGmMIz85z1Y".into()),
            padding_rate: Some(0.35),
            server_key: Some("K5keYKnuM56Vv5sIoKjLNLEopcGF8PAe_QZzWcFaoQE".into()),
            udp_mode: Some("force".into()),
            conns: Some(3),
            ..SudokuNode::default()
        }))],
        concat!(
            r#"[{"type":"sudoku","name":"sudoku-v2","server":"192.0.2.1","port":443,"#,
            r#""key":"Xu5YPadMo6x2ANVEF7E8AOgNXasTia4SgGmMIz85z1Y","padding-rate":0.35,"#,
            r#""server-key":"K5keYKnuM56Vv5sIoKjLNLEopcGF8PAe_QZzWcFaoQE","#,
            r#""udp-mode":"force","conns":3}]"#,
        ),
    )
}

fn accept_xhttp_receive_buffers() -> (Vec<OutboundNode>, &'static str) {
    (
        vec![OutboundNode::Vless(Box::new(VlessNode {
            name: Some("xhttp-buffers".into()),
            server: Some("192.0.2.1".into()),
            port: Some(443),
            uuid: Some("00000000-0000-4000-8000-000000000001".into()),
            tls: Some(true),
            alpn: Some(vec!["h2".into()]),
            network: Some("xhttp".into()),
            xhttp_opts: Some(XhttpOptions {
                path: Some("/up".into()),
                mode: Some("stream-up".into()),
                max_receive_buffer_per_stream: Some(1_048_576),
                download_settings: Some(XhttpDownloadSettings {
                    path: Some("/down".into()),
                    max_receive_buffer_per_stream: Some(2_097_152),
                    ..XhttpDownloadSettings::default()
                }),
                ..XhttpOptions::default()
            }),
            servername: Some("xhttp.example.test".into()),
            ..VlessNode::default()
        }))],
        concat!(
            r#"[{"type":"vless","name":"xhttp-buffers","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":true,"alpn":["h2"],"#,
            r#""network":"xhttp","xhttp-opts":{"path":"/up","mode":"stream-up","#,
            r#""max-receive-buffer-per-stream":1048576,"download-settings":{"path":"/down","#,
            r#""max-receive-buffer-per-stream":2097152}},"servername":"xhttp.example.test"}]"#,
        ),
    )
}
