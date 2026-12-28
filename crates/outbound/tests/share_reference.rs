//! Exact wire fixtures from ShareLinkTests.Dialects, converter samples and
//! Naive links. Expected properties follow the Rust models' serialization order.

mod acceptance;

use mihomo_outbound::{parse_link, parse_subscription, to_json, to_proxies_json, to_proxies_yaml};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn check(input: &str, expected: &str) -> TestResult {
    let nodes = parse_subscription(input);
    acceptance::verify(&nodes, expected)?;
    if input.contains(['\r', '\n']) {
        assert!(parse_link(input).is_none());
    } else {
        let single = parse_link(input).ok_or("missing single node")?;
        assert_eq!(nodes.first(), Some(&single));
    }
    for node in &nodes {
        let json = to_json(node)?;
        let one = std::slice::from_ref(node);
        assert_eq!(to_proxies_json(one)?, format!(r#"{{"proxies":[{json}]}}"#));
        assert_eq!(to_proxies_yaml(one)?, format!("proxies: [{json}]\n"));
    }
    Ok(())
}

// Each fixture is also an input for the guest-only kernel checks. Some
// intentionally incomplete nodes must serialize faithfully and fail there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expected {
    Accept,
    Reject,
}

macro_rules! links {
    ($($name:ident => $outcome:ident($input:expr, $expected:expr $(,)?)),+ $(,)?) => {
        const LINKS: &[(&str, &str, Expected)] = &[
            $((stringify!($name), $input, Expected::$outcome)),+
        ];
        $(
            #[test]
            fn $name() -> TestResult {
                check($input, $expected)
            }
        )+
    };
}

links! {
    vmess_explicit_cipher => Accept(
        concat!(
            "VMESS://00000000-0000-4000-8000-000000000001@192.0.2.1:443?type=websocket&security=tls",
            "&encryption=auto&aid=0&path=%2Fweb#vmess-url",
        ),
        concat!(
            r#"[{"type":"vmess","name":"vmess-url","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","alterId":0,"cipher":"auto","network":"ws","#,
            r#""tls":true,"ws-opts":{"path":"/web"}}]"#,
        ),
    ),
    vmess_v2rayn => Accept(
        concat!(
            "vmess://eyJ2IjoiMiIsInBzIjoiaW5zaWRlIiwiYWRkIjoiMTkyLjAuMi4xIiwicG9ydCI6IjQ0MyIsImlkIjoiMDAw",
            "MDAwMDAtMDAwMC00MDAwLTgwMDAtMDAwMDAwMDAwMDAxIiwKICJhaWQiOjAsInNjeSI6ImNoYWNoYTIwLWlldGYtcG9s",
            "eTEzMDUiLCJuZXQiOiJodHRwdXBncmFkZSIsImhvc3QiOiJILnRlc3QiLCJwYXRoIjoiL0Nhc2U_ZWQ9MCZ4PUFfQiIs",
            "CiAidGxzIjoidGxzIiwicGVlciI6IlMudGVzdCIsImFscG4iOltdLCJhbGxvd0luc2VjdXJlIjpmYWxzZX0#%F0%9F%9A",
            "%80+外部%20",
        ),
        concat!(
            r#"[{"type":"vmess","name":"🚀+外部 ","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","alterId":0,"cipher":"chacha20-poly1305","#,
            r#""network":"ws","tls":true,"alpn":[],"skip-cert-verify":false,"servername":"S.test","#,
            r#""ws-opts":{"path":"/Case?x=A_B","headers":{"Host":"H.test"},"v2ray-http-upgrade":true,"#,
            r#""v2ray-http-upgrade-fast-open":true}}]"#,
        ),
    ),
    vmess_shadowrocket => Accept(
        concat!(
            "vmess://YWVzLTEyOC1nY206MDAwMDAwMDAtMDAwMC00MDAwLTgwMDAtMDAwMDAwMDAwMDAxQDE5Mi4wLjIuMjo0NDM?",
            "obfs=websocket&tls=true&alterId=0&path=%2FFoo#rocket",
        ),
        concat!(
            r#"[{"type":"vmess","name":"rocket","server":"192.0.2.2","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","alterId":0,"cipher":"aes-128-gcm","#,
            r#""network":"ws","tls":true,"ws-opts":{"path":"/Foo"}}]"#,
        ),
    ),
    vmess_quantumult_uri => Accept(
        concat!(
            "vmess://bGVnID0gdm1lc3MsIDE5Mi4wLjIuMywgNDQzLCBnY20sICIwMDAwMDAwMC0wMDAwLTQwMDAtODAwMC0wMDAw",
            "MDAwMDAwMDEiLCBvYmZzPXdzcywgb2Jmcy1wYXRoPSIvY2FwcyxQYXRoIiwgb2Jmcy1oZWFkZXI9Ikhvc3Q6IEEudGVz",
            "dCIsIHRscy12ZXJpZmljYXRpb249ZmFsc2U",
        ),
        concat!(
            r#"[{"type":"vmess","name":"leg","server":"192.0.2.3","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","alterId":0,"cipher":"aes-128-gcm","#,
            r#""network":"ws","tls":true,"skip-cert-verify":true,"ws-opts":{"path":"/caps,Path","#,
            r#""headers":{"Host":"A.test"}}}]"#,
        ),
    ),
    ss_legacy_sip003 => Accept(
        concat!(
            "shadowsocks://YWVzLTEyOC1nY206U2VjcmV0Ok1peGVkQDE5Mi4wLjIuMzo0NDM/?plugin=v2ray-plugin%3Bmode",
            "%3Dwebsocket%3Bpath%3D%2FA%5C%3BB%5C%3DC%3Btls%3Bskip-cert-verify%3D0%3Bmux%3D1&uot=on#sip003",
        ),
        concat!(
            r#"[{"type":"ss","name":"sip003","server":"192.0.2.3","port":443,"password":"Secret:Mixed","#,
            r#""cipher":"aes-128-gcm","plugin":"v2ray-plugin","plugin-opts":{"mode":"websocket","#,
            r#""path":"/A;B=C","tls":true,"skip-cert-verify":false,"mux":true},"udp-over-tcp":true}]"#,
        ),
    ),
    ss_shadow_tls => Accept(
        concat!(
            "ss://aes-128-gcm:Outer%3A%2B@192.0.2.4:443?shadow-tls=eyJob3N0IjoiTWl4ZWQudGVzdCIsInZlcnNpb2",
            "4iOjMsInBhc3N3b3JkIjoiU2hhZG93X1NFQ1JFVCJ9#shadow",
        ),
        concat!(
            r#"[{"type":"ss","name":"shadow","server":"192.0.2.4","port":443,"password":"Outer:+","#,
            r#""cipher":"aes-128-gcm","plugin":"shadow-tls","plugin-opts":{"password":"Shadow_SECRET","#,
            r#""host":"Mixed.test","version":3}}]"#,
        ),
    ),
    ss_cipher_alias => Accept(
        "ss://AEAD_AES_128_GCM:Secret@192.0.2.3:443#cipher",
        concat!(
            r#"[{"type":"ss","name":"cipher","server":"192.0.2.3","port":443,"password":"Secret","#,
            r#""cipher":"aes-128-gcm"}]"#,
        ),
    ),
    ssr_ipv6 => Accept(
        concat!(
            "shadowsocksr://WzIwMDE6ZGI4Ojo5XTo0NDM6b3JpZ2luOmFlcy0xMjgtY2ZiOnBsYWluOllpdERYMlE2Y0hjLz9wc",
            "m90b2NvbHBhcmFtPVFXSWdRMTlFS3cmb2Jmc3BhcmFtPVQySm1VdyZyZW1hcmtzPWFXNXVaWEk#SSR%20双",
        ),
        concat!(
            r#"[{"type":"ssr","name":"SSR 双","server":"2001:db8::9","port":443,"password":"b+C_d:pw","#,
            r#""cipher":"aes-128-cfb","obfs":"plain","obfs-param":"ObfS","protocol":"origin","#,
            r#""protocol-param":"Ab C_D+"}]"#,
        ),
    ),
    trojan_flags_and_path => Accept(
        concat!(
            "trojan://Se%3ACret%2B@[2001:db8::1]:443?ws&udp&tfo=0&wspath=%2FAb%3Fx%3D1%26ed%3D64%26v%3DA_B",
            "&eh=X-Early_#Trojan",
        ),
        concat!(
            r#"[{"type":"trojan","tfo":false,"name":"Trojan","server":"2001:db8::1","port":443,"#,
            r#""password":"Se:Cret+","udp":true,"network":"ws","ws-opts":{"path":"/Ab?x=1&v=A_B","#,
            r#""max-early-data":64,"early-data-header-name":"X-Early_"}}]"#,
        ),
    ),
    vless_http_headers => Accept(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.7:443?type=tcp&headerType=http&path=/Case",
            ",/Other&host=H.test&headers=%7B%22X_MiXeD%22%3A%5B%22Ab%22%2C%22B%2BC%22%5D%2C%22x_mixed%22%3A",
            "%22D_E%22%7D#http-transport",
        ),
        concat!(
            r#"[{"type":"vless","name":"http-transport","server":"192.0.2.7","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","network":"http","http-opts":{"path":["/Case","#,
            r#""/Other"],"headers":{"Host":["H.test"],"X_MiXeD":["Ab","B+C"],"x_mixed":["D_E"]}}}]"#,
        ),
    ),
    vless_h2 => Accept(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.8:443?type=http&host=H.test,%20J.test",
            "&path=/Case&security=tls#h2",
        ),
        concat!(
            r#"[{"type":"vless","name":"h2","server":"192.0.2.8","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":true,"network":"h2","#,
            r#""h2-opts":{"host":["H.test","J.test"],"path":"/Case"}}]"#,
        ),
    ),
    vless_xhttp_download => Accept(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.8:443?type=splithttp&security=tls",
            "&path=/Up_Path&mode=stream-up&extra=%7B%22path%22%3A%22%2Fshadowed%22%2C%22host%22%3A",
            "%22Extra.test%22%2C%22headers%22%3A%7B%22X_Custom%22%3A%22Mixed_%2B%22%7D%2C%0A%20%22xmux%22",
            "%3A%7B%22maxConcurrency%22%3A%221-3%22%2C%22hKeepAlivePeriod%22%3A0%7D%2C%22noGRPCHeader%22",
            "%3Afalse%2C%22no-grpc-header%22%3Atrue%2C%0A%20%22downloadSettings%22%3A%7B%22address%22%3A",
            "%22192.0.2.10%22%2C%22port%22%3A8443%2C%22security%22%3A%22tls%22%2C%0A%20%20%20%22tlsSettings",
            "%22%3A%7B%22serverName%22%3A%22Dl.test%22%2C%22allowInsecure%22%3Afalse%2C%22alpn%22%3A%5B",
            "%22h2%22%5D%7D%2C%0A%20%20%20%22xhttpSettings%22%3A%7B%22path%22%3A%22%2FDl_Path%22%2C%22host",
            "%22%3A%22D.test%22%2C%22headers%22%3A%7B%22X_Down%22%3A%22Case%22%7D%2C%0A%20%20%20%20%20",
            "%22extra%22%3A%7B%22xmux%22%3A%7B%22maxConnections%22%3A2%2C%22hMaxRequestTimes%22%3A%229-10",
            "%22%7D%7D%7D%7D%7D#xhttp",
        ),
        concat!(
            r#"[{"type":"vless","name":"xhttp","server":"192.0.2.8","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":true,"network":"xhttp","#,
            r#""xhttp-opts":{"path":"/Up_Path","host":"Extra.test","mode":"stream-up","#,
            r#""headers":{"X_Custom":"Mixed_+"},"no-grpc-header":false,"#,
            r#""reuse-settings":{"max-concurrency":"1-3","h-keep-alive-period":0},"#,
            r#""download-settings":{"path":"/Dl_Path","host":"D.test","headers":{"X_Down":"Case"},"#,
            r#""reuse-settings":{"max-connections":"2","h-max-request-times":"9-10"},"server":"192.0.2.10","#,
            r#""port":8443,"tls":true,"alpn":["h2"],"skip-cert-verify":false,"servername":"Dl.test"}}}]"#,
        ),
    ),
    vless_xhttp_conflict => Reject(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.8:443?type=splithttp&security=tls",
            "&path=/Up_Path&mode=stream-one&extra=%7B%22path%22%3A%22%2Fshadowed%22%2C%22host%22%3A",
            "%22Extra.test%22%2C%22headers%22%3A%7B%22X_Custom%22%3A%22Mixed_%2B%22%7D%2C%0A%20%22xmux%22",
            "%3A%7B%22maxConcurrency%22%3A%221-3%22%2C%22hKeepAlivePeriod%22%3A0%7D%2C%22noGRPCHeader%22",
            "%3Afalse%2C%22no-grpc-header%22%3Atrue%2C%0A%20%22downloadSettings%22%3A%7B%22address%22%3A",
            "%22192.0.2.10%22%2C%22port%22%3A8443%2C%22security%22%3A%22tls%22%2C%0A%20%20%20%22tlsSettings",
            "%22%3A%7B%22serverName%22%3A%22Dl.test%22%2C%22allowInsecure%22%3Afalse%2C%22alpn%22%3A%5B",
            "%22h2%22%5D%7D%2C%0A%20%20%20%22xhttpSettings%22%3A%7B%22path%22%3A%22%2FDl_Path%22%2C%22host",
            "%22%3A%22D.test%22%2C%22headers%22%3A%7B%22X_Down%22%3A%22Case%22%7D%2C%0A%20%20%20%20%20",
            "%22extra%22%3A%7B%22xmux%22%3A%7B%22maxConnections%22%3A2%2C%22hMaxRequestTimes%22%3A%229-10",
            "%22%7D%7D%7D%7D%7D#xhttp",
        ),
        concat!(
            r#"[{"type":"vless","name":"xhttp","server":"192.0.2.8","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":true,"network":"xhttp","#,
            r#""xhttp-opts":{"path":"/Up_Path","host":"Extra.test","mode":"stream-one","#,
            r#""headers":{"X_Custom":"Mixed_+"},"no-grpc-header":false,"#,
            r#""reuse-settings":{"max-concurrency":"1-3","h-keep-alive-period":0},"#,
            r#""download-settings":{"path":"/Dl_Path","host":"D.test","headers":{"X_Down":"Case"},"#,
            r#""reuse-settings":{"max-connections":"2","h-max-request-times":"9-10"},"server":"192.0.2.10","#,
            r#""port":8443,"tls":true,"alpn":["h2"],"skip-cert-verify":false,"servername":"Dl.test"}}}]"#,
        ),
    ),
    trojan_grpc => Accept(
        "trojan://pass@192.0.2.9:443?type=grpc&service-name=MiXeD&skip-cert-verify=no#grpc",
        concat!(
            r#"[{"type":"trojan","name":"grpc","server":"192.0.2.9","port":443,"password":"pass","#,
            r#""skip-cert-verify":false,"network":"grpc","grpc-opts":{"grpc-service-name":"MiXeD"}}]"#,
        ),
    ),
    optional_json_and_zero => Accept(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.1:0?type=splithttp&extra=%7B%22junk%22%3A",
            "&path=%2F%25#partial",
        ),
        concat!(
            r#"[{"type":"vless","name":"partial","server":"192.0.2.1","port":0,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","network":"xhttp","xhttp-opts":{"path":"/%"}}]"#,
        ),
    ),
    ordinary_ws_early_data => Accept(
        "vless://00000000-0000-4000-8000-000000000001@192.0.2.1:443?type=ws&ed=0#ws",
        concat!(
            r#"[{"type":"vless","name":"ws","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","network":"ws","ws-opts":{"max-early-data":0,"#,
            r#""early-data-header-name":"Sec-WebSocket-Protocol"}}]"#,
        ),
    ),
    vless_ech_dns_query => Accept(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.1:443?security=tls&sni=example.test",
            "&ech=ech.example.test%2Bhttps%3A%2F%2Fdns.alidns.com%2Fdns-query#ech-dns",
        ),
        concat!(
            r#"[{"type":"vless","name":"ech-dns","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":true,"ech-opts":{"enable":true,"#,
            r#""query-server-name":"ech.example.test"},"servername":"example.test"}]"#,
        ),
    ),
    vless_legacy_xtls => Accept(
        concat!(
            "vless://YXV0bzowMDAwMDAwMC0wMDAwLTQwMDAtODAwMC0wMDAwMDAwMDAwMDFAMTkyLjAuMi4xOjQ0Mw?tls=1",
            "&xtls=1#direct\nvless://YXV0bzowMDAwMDAwMC0wMDAwLTQwMDAtODAwMC0wMDAwMDAwMDAwMDFAMTkyLjAuMi4xO",
            "jQ0Mw?tls=1&xtls=2#vision",
        ),
        concat!(
            r#"[{"type":"vless","name":"direct","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":true},{"type":"vless","name":"vision","#,
            r#""server":"192.0.2.1","port":443,"uuid":"00000000-0000-4000-8000-000000000001","#,
            r#""flow":"xtls-rprx-vision","tls":true}]"#,
        ),
    ),
    ss_v2ray_plugin_default_mode => Accept(
        concat!(
            "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443/?plugin=v2ray-plugin%3Btls%3Bhost%3Dexample.test%3Bpath",
            "%3D%2Fws#ss-ws-default",
        ),
        concat!(
            r#"[{"type":"ss","name":"ss-ws-default","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm","plugin":"v2ray-plugin","plugin-opts":{"mode":"websocket","#,
            r#""host":"example.test","path":"/ws","tls":true}}]"#,
        ),
    ),
    ss_plugin_fallbacks => Accept(
        concat!(
            "ss://aes-128-gcm:pw@192.0.2.1:443?shadow-tls=eyJiYWQ#ss-bad-stls",
            "\nss://aes-128-gcm:pw@192.0.2.1:443?plugin=#ss-empty-plugin",
            "\nss://aes-128-gcm:pw@192.0.2.1:443?plugin=v2ray-plugin#ss-bare-v2ray",
        ),
        concat!(
            r#"[{"type":"ss","name":"ss-bad-stls","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm"},{"type":"ss","name":"ss-empty-plugin","server":"192.0.2.1","#,
            r#""port":443,"password":"pw","cipher":"aes-128-gcm"},{"type":"ss","name":"ss-bare-v2ray","#,
            r#""server":"192.0.2.1","port":443,"password":"pw","cipher":"aes-128-gcm","#,
            r#""plugin":"v2ray-plugin","plugin-opts":{"mode":"websocket"}}]"#,
        ),
    ),
    vless_reality_tls_guard => Accept(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.1:443?security=none",
            "&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=01#plain",
            "\nvless://00000000-0000-4000-8000-000000000001@192.0.2.1:443?pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "AAAAAAAAAAAAAAA&sid=01&sni=example.test&fp=chrome#implied",
        ),
        concat!(
            r#"[{"type":"vless","name":"plain","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":false},{"type":"vless","name":"implied","#,
            r#""server":"192.0.2.1","port":443,"uuid":"00000000-0000-4000-8000-000000000001","tls":true,"#,
            r#""reality-opts":{"public-key":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","short-id":"01"},"#,
            r#""servername":"example.test","client-fingerprint":"chrome"}]"#,
        ),
    ),
    ss_userinfo => Accept(
        "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443#ss-test",
        concat!(
            r#"[{"type":"ss","name":"ss-test","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm"}]"#,
        ),
    ),
    ss_obfs => Accept(
        concat!(
            "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443/?plugin=obfs-local%3Bobfs%3Dhttp%3Bobfs-host",
            "%3Dexample.test#ss-obfs",
        ),
        concat!(
            r#"[{"type":"ss","name":"ss-obfs","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm","plugin":"obfs","plugin-opts":{"mode":"http","host":"example.test"}}]"#,
        ),
    ),
    ss_v2ray_plugin => Accept(
        concat!(
            "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443/?plugin=v2ray-plugin%3Bmode%3Dwebsocket%3Bhost",
            "%3Dexample.test%3Bpath%3D%2Fws%3Btls#ss-ws",
        ),
        concat!(
            r#"[{"type":"ss","name":"ss-ws","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm","plugin":"v2ray-plugin","plugin-opts":{"mode":"websocket","#,
            r#""host":"example.test","path":"/ws","tls":true}}]"#,
        ),
    ),
    ssr_sip => Accept(
        "ssr://MTkyLjAuMi4xOjQ0MzpvcmlnaW46YWVzLTEyOC1jZmI6cGxhaW46Y0hjLz9yZW1hcmtzPWMyTXlMV1Z0Y0d4bA",
        concat!(
            r#"[{"type":"ssr","name":"sc2-emple","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-cfb","obfs":"plain","protocol":"origin"}]"#,
        ),
    ),
    vless_reality_httpupgrade => Accept(
        concat!(
            "vless://00000000-abcd-4abc-8abc-000000000001@192.0.2.1:443?type=httpupgrade&security=reality",
            "&sni=example.test&fp=chrome&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=01&path=%2Fws",
            "&host=example.test#reality",
        ),
        concat!(
            r#"[{"type":"vless","name":"reality","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-abcd-4abc-8abc-000000000001","tls":true,"network":"ws","#,
            r#""reality-opts":{"public-key":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","short-id":"01"},"#,
            r#""ws-opts":{"path":"/ws","headers":{"Host":"example.test"},"v2ray-http-upgrade":true},"#,
            r#""servername":"example.test","client-fingerprint":"chrome"}]"#,
        ),
    ),
    vless_xhttp_extra => Accept(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.1:443?type=xhttp&mode=packet-up",
            "&host=example.test&security=tls&extra=%7B%22xmux%22%3A%7B%22maxConcurrency%22%3A%221-3%22%7D",
            "%2C%22noGRPCHeader%22%3Atrue%7D#xhttp",
        ),
        concat!(
            r#"[{"type":"vless","name":"xhttp","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":true,"network":"xhttp","#,
            r#""xhttp-opts":{"host":"example.test","mode":"packet-up","no-grpc-header":true,"#,
            r#""reuse-settings":{"max-concurrency":"1-3"}}}]"#,
        ),
    ),
    vmess_url => Accept(
        concat!(
            "vmess://00000000-0000-4000-8000-000000000001@192.0.2.1:443?type=ws&security=tls",
            "&host=example.test&path=%2Fweb#vmess-url",
        ),
        concat!(
            r#"[{"type":"vmess","name":"vmess-url","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","alterId":0,"cipher":"auto","network":"ws","#,
            r#""tls":true,"ws-opts":{"path":"/web","headers":{"Host":"example.test"}}}]"#,
        ),
    ),
    trojan_httpupgrade => Accept(
        "trojan://sample@192.0.2.1:443?type=httpupgrade&host=example.test&path=%2Fws&peer=example.test#trojan",
        concat!(
            r#"[{"type":"trojan","name":"trojan","server":"192.0.2.1","port":443,"password":"sample","#,
            r#""sni":"example.test","network":"ws","ws-opts":{"path":"/ws","#,
            r#""headers":{"Host":"example.test"},"v2ray-http-upgrade":true}}]"#,
        ),
    ),
    partial_and_deduplicate => Accept(
        concat!(
            "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443#same\nunsupported://sample",
            "\nss://YWVzLTEyOC1nY206cHc@192.0.2.2:443#same",
        ),
        concat!(
            r#"[{"type":"ss","name":"same","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm"},{"type":"ss","name":"same","server":"192.0.2.2","port":443,"#,
            r#""password":"pw","cipher":"aes-128-gcm"}]"#,
        ),
    ),
    generated_name_collision => Accept(
        concat!(
            "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443#same\nss://YWVzLTEyOC1nY206cHc@192.0.2.2:443#same-01",
            "\nss://YWVzLTEyOC1nY206cHc@192.0.2.3:443#same",
        ),
        concat!(
            r#"[{"type":"ss","name":"same","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm"},{"type":"ss","name":"same-01","server":"192.0.2.2","port":443,"#,
            r#""password":"pw","cipher":"aes-128-gcm"},{"type":"ss","name":"same","server":"192.0.2.3","#,
            r#""port":443,"password":"pw","cipher":"aes-128-gcm"}]"#,
        ),
    ),
    hy1_dialect => Accept(
        concat!(
            "hy://192.0.2.1:443?mport=444;445&auth=Txt%2B&auth-base64=YQ%3D%3D&obfs=xplus&obfsParam",
            "=Obf_&peer=My.test&allowInsecure=yes&up-mbps=10&downmbps=20&hop_interval=1m&alpn=#hy1",
        ),
        concat!(
            r#"[{"type":"hysteria","name":"hy1","server":"192.0.2.1","port":443,"ports":"444,445","up""#,
            r#":"10","down":"20","auth":"YQ==","auth-str":"Txt+","obfs":"Obf_","sni":"My.test","#,
            r#""skip-cert-verify":true,"alpn":[],"hop-interval":60}]"#,
        ),
    ),
    hy2_dialect => Accept(
        concat!(
            "hy2://MiX%2B@[2001:db8::2]:443;8000-8010?hop_interval=15-30&peer=S.test&obfs=salamander",
            "&obfsParam=Obf%2B#hy2",
        ),
        concat!(
            r#"[{"type":"hysteria2","name":"hy2","server":"2001:db8::2","port":443,"ports":"443,"#,
            r#"8000-8010","hop-interval":"15-30","password":"MiX+","obfs":"salamander","obfs-password""#,
            r#":"Obf+","sni":"S.test"}]"#,
        ),
    ),
    hy2_realm_ipv6 => Accept(
        concat!(
            "hysteria2+realm://Token%3A%2B@[2001:db8::9]:8443/Realm%2FId?auth=PaSS%2B&realm-sni",
            "=R.test&stun=Stun.test:3478&stun=Stun.test:3478#realm",
        ),
        concat!(
            r#"[{"type":"hysteria2","name":"realm","server":"2001:db8::9","port":8443,"password""#,
            r#":"PaSS+","realm-opts":{"enable":true,"server-url":"https://[2001:db8::9]:8443","token""#,
            r#":"Token:+","realm-id":"Realm/Id","stun-servers":["Stun.test:3478","Stun.test:3478"],"#,
            r#""sni":"R.test"}}]"#,
        ),
    ),
    tuic_v4 => Accept(
        concat!(
            "tuic://Token%3A%2B@192.0.2.1:443?heartbeat=2s&udp-relay-mode=QUIC&zero-rtt-handshake=on",
            "&disable-sni=false&alpn=h3&fast-open=0#token",
        ),
        concat!(
            r#"[{"type":"tuic","name":"token","server":"192.0.2.1","port":443,"token":"Token:+","#,
            r#""heartbeat-interval":2000,"alpn":["h3"],"reduce-rtt":true,"udp-relay-mode":"quic","#,
            r#""disable-sni":false,"fast-open":false}]"#,
        ),
    ),
    socks_legacy => Accept(
        "socks://TWlYOlNlYzpyK2V0@192.0.2.1:1080?udp=0#socks",
        concat!(
            r#"[{"type":"socks5","name":"socks","server":"192.0.2.1","port":1080,"username":"MiX","#,
            r#""password":"Sec:r+et","udp":false}]"#,
        ),
    ),
    socks_standard_base64_userinfo => Accept(
        "socks://TWlYOuC/vw==@192.0.2.1:1080#socks",
        concat!(
            r#"[{"type":"socks5","name":"socks","server":"192.0.2.1","port":1080,"username":"MiX","#,
            r#""password":"࿿"}]"#,
        ),
    ),
    socks_tls => Accept(
        "socks5+tls://Mixed:Pc%3A%2B@192.0.2.1:1080?allowInsecure=false#socksTLS",
        concat!(
            r#"[{"type":"socks5","name":"socksTLS","server":"192.0.2.1","port":1080,"username":"Mixed","#,
            r#""password":"Pc:+","tls":true,"skip-cert-verify":false}]"#,
        ),
    ),
    http_headers => Accept(
        concat!(
            "http://us%3Aer:P%3F%23are@192.0.2.1:8080?headers=%7B%22X_MiXeD%22%3A%22V_al%2B%22%2C%22x",
            "_mixed%22%3A%22Other%22%7D#%44IRECT%20%2B%23Case",
        ),
        concat!(
            r#"[{"type":"http","name":"DIRECT +#Case","server":"192.0.2.1","port":8080,"username":"us"#,
            r#":er","password":"P?#are","headers":{"X_MiXeD":"V_al+","x_mixed":"Other"}}]"#,
        ),
    ),
    anytls_session => Accept(
        concat!(
            "anytls://:Pw%3A%2B@192.0.2.1:443?client=Mixed_&idleSessionTimeout=2m&min-idle-session=0",
            "&alpn=&udp=0#session",
        ),
        concat!(
            r#"[{"type":"anytls","name":"session","server":"192.0.2.1","port":443,"password":"Pw:+","#,
            r#""alpn":[],"udp":false,"client-metadata":"Mixed_","idle-session-timeout":120,"#,
            r#""min-idle-session":0}]"#,
        ),
    ),
    wg_native => Accept(
        concat!(
            "wg://eCtXsJZ27+4PbhDkHnB923tkUn2Gj59wZw5wFA75MnU=@192.0.2.1:2480?publicKey",
            "=Cr8hWlKvtDt7nrvf+f0brNQQzabAqrjfBvas9pmowjo=&address=172.16.0.2/32,[fd01::2]/128",
            "&reserved=83,128,39&udp=false#wireguard",
        ),
        concat!(
            r#"[{"type":"wireguard","server":"192.0.2.1","port":2480,"public-key""#,
            r#":"Cr8hWlKvtDt7nrvf+f0brNQQzabAqrjfBvas9pmowjo=","reserved":[83,128,39],"name""#,
            r#":"wireguard","ip":"172.16.0.2/32","ipv6":"fd01::2/128","private-key""#,
            r#":"eCtXsJZ27+4PbhDkHnB923tkUn2Gj59wZw5wFA75MnU=","udp":false}]"#,
        ),
    ),
    incomplete_mieru => Reject(
        "mieru://user:pass@192.0.2.1?port=0&port=9-4&protocol=TCP&profile=MiXeD",
        concat!(
            r#"[{"type":"mieru","name":"MiXeD","server":"192.0.2.1","port":0,"transport":"TCP","#,
            r#""username":"user","password":"pass"},{"type":"mieru","name":"MiXeD","server":"192.0.2.1","#,
            r#""port-range":"9-4","username":"user","password":"pass"}]"#,
        ),
    ),
    hy2_default_port => Accept(
        concat!(
            "hy2://Pass@192.0.2.1/?sni=example.test#hy2-default\nhy2+realm:/",
            "/Token@rendezvous.example.test/rid?auth=Pass&sni=example.test#realm-default",
        ),
        concat!(
            r#"[{"type":"hysteria2","name":"hy2-default","server":"192.0.2.1","port":443,"password""#,
            r#":"Pass","sni":"example.test"},{"type":"hysteria2","name":"realm-default","server""#,
            r#":"rendezvous.example.test","port":443,"password":"Pass","sni":"example.test","#,
            r#""realm-opts":{"enable":true,"server-url":"https://rendezvous.example.test","token""#,
            r#":"Token","realm-id":"rid"}}]"#,
        ),
    ),
    hy1 => Accept(
        concat!(
            "hysteria://192.0.2.1:443?protocol=udp&auth=sample&peer=example.test&upmbps=12&downmbps",
            "=24#hy1",
        ),
        concat!(
            r#"[{"type":"hysteria","name":"hy1","server":"192.0.2.1","port":443,"protocol":"udp","up""#,
            r#":"12","down":"24","auth-str":"sample","sni":"example.test"}]"#,
        ),
    ),
    hy1_missing_bandwidth => Reject(
        "hysteria://192.0.2.1:443?protocol=udp&auth=sample#hy1-no-rate",
        concat!(
            r#"[{"type":"hysteria","name":"hy1-no-rate","server":"192.0.2.1","port":443,"protocol""#,
            r#":"udp","auth-str":"sample"}]"#,
        ),
    ),
    hy2_port_hopping => Accept(
        concat!(
            "hysteria2://sample@192.0.2.1:443,5000-6000/?sni=example.test&obfs=salamander",
            "&obfs-password=sample#hy2",
        ),
        concat!(
            r#"[{"type":"hysteria2","name":"hy2","server":"192.0.2.1","port":443,"ports":"443,"#,
            r#"5000-6000","password":"sample","obfs":"salamander","obfs-password":"sample","sni""#,
            r#":"example.test"}]"#,
        ),
    ),
    hy2_realm => Accept(
        concat!(
            "hy2+realm://sample@rendezvous.example.test:8443/rid42?auth=sample&stun",
            "=stun1.example.test:3478&stun=stun2.example.test:3478&sni=example.test#realm",
        ),
        concat!(
            r#"[{"type":"hysteria2","name":"realm","server":"rendezvous.example.test","port":8443,"#,
            r#""password":"sample","sni":"example.test","realm-opts":{"enable":true,"server-url":"https"#,
            r#"://rendezvous.example.test:8443","token":"sample","realm-id":"rid42","stun-servers""#,
            r#":["stun1.example.test:3478","stun2.example.test:3478"]}}]"#,
        ),
    ),
    tuic_v5 => Accept(
        concat!(
            "tuic://00000000-0000-4000-8000-000000000001:sample@192.0.2.1:443?congestion_control=bbr",
            "&udp_relay_mode=native&alpn=h3#tuic",
        ),
        concat!(
            r#"[{"type":"tuic","name":"tuic","server":"192.0.2.1","port":443,"uuid""#,
            r#":"00000000-0000-4000-8000-000000000001","password":"sample","alpn":["h3"],"#,
            r#""udp-relay-mode":"native","congestion-controller":"bbr"}]"#,
        ),
    ),
    socks5h => Accept(
        "socks5h://user:sample@192.0.2.1:1080#socks",
        concat!(
            r#"[{"type":"socks5","name":"socks","server":"192.0.2.1","port":1080,"username":"user","#,
            r#""password":"sample"}]"#,
        ),
    ),
    https => Accept(
        "https://user:sample@192.0.2.1:8443#https",
        concat!(
            r#"[{"type":"http","name":"https","server":"192.0.2.1","port":8443,"username":"user","#,
            r#""password":"sample","tls":true}]"#,
        ),
    ),
    anytls => Accept(
        "anytls://sample@192.0.2.1:443?sni=example.test&insecure=1&alpn=h2#anytls",
        concat!(
            r#"[{"type":"anytls","name":"anytls","server":"192.0.2.1","port":443,"password":"sample","#,
            r#""alpn":["h2"],"sni":"example.test","skip-cert-verify":true}]"#,
        ),
    ),
    mierus_port_query => Accept(
        concat!(
            "mierus://user:sample@192.0.2.1?port=2999&protocol=TCP&port=4000-4005&protocol=UDP",
            "&multiplexing=MULTIPLEXING_LOW#mieru",
        ),
        concat!(
            r#"[{"type":"mieru","name":"mieru","server":"192.0.2.1","port":2999,"transport":"TCP","#,
            r#""username":"user","password":"sample","multiplexing":"MULTIPLEXING_LOW"},{"type":"mieru","#,
            r#""name":"mieru","server":"192.0.2.1","port-range":"4000-4005","transport":"UDP","#,
            r#""username":"user","password":"sample","multiplexing":"MULTIPLEXING_LOW"}]"#,
        ),
    ),
    mierus_authority_port_only => Accept(
        "mierus://user:sample@192.0.2.1:2999?protocol=TCP&multiplexing=MULTIPLEXING_LOW#mieru",
        concat!(
            r#"[{"type":"mieru","name":"mieru","server":"192.0.2.1","port":2999,"transport":"TCP","#,
            r#""username":"user","password":"sample","multiplexing":"MULTIPLEXING_LOW"}]"#,
        ),
    ),
    naive_https => Accept(
        concat!(
            "naive+https://user:sample@192.0.2.1:443?sni=proxy.example.test",
            "&ech-enable=1&ech-query-server-name=ech.example.test&insecure-concurrency=2",
            "&extra-headers=X-Test%3A%20One%0D%0AX-Trace%3A%20Two",
            "&idle-timeout=2m&tunnel-timeout=30s&udp=1&udp-over-tcp=1",
            "&udp-over-tcp-version=2#naive-https",
        ),
        concat!(
            r#"[{"type":"naive","name":"naive-https","server":"192.0.2.1","port":443,"#,
            r#""username":"user","password":"sample","protocol":"https","sni":"proxy.example.test","#,
            r#""ech-opts":{"enable":true,"query-server-name":"ech.example.test"},"#,
            r#""insecure-concurrency":2,"extra-headers":"X-Test: One\r\nX-Trace: Two","#,
            r#""idle-timeout":120,"tunnel-timeout":30,"udp":true,"udp-over-tcp":true,"#,
            r#""udp-over-tcp-version":2}]"#,
        ),
    ),
    naive_quic => Accept(
        concat!(
            "naive+quic://user:sample@192.0.2.2:443?sni=quic.example.test",
            "&ech-enable=1&ech-query-server-name=ech.example.test&insecure-concurrency=3",
            "&extra-headers=X-Test%3A%20QUIC&idle-timeout=90&tunnel-timeout=15",
            "&udp=1&udp-over-tcp=1&udp-over-tcp-version=1#naive-quic",
        ),
        concat!(
            r#"[{"type":"naive","name":"naive-quic","server":"192.0.2.2","port":443,"#,
            r#""username":"user","password":"sample","protocol":"quic","sni":"quic.example.test","#,
            r#""ech-opts":{"enable":true,"query-server-name":"ech.example.test"},"#,
            r#""insecure-concurrency":3,"extra-headers":"X-Test: QUIC","idle-timeout":90,"#,
            r#""tunnel-timeout":15,"udp":true,"udp-over-tcp":true,"udp-over-tcp-version":1}]"#,
        ),
    ),
    unsupported_only => Reject(
        "wireguard://sample@192.0.2.1:51820#sample",
        concat!(
            r#"[{"type":"wireguard","server":"192.0.2.1","port":51820,"name":"sample","private-key""#,
            r#":"sample"}]"#,
        ),
    ),
}
