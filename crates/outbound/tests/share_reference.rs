//! Exact OM-2 wire fixtures from ShareLinkTests.Dialects and the converter
//! samples. Expected properties follow the Rust models' serialization order.

use mihomo_outbound::{parse_link, parse_subscription, to_json, to_proxies_json, to_proxies_yaml};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn check(input: &str, expected: &str) -> TestResult {
    let nodes = parse_subscription(input);
    assert_eq!(
        to_proxies_json(&nodes)?,
        format!(r#"{{"proxies":{expected}}}"#)
    );
    assert_eq!(to_proxies_yaml(&nodes)?, format!("proxies: {expected}\n"));
    if input.contains(['\r', '\n']) {
        assert!(parse_link(input).is_none());
    } else {
        let single = parse_link(input).ok_or("missing single node")?;
        assert_eq!(format!("[{}]", to_json(&single)?), expected);
        assert_eq!(nodes, [single]);
    }
    Ok(())
}

#[test]
fn vmess_explicit_cipher() -> TestResult {
    check(
        concat!(
            "VMESS://00000000-0000-4000-8000-000000000001@192.0.2.1:443?type=websocket&security=tls",
            "&encryption=auto&aid=0&path=%2Fweb#vmess-url",
        ),
        concat!(
            r#"[{"type":"vmess","name":"vmess-url","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","alterId":0,"cipher":"auto","network":"ws","#,
            r#""tls":true,"ws-opts":{"path":"/web"}}]"#,
        ),
    )
}

#[test]
fn vmess_v2rayn() -> TestResult {
    check(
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
    )
}

#[test]
fn vmess_shadowrocket() -> TestResult {
    check(
        concat!(
            "vmess://YWVzLTEyOC1nY206MDAwMDAwMDAtMDAwMC00MDAwLTgwMDAtMDAwMDAwMDAwMDAxQDE5Mi4wLjIuMjo0NDM?",
            "obfs=websocket&tls=true&alterId=0&path=%2FFoo#rocket",
        ),
        concat!(
            r#"[{"type":"vmess","name":"rocket","server":"192.0.2.2","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","alterId":0,"cipher":"aes-128-gcm","#,
            r#""network":"ws","tls":true,"ws-opts":{"path":"/Foo"}}]"#,
        ),
    )
}

#[test]
fn vmess_quantumult_uri() -> TestResult {
    check(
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
    )
}

#[test]
fn ss_legacy_sip003() -> TestResult {
    check(
        concat!(
            "shadowsocks://YWVzLTEyOC1nY206U2VjcmV0Ok1peGVkQDE5Mi4wLjIuMzo0NDM/?plugin=v2ray-plugin%3Bmode",
            "%3Dwebsocket%3Bpath%3D%2FA%5C%3BB%5C%3DC%3Btls%3Bskip-cert-verify%3D0%3Bmux%3D1&uot=on#sip003",
        ),
        concat!(
            r#"[{"type":"ss","name":"sip003","server":"192.0.2.3","port":443,"password":"Secret:Mixed","#,
            r#""cipher":"aes-128-gcm","plugin":"v2ray-plugin","plugin-opts":{"mode":"websocket","#,
            r#""path":"/A;B=C","tls":true,"skip-cert-verify":false,"mux":true},"udp-over-tcp":true}]"#,
        ),
    )
}

#[test]
fn ss_shadow_tls() -> TestResult {
    check(
        concat!(
            "ss://aes-128-gcm:Outer%3A%2B@192.0.2.4:443?shadow-tls=eyJob3N0IjoiTWl4ZWQudGVzdCIsInZlcnNpb2",
            "4iOjMsInBhc3N3b3JkIjoiU2hhZG93X1NFQ1JFVCJ9#shadow",
        ),
        concat!(
            r#"[{"type":"ss","name":"shadow","server":"192.0.2.4","port":443,"password":"Outer:+","#,
            r#""cipher":"aes-128-gcm","plugin":"shadow-tls","plugin-opts":{"password":"Shadow_SECRET","#,
            r#""host":"Mixed.test","version":3}}]"#,
        ),
    )
}

#[test]
fn ss_cipher_alias() -> TestResult {
    check(
        "ss://AEAD_AES_128_GCM:Secret@192.0.2.3:443#cipher",
        concat!(
            r#"[{"type":"ss","name":"cipher","server":"192.0.2.3","port":443,"password":"Secret","#,
            r#""cipher":"aes-128-gcm"}]"#,
        ),
    )
}

#[test]
fn ssr_ipv6() -> TestResult {
    check(
        concat!(
            "shadowsocksr://WzIwMDE6ZGI4Ojo5XTo0NDM6b3JpZ2luOmFlcy0xMjgtY2ZiOnBsYWluOllpdERYMlE2Y0hjLz9wc",
            "m90b2NvbHBhcmFtPVFXSWdRMTlFS3cmb2Jmc3BhcmFtPVQySm1VdyZyZW1hcmtzPWFXNXVaWEk#SSR%20双",
        ),
        concat!(
            r#"[{"type":"ssr","name":"SSR 双","server":"2001:db8::9","port":443,"password":"b+C_d:pw","#,
            r#""cipher":"aes-128-cfb","obfs":"plain","obfs-param":"ObfS","protocol":"origin","#,
            r#""protocol-param":"Ab C_D+"}]"#,
        ),
    )
}

#[test]
fn trojan_flags_and_path() -> TestResult {
    check(
        concat!(
            "trojan://Se%3ACret%2B@[2001:db8::1]:443?ws&udp&tfo=0&wspath=%2FAb%3Fx%3D1%26ed%3D64%26v%3DA_B",
            "&eh=X-Early_#Trojan",
        ),
        concat!(
            r#"[{"type":"trojan","tfo":false,"name":"Trojan","server":"2001:db8::1","port":443,"#,
            r#""password":"Se:Cret+","udp":true,"network":"ws","ws-opts":{"path":"/Ab?x=1&v=A_B","#,
            r#""max-early-data":64,"early-data-header-name":"X-Early_"}}]"#,
        ),
    )
}

#[test]
fn vless_http_headers() -> TestResult {
    check(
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
    )
}

#[test]
fn vless_h2() -> TestResult {
    check(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.8:443?type=http&host=H.test,%20J.test",
            "&path=/Case&security=tls#h2",
        ),
        concat!(
            r#"[{"type":"vless","name":"h2","server":"192.0.2.8","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":true,"network":"h2","#,
            r#""h2-opts":{"host":["H.test","J.test"],"path":"/Case"}}]"#,
        ),
    )
}

#[test]
fn vless_xhttp_download() -> TestResult {
    check(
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
    )
}

#[test]
fn vless_xhttp_conflict() -> TestResult {
    check(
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
    )
}

#[test]
fn trojan_grpc() -> TestResult {
    check(
        "trojan://pass@192.0.2.9:443?type=grpc&service-name=MiXeD&skip-cert-verify=no#grpc",
        concat!(
            r#"[{"type":"trojan","name":"grpc","server":"192.0.2.9","port":443,"password":"pass","#,
            r#""skip-cert-verify":false,"network":"grpc","grpc-opts":{"grpc-service-name":"MiXeD"}}]"#,
        ),
    )
}

#[test]
fn optional_json_and_zero() -> TestResult {
    check(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.1:0?type=splithttp&extra=%7B%22junk%22%3A",
            "&path=%2F%25#partial",
        ),
        concat!(
            r#"[{"type":"vless","name":"partial","server":"192.0.2.1","port":0,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","network":"xhttp","xhttp-opts":{"path":"/%"}}]"#,
        ),
    )
}

#[test]
fn ordinary_ws_early_data() -> TestResult {
    check(
        "vless://00000000-0000-4000-8000-000000000001@192.0.2.1:443?type=ws&ed=0#ws",
        concat!(
            r#"[{"type":"vless","name":"ws","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","network":"ws","ws-opts":{"max-early-data":0,"#,
            r#""early-data-header-name":"Sec-WebSocket-Protocol"}}]"#,
        ),
    )
}

#[test]
fn vless_ech_dns_query() -> TestResult {
    check(
        concat!(
            "vless://00000000-0000-4000-8000-000000000001@192.0.2.1:443?security=tls&sni=example.test",
            "&ech=ech.example.test%2Bhttps%3A%2F%2Fdns.alidns.com%2Fdns-query#ech-dns",
        ),
        concat!(
            r#"[{"type":"vless","name":"ech-dns","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","tls":true,"ech-opts":{"enable":true,"#,
            r#""query-server-name":"ech.example.test"},"servername":"example.test"}]"#,
        ),
    )
}

#[test]
fn vless_legacy_xtls() -> TestResult {
    check(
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
    )
}

#[test]
fn ss_v2ray_plugin_default_mode() -> TestResult {
    check(
        concat!(
            "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443/?plugin=v2ray-plugin%3Btls%3Bhost%3Dexample.test%3Bpath",
            "%3D%2Fws#ss-ws-default",
        ),
        concat!(
            r#"[{"type":"ss","name":"ss-ws-default","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm","plugin":"v2ray-plugin","plugin-opts":{"mode":"websocket","#,
            r#""host":"example.test","path":"/ws","tls":true}}]"#,
        ),
    )
}

#[test]
fn ss_plugin_fallbacks() -> TestResult {
    check(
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
    )
}

#[test]
fn vless_reality_tls_guard() -> TestResult {
    check(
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
    )
}

#[test]
fn ss_userinfo() -> TestResult {
    check(
        "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443#ss-test",
        concat!(
            r#"[{"type":"ss","name":"ss-test","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm"}]"#,
        ),
    )
}

#[test]
fn ss_obfs() -> TestResult {
    check(
        concat!(
            "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443/?plugin=obfs-local%3Bobfs%3Dhttp%3Bobfs-host",
            "%3Dexample.test#ss-obfs",
        ),
        concat!(
            r#"[{"type":"ss","name":"ss-obfs","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm","plugin":"obfs","plugin-opts":{"mode":"http","host":"example.test"}}]"#,
        ),
    )
}

#[test]
fn ss_v2ray_plugin() -> TestResult {
    check(
        concat!(
            "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443/?plugin=v2ray-plugin%3Bmode%3Dwebsocket%3Bhost",
            "%3Dexample.test%3Bpath%3D%2Fws%3Btls#ss-ws",
        ),
        concat!(
            r#"[{"type":"ss","name":"ss-ws","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm","plugin":"v2ray-plugin","plugin-opts":{"mode":"websocket","#,
            r#""host":"example.test","path":"/ws","tls":true}}]"#,
        ),
    )
}

#[test]
fn ssr_sip() -> TestResult {
    check(
        "ssr://MTkyLjAuMi4xOjQ0MzpvcmlnaW46YWVzLTEyOC1jZmI6cGxhaW46Y0hjLz9yZW1hcmtzPWMyTXlMV1Z0Y0d4bA",
        concat!(
            r#"[{"type":"ssr","name":"sc2-emple","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-cfb","obfs":"plain","protocol":"origin"}]"#,
        ),
    )
}

#[test]
fn vless_reality_httpupgrade() -> TestResult {
    check(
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
    )
}

#[test]
fn vless_xhttp_extra() -> TestResult {
    check(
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
    )
}

#[test]
fn vmess_url() -> TestResult {
    check(
        concat!(
            "vmess://00000000-0000-4000-8000-000000000001@192.0.2.1:443?type=ws&security=tls",
            "&host=example.test&path=%2Fweb#vmess-url",
        ),
        concat!(
            r#"[{"type":"vmess","name":"vmess-url","server":"192.0.2.1","port":443,"#,
            r#""uuid":"00000000-0000-4000-8000-000000000001","alterId":0,"cipher":"auto","network":"ws","#,
            r#""tls":true,"ws-opts":{"path":"/web","headers":{"Host":"example.test"}}}]"#,
        ),
    )
}

#[test]
fn trojan_httpupgrade() -> TestResult {
    check(
        "trojan://sample@192.0.2.1:443?type=httpupgrade&host=example.test&path=%2Fws&peer=example.test#trojan",
        concat!(
            r#"[{"type":"trojan","name":"trojan","server":"192.0.2.1","port":443,"password":"sample","#,
            r#""sni":"example.test","network":"ws","ws-opts":{"path":"/ws","#,
            r#""headers":{"Host":"example.test"},"v2ray-http-upgrade":true}}]"#,
        ),
    )
}

#[test]
fn partial_and_deduplicate() -> TestResult {
    check(
        concat!(
            "ss://YWVzLTEyOC1nY206cHc@192.0.2.1:443#same\nunsupported://sample",
            "\nss://YWVzLTEyOC1nY206cHc@192.0.2.2:443#same",
        ),
        concat!(
            r#"[{"type":"ss","name":"same","server":"192.0.2.1","port":443,"password":"pw","#,
            r#""cipher":"aes-128-gcm"},{"type":"ss","name":"same","server":"192.0.2.2","port":443,"#,
            r#""password":"pw","cipher":"aes-128-gcm"}]"#,
        ),
    )
}

#[test]
fn generated_name_collision() -> TestResult {
    check(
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
    )
}
