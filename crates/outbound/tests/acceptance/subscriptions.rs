use super::TestResult;
use crate::check;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use mihomo_outbound::{parse_link, parse_subscription, to_json};

fn single(link: &str, expected: &str) -> TestResult {
    check(link, &format!("[{expected}]"))
}

type Alias = (&'static str, &'static str, &'static str, String);

fn tls_aliases() -> [Alias; 7] {
    let sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    [
        (
            "hysteria://192.0.2.1:443?up=10&down=20",
            "auth-str=Canon",
            "auth=Legacy",
            concat!(
                r#"{"type":"hysteria","name":"rank","server":"192.0.2.1","#,
                r#""port":443,"up":"10","down":"20","auth-str":"Canon"}"#,
            )
            .into(),
        ),
        (
            "hy2://Pass@192.0.2.1:443",
            "hop-interval=15-30",
            "hop_interval=45",
            concat!(
                r#"{"type":"hysteria2","name":"rank","server":"192.0.2.1","#,
                r#""port":443,"hop-interval":"15-30","password":"Pass"}"#,
            )
            .into(),
        ),
        (
            "anytls://Pass@192.0.2.1:443",
            "sni=A.test",
            "servername=B.test",
            concat!(
                r#"{"type":"anytls","name":"rank","server":"192.0.2.1","#,
                r#""port":443,"password":"Pass","sni":"A.test"}"#,
            )
            .into(),
        ),
        (
            "anytls://Pass@192.0.2.1:443",
            "fingerprint=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "hpkp=bad-base64",
            format!(
                r#"{{"type":"anytls","name":"rank","server":"192.0.2.1","port":443,"password":"Pass","fingerprint":"{sha256}"}}"#
            ),
        ),
        (
            "tuic://Pass@192.0.2.1:443",
            "congestion_control=bbr",
            "congestion-control=cubic",
            concat!(
                r#"{"type":"tuic","name":"rank","server":"192.0.2.1","#,
                r#""port":443,"token":"Pass","congestion-controller":"bbr"}"#,
            )
            .into(),
        ),
        (
            "https://192.0.2.1:443",
            "sni=A.test",
            "peer=B.test",
            concat!(
                r#"{"type":"http","name":"rank","server":"192.0.2.1","#,
                r#""port":443,"tls":true,"sni":"A.test"}"#,
            )
            .into(),
        ),
        (
            "socks5://192.0.2.1:1080",
            "udp=0",
            "udp-relay=1",
            concat!(
                r#"{"type":"socks5","name":"rank","server":"192.0.2.1","#,
                r#""port":1080,"udp":false}"#,
            )
            .into(),
        ),
    ]
}

pub(super) fn aliases() -> Vec<(String, String)> {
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
    let mut links = Vec::new();
    for (endpoint, a, b, expected) in cases.into_iter().chain(tls_aliases()) {
        let separator = if endpoint.contains('?') { '&' } else { '?' };
        let name = if endpoint == reality {
            "reality"
        } else {
            "rank"
        };
        for query in [format!("{a}&{b}"), format!("{b}&{a}")] {
            links.push((
                format!("{endpoint}{separator}{query}#{name}"),
                expected.clone(),
            ));
        }
    }
    links
}

#[test]
fn standard_spellings_win_in_either_order() -> TestResult {
    let cases = aliases();
    assert_eq!(cases.len(), 30);
    for (link, expected) in cases {
        single(&link, &expected)?;
    }
    Ok(())
}

const TROJAN: &str = "trojan://Unique_Credential%2B%25@192.0.2.1:443#N🚀%3F%E0%BF%BF";

pub(super) fn subscriptions() -> [String; 3] {
    let link = TROJAN;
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
    let standard = STANDARD.encode(&mixed);
    [mixed, folded, standard]
}

#[test]
fn subscriptions_skip_only_unreadable_or_unsupported_envelopes() -> TestResult {
    let link = TROJAN;
    let [mixed, folded, standard] = subscriptions();
    let trojan = parse_link(link).ok_or("trojan")?;
    assert!(format!("{trojan:?}").contains("<redacted>"));
    assert!(!format!("{trojan:?}").contains("Unique_Credential+%"));
    assert_eq!(
        to_json(&trojan)?,
        r#"{"type":"trojan","name":"N🚀?࿿","server":"192.0.2.1","port":443,"password":"Unique_Credential+%"}"#
    );
    let expected = concat!(
        r#"[{"type":"trojan","name":"N🚀?࿿","server":"192.0.2.1","port":443,"password":"Unique_Credential+%"},"#,
        r#"{"type":"http","name":"trimmed","server":"192.0.2.2","port":443,"tls":true,"sni":"trailing.test"},"#,
        r#"{"type":"http","name":"GLOBAL","server":"192.0.2.2","port":443,"tls":true}]"#,
    );
    for input in [mixed.clone(), folded, standard] {
        let nodes = parse_subscription(&input);
        assert_eq!(nodes.first(), Some(&trojan));
        super::verify(&nodes, expected)?;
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
    single(
        "  \u{feff}\u{feff} trojan://@server.test:0?udp=1&alpn=#  \t",
        r#"{"type":"trojan","name":"","server":"server.test","port":0,"password":"","alpn":[],"udp":true}"#,
    )?;
    single(
        "https://192.0.2.2:443?sni=trailing.test   \t",
        r#"{"type":"http","server":"192.0.2.2","port":443,"tls":true,"sni":"trailing.test"}"#,
    )?;
    single(
        "tuic://@server.test:0?udp=1&alpn=#",
        r#"{"type":"tuic","name":"","server":"server.test","port":0,"token":"","alpn":[]}"#,
    )?;
    let mieru =
        parse_link("mierus://User:Pass@192.0.2.1?port=443&protocol=TCP&port=444&protocol=UDP#M")
            .ok_or("mieru")?;
    assert_eq!(
        to_json(&mieru)?,
        r#"{"type":"mieru","name":"M","server":"192.0.2.1","port":443,"transport":"TCP","username":"User","password":"Pass"}"#
    );
    let wg = parse_link("wg://Private_Unique@192.0.2.1:2480#redaction").ok_or("wg")?;
    assert!(format!("{wg:?}").contains("<redacted>"));
    assert!(!format!("{wg:?}").contains("Private_Unique"));
    single(
        "trojan://192.0.2.2:443?sni=trailing.test   \t",
        r#"{"type":"trojan","server":"192.0.2.2","port":443,"sni":"trailing.test"}"#,
    )?;
    let vmess = parse_link("vmess://00000000-0000-4000-8000-000000000001@192.0.2.1:443#redaction")
        .ok_or("vmess")?;
    assert!(!format!("{vmess:?}").contains("00000000-0000-4000-8000-000000000001"));
    Ok(())
}
