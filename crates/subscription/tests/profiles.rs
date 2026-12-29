mod common;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::{TestResult, settings};
use mihomo_config::{compile, parse_mapping};
use mihomo_subscription::{
    MAX_CONFIG_BYTES, SourceKind, SubscriptionError as Error, decode_subscription,
};
use serde_json::{Value, json};

fn check_routing(yaml: &[u8], names: &[&str]) -> TestResult {
    let compiled = compile(yaml, &settings()?, None)?;
    let root = parse_mapping(yaml)?;
    let effective = parse_mapping(compiled.as_bytes())?;
    let actual: Vec<_> = root["proxies"]
        .as_array()
        .ok_or("missing proxy list")?
        .iter()
        .map(|node| node["name"].as_str().ok_or("missing name"))
        .collect::<Result<_, _>>()?;
    assert_eq!(actual, names);
    let choices: Vec<_> = ["Auto", "DIRECT"]
        .into_iter()
        .chain(names.iter().copied())
        .collect();
    let groups = json!([
        {"name":"Proxy", "type":"select", "proxies":choices},
        {"name":"Auto", "type":"url-test", "url":"https://www.gstatic.com/generate_204",
         "interval":300, "tolerance":50, "proxies":names}
    ]);
    let rules = json!([
        "DOMAIN-SUFFIX,local,DIRECT",
        "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
        "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
        "IP-CIDR,172.16.0.0/12,DIRECT,no-resolve",
        "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
        "IP-CIDR6,::1/128,DIRECT,no-resolve",
        "IP-CIDR6,fc00::/7,DIRECT,no-resolve",
        "MATCH,Proxy"
    ]);
    for mapping in [&root, &effective] {
        assert_eq!(mapping["proxy-groups"], groups);
        assert_eq!(mapping["rules"], rules);
        assert_eq!(mapping["proxies"], root["proxies"]);
    }
    assert!(!root.contains_key("mixed-port"));
    assert_eq!(effective["mixed-port"], 7890);
    Ok(())
}

#[test]
fn complete_profiles_keep_all_original_bytes_including_bom() -> TestResult {
    for text in [
        "\r\n# comment\r\nproxies: [{type: direct, name: Test}]\r\nrules: ['MATCH,Test']\r\n  ",
        "proxy-providers: {local: {type: inline, payload: []}}\nproxy-groups: []\n",
        "{\"proxies\": [], \"rules\": [], \"proxy-groups\": []}",
        "---\nx-source: &source {proxies: [{name: a, type: direct}]}\n<<: *source\nrules: []\n...\n",
    ] {
        for bom in ["", "\u{feff}"] {
            let profile = decode_subscription(format!("{bom}{text}").as_bytes(), &settings()?)?;
            assert_eq!(profile.kind, SourceKind::ClashYaml);
            assert_eq!(profile.yaml, format!("{bom}{text}").as_bytes());
        }
    }
    Ok(())
}

#[test]
fn fragment_resolves_aliases_and_keeps_other_settings_without_injecting_text() -> TestResult {
    let text = r#"---
x-base: &base
  type: socks5
  server: localhost
  port: 1234
  password: "secret\u0085value"
proxies:
  - {<<: *base, name: DIRECT}
  - {<<: *base, name: Auto}
  - {<<: *base, name: Auto-1}
  - {<<: *base, name: 'a: "quoted" # one'}
  - {<<: *base, name: 'a: "quoted" # one'}
  - {<<: *base}
ipv6: true
...
"#;
    let profile = decode_subscription(text.as_bytes(), &settings()?)?;
    assert_eq!(profile.kind, SourceKind::ClashProxiesFragment);
    assert_eq!(profile.yaml, text.as_bytes());
    assert!(!format!("{profile:?}").contains("secret"));
    check_routing(
        mihomo_config::synthesize_profile(&profile.yaml)?.as_bytes(),
        &[
            "DIRECT-1",
            "Auto-2",
            "Auto-1",
            "a: \"quoted\" # one",
            "a: \"quoted\" # one-2",
            "socks5-6",
        ],
    )?;
    let root = parse_mapping(&profile.yaml)?;
    assert_eq!(root["ipv6"], Value::Bool(true));
    assert_eq!(root["proxies"][0]["password"], "secret\u{85}value");
    assert_eq!(root["proxies"][5]["port"], 1234);
    let flow = decode_subscription(
        br#"{"proxies":[{"type":"direct","name":"one"}]}"#,
        &settings()?,
    )?;
    check_routing(
        mihomo_config::synthesize_profile(&flow.yaml)?.as_bytes(),
        &["one"],
    )?;
    Ok(())
}

#[test]
fn plain_and_base64_names_are_stable_and_do_not_steal_existing_suffixes() -> TestResult {
    let links = [
        "",
        "%00%09%20",
        "Node",
        "Node",
        "Node-2",
        "Node",
        "DIRECT",
        "DIRECT-1",
        "DIRECT",
        "REJECT",
        "REJECT-DROP",
        "PASS",
        "COMPATIBLE",
        "GLOBAL",
        "Proxy",
        "Auto",
        "%20A%0DB%20",
        "%22%5D%2C%20%23%3A%20hello",
        "%E4%B8%AD%E6%96%87",
    ]
    .map(|name| format!("vless://7bfdb367-7a11-44ae-8a7e-87cf42d78b91@example.org:443#{name}"))
    .join("\r\n");
    let expected = [
        "vless-1",
        "vless-2",
        "Node",
        "Node-3",
        "Node-2",
        "Node-4",
        "DIRECT-2",
        "DIRECT-1",
        "DIRECT-3",
        "REJECT-1",
        "REJECT-DROP-1",
        "PASS-1",
        "COMPATIBLE-1",
        "GLOBAL-1",
        "Proxy-1",
        "Auto-1",
        "AB",
        "\"], #: hello",
        "中文",
    ];
    let profile = decode_subscription(links.as_bytes(), &settings()?)?;
    assert_eq!(profile.kind, SourceKind::ShareLinks);
    assert_eq!(parse_mapping(&profile.yaml)?["proxies"][0]["type"], "vless");
    check_routing(&profile.yaml, &expected)?;
    for payload in [STANDARD.encode(&links), links] {
        let fixture = format!("\u{feff} \r\n{payload}\n ");
        let decoded = decode_subscription(fixture.as_bytes(), &settings()?)?;
        assert_eq!(decoded.kind, SourceKind::ShareLinks);
        assert_eq!(decoded.yaml, profile.yaml);
    }
    Ok(())
}

#[test]
fn empty_names_use_the_canonical_protocol_and_expanded_position() -> TestResult {
    let text = b"socks://localhost:1080\nunreadable\nhttps://localhost:3128\nmieru://host?port=1&port=2\ntrojan://pw@example.com:443#%20";
    let profile = decode_subscription(text, &settings()?)?;
    check_routing(
        &profile.yaml,
        &["socks5-1", "http-2", "mieru-3", "mieru-4", "trojan-5"],
    )?;
    Ok(())
}

#[test]
fn invalid_yaml_and_prohibited_fields_cannot_fall_through_to_links() -> TestResult {
    for text in [
        "proxies: [\nhttps://example.com:443",
        "proxies: []\nproxies: []\nrules: []",
        "proxies: [{name: a, type: direct}]\n---\nrules: []",
        "proxies: [{name: A, type: ssh, private-key: secret}]\n",
        "proxies: []\nrules: []\ntls: {certificate: secret}",
        "proxies: []\nproxy-groups: [{filter: '['}]",
        "proxy-providers: {bad: {type: file, path: providers/x}}\nrules: []",
        "proxies: {type: direct}",
        "proxies: [bad]",
        "proxies: [{name: a}]",
        "proxies: [{name: [bad], type: direct}]",
    ] {
        let err = decode_subscription(text.as_bytes(), &settings()?)
            .err()
            .ok_or("expected failure")?;
        assert_eq!(err, Error::InvalidProfile, "{text}");
        assert!(!format!("{err} {err:?}").contains("secret"));
    }
    Ok(())
}

#[test]
fn reject_html_empty_bad_utf8_and_oversize_inputs() -> TestResult {
    for text in [
        "\u{feff} \n<!DOCTYPE html><html>",
        "  <HtML lang='en'>\nhttps://example.com:443",
    ] {
        assert_eq!(
            decode_subscription(text.as_bytes(), &settings()?)
                .err()
                .ok_or("expected failure")?,
            Error::HtmlResponse
        );
    }
    for text in [
        "",
        "  ",
        "bogus",
        "proxies: []",
        "proxy-providers: {}",
        "x-inner:\n  proxies: []\n",
    ] {
        assert_eq!(
            decode_subscription(text.as_bytes(), &settings()?)
                .err()
                .ok_or("expected failure")?,
            Error::EmptyNodes
        );
    }
    assert_eq!(
        decode_subscription(&[0xff], &settings()?)
            .err()
            .ok_or("expected failure")?,
        Error::InvalidEncoding
    );
    assert_eq!(
        decode_subscription(&vec![b'x'; MAX_CONFIG_BYTES + 1], &settings()?)
            .err()
            .ok_or("expected failure")?,
        Error::TooLarge
    );
    Ok(())
}

#[test]
fn provider_only_yaml_is_a_complete_preserved_profile() -> TestResult {
    let raw =
        b"proxies: null\nproxy-providers: {remote: {type: http, url: 'https://example.org/nodes'}}";
    let profile = decode_subscription(raw, &settings()?)?;
    assert_eq!(profile.kind, SourceKind::ClashYaml);
    assert_eq!(profile.yaml, raw);
    Ok(())
}
