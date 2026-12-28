use std::fmt::Debug;

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
};

use super::{
    common::V2Draft,
    json::Object,
    syntax::{
        ShareBody, ShareUri, Slot, boolean, decode, decode_base64, integer, list, packet_encoding,
    },
    vless_xhttp::XhttpDraft,
};
use crate::{parse_link, parse_subscription, to_json, to_proxies_json, to_proxies_yaml};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn rank_tracks_presence_including_empty_and_unrepresentable_values() {
    let mut text = Slot::default();
    assert!(!text.is_set());
    text.offer(3, Some("alias"));
    text.offer(3, Some("repeat"));
    assert_eq!(text.value, Some("alias"));
    text.offer(1, Some(""));
    text.offer(1, Some("repeat"));
    text.offer(2, Some("fallback"));
    assert_eq!(text.value, Some(""));
    let mut flag = Slot::default();
    flag.offer(2, Some(true));
    flag.offer(1, boolean("invalid"));
    flag.offer(1, Some(false));
    flag.offer(2, Some(true));
    assert!(flag.is_set());
    assert_eq!(flag.or_else(|| Some(true)), None);
    assert_eq!(Slot::default().or_else(|| Some(false)), Some(false));
}

#[test]
fn base64_alphabets_whitespace_padding_and_utf8() {
    let text = "࿿🚀abc";
    for engine in [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD] {
        let encoded = engine.encode(text);
        let folded = format!("\r\n{} \t\u{a0}{}\n", &encoded[..3], &encoded[3..]);
        assert_eq!(decode_base64(&folded).as_deref(), Some(text));
    }
    for input in ["aQ", "aQ=", "aQ=="] {
        assert_eq!(decode_base64(input).as_deref(), Some("i"));
    }
    assert_eq!(decode_base64("  ").as_deref(), Some(""));
    for invalid in [
        "a",
        "aR==",
        "aQ===",
        "a=bc",
        "@@@@",
        "/w==",
        "====",
        "aQ\u{feff}",
    ] {
        assert_eq!(decode_base64(invalid), None);
    }
}

#[test]
fn escapes_are_scalar_aware_and_do_not_apply_form_decoding() {
    assert_eq!(decode("%2b+%3f%23%20%E0%BF%BF%F0%9F%9A%80"), "++?# ࿿🚀");
    assert_eq!(
        decode("a%FF%20%ED%A0%80%41%F0%9F%zz%"),
        "a%FF %ED%A0%80A%F0%9F%zz%"
    );
    assert_eq!(decode("%2520+%C0%AF%0界"), "%20+%C0%AF%0界");
    assert_eq!(decode("%f\0%\0f"), "\u{f}%\0f");
    assert_eq!(integer(" \t+042\r"), Some(42));
    assert_eq!(integer("-9223372036854775808"), Some(i64::MIN));
    for s in [
        "1e1",
        "1.0",
        "9223372036854775808",
        "0x20",
        "１",
        "1_0",
        "\u{a0}2",
    ] {
        assert_eq!(integer(s), None);
    }
    for s in ["t", "  YES ", "1", "on", "TrUe"] {
        assert_eq!(boolean(s), Some(true));
    }
    for s in ["f", "  NO ", "0", "off", "FaLse"] {
        assert_eq!(boolean(s), Some(false));
    }
    for s in ["", "2", "enabled"] {
        assert_eq!(boolean(s), None);
    }
    assert_eq!(list(" a , , b, a , "), ["a", "b", "a"]);
    assert_eq!(packet_encoding("PACKET".into()), "packetaddr");
    assert_eq!(packet_encoding("pac\u{212a}et".into()), "packetaddr");
    assert_eq!(packet_encoding("Custom_X".into()), "Custom_X");
}

#[test]
fn authorities_preserve_empty_credentials_and_unbracketed_ipv6() -> TestResult {
    let uri = ShareUri::read("a%3Ab:c%3Ad@@[2001:db8::1]:0/ignored", false).ok_or("IPv6")?;
    assert_eq!(uri.credentials(), (Some("a:b".into()), Some("c:d@".into())));
    assert_eq!(uri.port(), Some(0));
    assert_eq!(uri.server().as_deref(), Some("2001:db8::1"));
    let uri = ShareUri::read(":@2001:db8::1", false).ok_or("unbracketed")?;
    assert_eq!(
        uri.credentials(),
        (Some(String::new()), Some(String::new()))
    );
    assert_eq!(uri.port(), None);
    assert_eq!(uri.server().as_deref(), Some("2001:db8::1"));
    for address in ["[a", "[::1]x", "a]", "a b:80", r"a\b:80"] {
        assert!(ShareUri::read(address, false).is_none());
    }
    check(
        "ss://TWlYOuC/vw==@h:1/path",
        r#"{"type":"ss","server":"h","port":1,"password":"࿿","cipher":"MiX"}"#,
    )
}

#[test]
fn optional_json_is_bounded_and_preserves_duplicate_semantics() -> TestResult {
    let obj = Object::parse(concat!(
        r#"{"x":"first","x":"last","a":1.20e+2,"arr":[false,"",1," a,b "],"#,
        r#""\ud800":"bad","bad":"\udc01"}"#,
    ))
    .ok_or("valid envelope")?;
    assert_eq!(obj.text(&["x"]).as_deref(), Some("last"));
    assert_eq!(obj.field(&["a"]).scalar().as_deref(), Some("1.20e+2"));
    assert_eq!(obj.field(&["a"]).number(), None);
    assert_eq!(
        obj.field(&["arr"]).strings(),
        Some(vec![String::new(), " a,b ".into()])
    );
    let headers = obj.headers(super::json::Field::text);
    assert_eq!(headers.len(), 1);
    assert_eq!(headers["x"], "first");
    for s in ["{}", r#"{"v":"[}"}"#] {
        assert!(Object::parse(s).is_some());
    }
    for s in ["[]", "{}{}", "null", r#"{"x":1,}"#, r#"{"x":[1,]}"#] {
        assert!(Object::parse(s).is_none());
    }
    let nested = |n| format!("{{\"v\":{}1{}}}", "[".repeat(n), "]".repeat(n));
    assert!(Object::parse(&nested(63)).is_some());
    assert!(Object::parse(&nested(64)).is_none());
    Ok(())
}

pub(super) fn redacted(value: &impl Debug) {
    for description in [format!("{value:?}"), format!("{value:#?}")] {
        assert!(description.ends_with(" { <redacted> }"));
        assert!(!description.contains("Unique_Credential"));
    }
}

#[test]
fn syntax_and_shared_drafts_hide_all_values() -> TestResult {
    let body = ShareBody::new(
        "Unique_Credential@h?path=Unique_Credential&ech=Unique_Credential&pbk=Unique_Credential&private-key=Unique_Credential",
    );
    redacted(&body);
    redacted(&ShareUri::read(body.endpoint, false).ok_or("uri")?);
    redacted(&body.parameters());
    let mut draft = V2Draft::default();
    for p in body.parameters() {
        redacted(&p);
        draft.read(&p);
    }
    redacted(&draft);
    redacted(&draft.common);
    redacted(&draft.common.private_key);
    redacted(&draft.common.transport);
    redacted(&draft.common.reality);
    redacted(&draft.common.ech);
    let mut xhttp = XhttpDraft::default();
    xhttp.extra.offer(1, Some("Unique_Credential".into()));
    redacted(&xhttp);
    Ok(())
}

fn check(link: &str, expected: &str) -> TestResult {
    let node = parse_link(link).ok_or("unreadable link")?;
    assert_eq!(to_json(&node)?, expected);
    let nodes = parse_subscription(link);
    assert_eq!(nodes, [node]);
    assert_eq!(
        to_proxies_json(&nodes)?,
        format!(r#"{{"proxies":[{expected}]}}"#)
    );
    assert_eq!(to_proxies_yaml(&nodes)?, format!("proxies: [{expected}]\n"));
    Ok(())
}

#[test]
fn malformed_json_keys_do_not_interrupt_a_subscription() -> TestResult {
    let data = STANDARD.encode(r#"{"v":1,"\ud800":1,"id":"a"}"#);
    let link = format!("vmess://{data}");
    let expected = r#"{"type":"vmess","uuid":"a","alterId":0,"cipher":"auto"}"#;
    check(&link, expected)?;
    let lines = format!("{link}\nvmess://%%%\rtrojan://p@h\n{link}");
    let middle = r#"{"type":"trojan","server":"h","password":"p"}"#;
    for input in [&lines, &URL_SAFE_NO_PAD.encode(&lines)] {
        assert_eq!(
            to_proxies_yaml(&parse_subscription(input))?,
            format!("proxies: [{expected},{middle},{expected}]\n")
        );
    }
    Ok(())
}

#[test]
fn standard_spellings_win_in_either_order() -> TestResult {
    let uuid = "00000000-0000-4000-8000-000000000001";
    let vless = format!("vless://{uuid}@192.0.2.1:443");
    let classic = format!("vmess://{uuid}@192.0.2.1:443?encryption=auto");
    let reality = format!("{vless}?security=reality");
    let ranked = |suffix: &str| {
        format!(
            r#"{{"type":"vless","name":"rank","server":"192.0.2.1","port":443,"uuid":"{uuid}",{suffix}}}"#
        )
    };
    let pbk = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let primary_key = format!("pbk={pbk}");
    let cases = [
        (
            vless.as_str(),
            "sni=A.test",
            "peer=b.test",
            ranked(r#""servername":"A.test""#),
        ),
        (
            &vless,
            "allowInsecure=0",
            "insecure=1",
            ranked(r#""skip-cert-verify":false"#),
        ),
        (&vless, "sni=", "peer=b.test", ranked(r#""servername":"""#)),
        (
            &vless,
            "type=raw",
            "network=grpc",
            ranked(r#""network":"tcp""#),
        ),
        (
            &classic,
            "aid=0",
            "alterId=8",
            format!(
                r#"{{"type":"vmess","name":"rank","server":"192.0.2.1","port":443,"uuid":"{uuid}","alterId":0,"cipher":"auto"}}"#
            ),
        ),
        (
            "trojan://Pass@192.0.2.1:443",
            "sni=A.test",
            "peer=B.test",
            concat!(
                r#"{"type":"trojan","name":"rank","server":"192.0.2.1","port":443,"#,
                r#""password":"Pass","sni":"A.test"}"#,
            )
            .into(),
        ),
        (
            "ss://aes-128-gcm:Pass@192.0.2.1:443",
            "udp-over-tcp=0",
            "uot=1",
            concat!(
                r#"{"type":"ss","name":"rank","server":"192.0.2.1","port":443,"#,
                r#""password":"Pass","cipher":"aes-128-gcm","udp-over-tcp":false}"#,
            )
            .into(),
        ),
        (
            &reality,
            primary_key.as_str(),
            "publicKey=invalid",
            format!(
                r#"{{"type":"vless","name":"reality","server":"192.0.2.1","port":443,"uuid":"{uuid}","tls":true,"reality-opts":{{"public-key":"{pbk}"}}}}"#
            ),
        ),
    ];
    for (endpoint, a, b, expected) in cases {
        let separator = if endpoint.contains('?') { '&' } else { '?' };
        let name = if endpoint == reality {
            "reality"
        } else {
            "rank"
        };
        for query in [format!("{a}&{b}"), format!("{b}&{a}")] {
            check(&format!("{endpoint}{separator}{query}#{name}"), &expected)?;
        }
    }
    Ok(())
}

#[test]
fn subscriptions_skip_only_unreadable_or_unsupported_envelopes() -> TestResult {
    let link = "trojan://Unique_Credential%2B%25@192.0.2.1:443#N🚀%3F%E0%BF%BF";
    let malformed = format!(
        "vmess://{}\r\nssr://%%%\r",
        URL_SAFE_NO_PAD.encode(r#"{"ps":"a"#)
    );
    let mixed = format!(
        "\u{feff}  {link}\r\ninvalid line\nunknown://x\n{malformed}https://192.0.2.2:443?sni=trailing.test#trimmed   \t\r\nhttps://192.0.2.2:443#GLOBAL"
    );
    let encoded = URL_SAFE_NO_PAD.encode(&mixed);
    assert!(encoded.contains(['-', '_']));
    let folded = format!(" \r\n{}\r\n\t{}\r\n", &encoded[..25], &encoded[25..]);
    let single = parse_link(link).ok_or("trojan")?;
    redacted(&single);
    assert_eq!(
        to_json(&single)?,
        r#"{"type":"trojan","name":"N🚀?࿿","server":"192.0.2.1","port":443,"password":"Unique_Credential+%"}"#
    );
    for input in [mixed.clone(), folded, STANDARD.encode(&mixed)] {
        assert_eq!(parse_subscription(&input), std::slice::from_ref(&single));
    }
    for bad in [
        &mixed,
        "trojan://[2001:db8::1:443#broken",
        "vmess://%%%",
        "VLESS://",
        "ssr://%%%",
        "ss://not-base64",
        "unknown://x",
        "vless://a\nss://h",
    ] {
        assert!(parse_link(bad).is_none());
    }
    assert_eq!(parse_subscription("not a link\r\nproxies: []"), vec![]);
    check(
        "  \u{feff}\u{feff} trojan://@server.test:0?udp=1&alpn=#  \t",
        r#"{"type":"trojan","name":"","server":"server.test","port":0,"password":"","alpn":[],"udp":true}"#,
    )?;
    check(
        "trojan://192.0.2.2:443?sni=trailing.test   \t",
        r#"{"type":"trojan","server":"192.0.2.2","port":443,"sni":"trailing.test"}"#,
    )?;
    let vmess = parse_link("vmess://00000000-0000-4000-8000-000000000001@192.0.2.1:443#redaction")
        .ok_or("vmess")?;
    assert!(!format!("{vmess:?}").contains("00000000-0000-4000-8000-000000000001"));
    Ok(())
}

#[test]
fn xhttp_buffer_precedence_and_explicit_zero() -> TestResult {
    check(
        concat!(
            r#"vless://u@h:1?type=xhttp&extra={"maxReceiveBufferPerStream":128,"#,
            r#""downloadSettings":{"max-receive-buffer-per-stream":0}}"#,
        ),
        concat!(
            r#"{"type":"vless","server":"h","port":1,"uuid":"u","network":"xhttp","#,
            r#""xhttp-opts":{"max-receive-buffer-per-stream":128,"#,
            r#""download-settings":{"max-receive-buffer-per-stream":0}}}"#,
        ),
    )?;
    check(
        concat!(
            "vless://u@h:1?type=xhttp&max-receive-buffer-per-stream=0&extra=",
            r#"{"maxReceiveBufferPerStream":128,"downloadSettings":{"xhttpSettings":{"#,
            r#""extra":{"maxReceiveBufferPerStream":"21"}}}}"#,
        ),
        concat!(
            r#"{"type":"vless","server":"h","port":1,"uuid":"u","network":"xhttp","#,
            r#""xhttp-opts":{"max-receive-buffer-per-stream":0,"#,
            r#""download-settings":{"max-receive-buffer-per-stream":21}}}"#,
        ),
    )?;
    check(
        concat!(
            "vless://u@h?type=xhttp&maxReceiveBufferPerStream=no&max-receive-buffer-per-stream=4",
            r#"&extra={"maxReceiveBufferPerStream":8,"xmux":null,"reuse-settings":{}}"#,
        ),
        r#"{"type":"vless","server":"h","uuid":"u","network":"xhttp","xhttp-opts":{}}"#,
    )
}

#[test]
fn web_socket_path_conventions_and_invalid_standard_values() -> TestResult {
    check(
        concat!(
            "vless://u@h:1?type=WS&ed=bad&ed=13&maxEarlyData=7",
            "&path=/p?ed%3D8%26eh%3DX%2520Y%26ed%3D9%26ed%3Dbad&fp=Chrome",
            "&flow=XTLS-RPRX-VISION&encryption=Ab%2B&packetEncoding=PACKET",
            "&pbk=p&security=bad&tls=true&supportX25519mlkem768",
        ),
        concat!(
            r#"{"type":"vless","server":"h","port":1,"uuid":"u","flow":"xtls-rprx-vision","#,
            r#""packet-encoding":"packetaddr","encryption":"Ab+","network":"ws","#,
            r#""reality-opts":{"public-key":"p","support-x25519mlkem768":true},"#,
            r#""ws-opts":{"path":"/p?eh=X%20Y&ed=bad","early-data-header-name":"X Y"},"#,
            r#""client-fingerprint":"chrome"}"#,
        ),
    )?;
    check(
        concat!(
            "vless://u@h?type=HTTP-upgrade&path=/p?ed%3D0&maxEarlyData=1",
            r#"&http-upgrade-fast-open=bad&host=abc&headers={"Host":"preferred","host":"x"}"#,
        ),
        concat!(
            r#"{"type":"vless","server":"h","uuid":"u","network":"ws","ws-opts":{"path":"/p","#,
            r#""headers":{"Host":"preferred","host":"x"},"max-early-data":1,"v2ray-http-upgrade":true}}"#,
        ),
    )?;
    check(
        r#"vless://u@h?type=ws&obfsParam={"host":"h","foo":"bar"}&max-early-data=0"#,
        concat!(
            r#"{"type":"vless","server":"h","uuid":"u","network":"ws","ws-opts":{"#,
            r#""headers":{"Host":"h","foo":"bar","host":"h"},"max-early-data":0}}"#,
        ),
    )
}

#[test]
fn trojan_nested_ss_and_grpc() -> TestResult {
    check(
        concat!(
            "trojan://p@h?type=grpc&path=X&grpcUserAgent=ua&pingInterval=0&maxConnections=2",
            "&minStreams=1&maxStreams=9&ss-enabled=bad&ss-password=p&ss-method=raw",
            "&sid=01&ech=abc&ech-enable=0&fp=QQ&peer=s",
        ),
        concat!(
            r#"{"type":"trojan","server":"h","password":"p","sni":"s","network":"grpc","#,
            r#""ech-opts":{"enable":false,"config":"abc"},"reality-opts":{"short-id":"01"},"#,
            r#""grpc-opts":{"grpc-service-name":"X","grpc-user-agent":"ua","ping-interval":0,"#,
            r#""max-connections":2,"min-streams":1,"max-streams":9},"#,
            r#""ss-opts":{"method":"raw","password":"p"},"client-fingerprint":"qq"}"#,
        ),
    )
}

#[test]
fn vmess_json_precedence_arrays_and_legacy_kcp() -> TestResult {
    let classic = |json: &str| format!("vmess://{}", URL_SAFE_NO_PAD.encode(json));
    check(
        &classic(concat!(
            r#"{"ps":"x","id":"u","net":"tcp","type":"http","path":["/a",false,"/b"],"#,
            r#""host":"one,two","headers":{"A":"one,two","A":["second"],"Z":["x",null,""]},"#,
            r#""pbk":"p","fp":"Chrome","verify_cert":false,"aid":1.0,"scy":"GCM","alpn":"a,b"}"#,
        )),
        concat!(
            r#"{"type":"vmess","name":"x","uuid":"u","alterId":0,"cipher":"aes-128-gcm","#,
            r#""network":"http","alpn":["a","b"],"skip-cert-verify":true,"#,
            r#""reality-opts":{"public-key":"p"},"http-opts":{"path":["/a","/b"],"#,
            r#""headers":{"A":["one,two"],"Host":["one","two"],"Z":["x",""]}},"#,
            r#""client-fingerprint":"Chrome"}"#,
        ),
    )?;
    check(
        &classic(concat!(
            r#"{"v":2,"ps":"first","ps":"last","net":"HTTP2","host":["a",3,"b"],"#,
            r#""allowInsecure":null,"verify_cert":true,"pbk":"x","tls":"none","id":"a","port":"  -1 "}"#,
        )),
        concat!(
            r#"{"type":"vmess","name":"last","port":-1,"uuid":"a","alterId":0,"cipher":"auto","#,
            r#""network":"h2","tls":false,"h2-opts":{"host":["a","b"]}}"#,
        ),
    )?;
    assert!(parse_link(&classic(r#"{"other":"unknown"}"#)).is_none());
    check(
        concat!(
            "vmess://a@h?type=MKCP&seed=s&header_type=abc&cipher=GCM",
            "&authenticatedLength&global-padding=0&packetAddr&xudp=false",
        ),
        concat!(
            r#"{"type":"vmess","server":"h","uuid":"a","alterId":0,"cipher":"aes-128-gcm","#,
            r#""network":"mkcp","mkcp-opts":{"seed":"s","header":"abc"},"packet-addr":true,"#,
            r#""xudp":false,"global-padding":false,"authenticated-length":true}"#,
        ),
    )
}

#[test]
fn shadowsocks_normalizes_known_ciphers_only() -> TestResult {
    for (input, canonical) in [
        ("PLAIN", "none"),
        ("ChaCha20_Poly1305", "chacha20-ietf-poly1305"),
        ("AEAD_CHACHA20_POLY1305", "chacha20-ietf-poly1305"),
        ("XChaCha20_Poly1305", "xchacha20-ietf-poly1305"),
        ("aead-xchacha20-poly1305", "xchacha20-ietf-poly1305"),
        ("AEAD_AES_128_GCM", "aes-128-gcm"),
        ("aead-AES-192-gcm", "aes-192-gcm"),
        ("AEAD_AES_256_GCM", "aes-256-gcm"),
        ("2022_BLA\u{212a}E3_AES_128_GCM", "2022-blake3-aes-128-gcm"),
        ("MiXeD_Cipher", "MiXeD_Cipher"),
    ] {
        check(
            &format!("ss://{input}:p@h"),
            &format!(r#"{{"type":"ss","server":"h","password":"p","cipher":"{canonical}"}}"#),
        )?;
    }
    Ok(())
}

#[test]
fn shadowsocks_nested_queries_keep_ranks_and_raw_legacy_passwords() -> TestResult {
    let encoded = URL_SAFE_NO_PAD.encode("plain:pass%20@host:1?udp=0&uot-version=2#inner");
    check(
        &format!("ss://{encoded}?udp-relay=1&uot-version=3"),
        concat!(
            r#"{"type":"ss","name":"inner","server":"host","port":1,"password":"pass%20","#,
            r#""cipher":"none","udp":false,"udp-over-tcp-version":3}"#,
        ),
    )?;
    let encoded = URL_SAFE_NO_PAD
        .encode("2001:db8::4:88:p:c:o:UA/?group=aGlkZGVu&remarks=YWE&protoparam=cHJvdG8&udp=1");
    check(
        &format!("ssr://{encoded}?remarks=b3V0ZXI&protocol-param=YWxpYXM"),
        concat!(
            r#"{"type":"ssr","name":"outer","server":"2001:db8::4","port":88,"password":"P","#,
            r#""cipher":"c","obfs":"o","protocol":"p","protocol-param":"proto","udp":true}"#,
        ),
    )
}

#[test]
fn shadowsocks_query_plugins_can_override_endpoint() -> TestResult {
    let gost =
        STANDARD.encode(r#"{"host":"g","route":"Wss","address":"new","port":"0","tls":false}"#);
    let v2ray = STANDARD.encode(r#"{"mode":"WS","headers":{"Z":"B"},"tls":false,"mux":true}"#);
    check(
        &format!("ss://a:p@h?v2ray-plugin={v2ray}&gost={gost}"),
        concat!(
            r#"{"type":"ss","server":"new","port":0,"password":"p","cipher":"a","#,
            r#""plugin":"gost-plugin","plugin-opts":{"mode":"websocket","host":"g","tls":true}}"#,
        ),
    )?;
    check(
        &format!("ss://a:p@h?v2ray-plugin={v2ray}"),
        concat!(
            r#"{"type":"ss","server":"h","password":"p","cipher":"a","plugin":"v2ray-plugin","#,
            r#""plugin-opts":{"mode":"websocket","tls":false,"headers":{"Z":"B"},"mux":true}}"#,
        ),
    )?;
    for suffix in ["plugin=", "shadow-tls=invalid"] {
        check(
            &format!("ss://a:p@h?gost={gost}&{suffix}"),
            r#"{"type":"ss","server":"h","password":"p","cipher":"a"}"#,
        )?;
    }
    Ok(())
}

#[test]
fn sip003_uses_each_typed_branch_and_retains_unknown_tokens() -> TestResult {
    let cases = [
        (
            "simple-obfs;mode=http;obfs=TLS;host=a;obfs-host=b",
            "obfs",
            r#"{"mode":"tls","host":"b"}"#,
        ),
        (
            concat!(
                "v2ray-plugin;mode=httpupgrade;path=/a;tls;ech=test;",
                r#"http-upgrade-fast-open=0;headers={"X":"B"}"#
            ),
            "v2ray-plugin",
            concat!(
                r#"{"mode":"websocket","path":"/a","tls":true,"ech-opts":{"enable":true,"config":"test"},"#,
                r#""headers":{"X":"B"},"v2ray-http-upgrade":true,"v2ray-http-upgrade-fast-open":false}"#
            ),
        ),
        (
            "gost-plugin;mode=ws;tls=false;mux=on;pinSHA256=x;fingerprint=fp;host=h",
            "gost-plugin",
            r#"{"mode":"websocket","host":"h","tls":false,"fingerprint":"fp","mux":true}"#,
        ),
        (
            r"shadowtls;host=h;password=a\;b\=c\:d\\e;version=3;alpn=h2,h3",
            "shadow-tls",
            r#"{"password":"a;b=c:d\\e","host":"h","version":3,"alpn":["h2","h3"]}"#,
        ),
        (
            "restls;version-hint=x;restls-script=s;force-tls-12=1;force-tls12=0",
            "restls",
            r#"{"version-hint":"x","restls-script":"s","force-tls12":false}"#,
        ),
        (
            "jls;host=h;username=u;password=p;alpn=",
            "jls",
            r#"{"host":"h","username":"u","password":"p","alpn":[]}"#,
        ),
        (
            concat!(
                "kcptun;key=x;crypt=y;mode=z;conn=bad;conn=1;autoexpire=1;scavengettl=2;",
                "mtu=3;ratelimit=4;sndwnd=5;rcvwnd=6;datashard=7;parityshard=8;dscp=9;",
                "nocomp;acknodelay=off;nodelay=0;interval=11;resend=12;nc=13;sockbuf=14;",
                "smuxver=15;smuxbuf=16;framesize=17;streambuf=18;keepalive=19",
            ),
            "kcptun",
            concat!(
                r#"{"key":"x","crypt":"y","mode":"z","autoexpire":1,"scavengettl":2,"mtu":3,"#,
                r#""ratelimit":4,"sndwnd":5,"rcvwnd":6,"datashard":7,"parityshard":8,"dscp":9,"#,
                r#""nocomp":true,"acknodelay":false,"nodelay":0,"interval":11,"resend":12,"nc":13,"#,
                r#""sockbuf":14,"smuxver":15,"smuxbuf":16,"framesize":17,"streambuf":18,"keepalive":19}"#,
            ),
        ),
    ];
    for (plugin, name, options) in cases {
        let prefix = r#"{"type":"ss","server":"h","password":"p","cipher":"A_Custom","#;
        check(
            &format!("ss://A_Custom:p@h?plugin={plugin}"),
            &format!(r#"{prefix}"plugin":"{name}","plugin-opts":{options}}}"#),
        )?;
    }
    check(
        "ss://A_Custom:p@h?plugin=My_Plugin;mode=http",
        r#"{"type":"ss","server":"h","password":"p","cipher":"A_Custom","plugin":"My_Plugin"}"#,
    )
}
