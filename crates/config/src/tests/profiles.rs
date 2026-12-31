use super::*;

fn assert_desktop_rules(root: &yaml::Mapping) {
    let policy = root["dns"]["nameserver-policy"].as_object().unwrap();
    let keys: Vec<_> = policy.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "+.msftncsi.com,+.msftconnecttest.com,time.windows.com,+.mp.microsoft.com",
            "rule-set:microsoft@cn,win-update,steam@cn,apple@cn,apple-update,category-games@cn",
            "rule-set:google,gfw,geolocation-!cn",
            "rule-set:cn-domains",
        ]
    );
    assert_eq!(
        policy["rule-set:google,gfw,geolocation-!cn"],
        root["dns"]["nameserver"]
    );
    assert_eq!(
        policy["rule-set:cn-domains"],
        root["dns"]["default-nameserver"]
    );
    assert_eq!(
        root["dns"]["direct-nameserver"],
        root["dns"]["default-nameserver"]
    );
    assert_eq!(root["dns"]["cache-algorithm"], "arc");
    assert_eq!(root["dns"]["prefer-h3"], false);
    assert_eq!(root["dns"]["use-hosts"], true);
    assert_eq!(root["dns"]["use-system-hosts"], true);
    assert_eq!(root["dns"]["fake-ip-filter-mode"], "blacklist");
    let fake_ip_filter = root["dns"]["fake-ip-filter"].as_array().unwrap();
    for entry in ["stun.l.google.com", "lens.l.google.com", "+.tailscale.io"] {
        assert!(fake_ip_filter.iter().any(|item| item == entry));
    }
    assert_eq!(root["rule-providers"].as_object().unwrap().len(), 11);
    for (key, behavior) in [
        ("microsoft@cn", "domain"),
        ("win-update", "domain"),
        ("steam@cn", "domain"),
        ("apple@cn", "domain"),
        ("apple-update", "domain"),
        ("category-games@cn", "domain"),
        ("google", "domain"),
        ("gfw", "domain"),
        ("geolocation-!cn", "domain"),
        ("cn-domains", "domain"),
        ("cn-networks", "ipcidr"),
    ] {
        let provider = &root["rule-providers"][key];
        assert_eq!(provider["format"], "mrs");
        assert_eq!(provider["behavior"], behavior);
        assert_eq!(provider["type"], "http");
        assert_eq!(provider["proxy"], "DIRECT");
        assert_eq!(provider["interval"], 86_400);
        assert_eq!(provider["size-limit"], 8_388_608);
        assert_eq!(provider["path"], format!("./rules/{key}.mrs"));
        let path = match key {
            "cn-domains" => "geosite/cn".to_owned(),
            "cn-networks" => "geoip/cn".to_owned(),
            other => format!("geosite/{other}"),
        };
        assert_eq!(
            provider["url"],
            format!("https://fastly.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@meta/geo/{path}.mrs")
        );
    }
    assert!(root["rule-providers"].get("category-ads-all").is_none());
    let rules = root["rules"].as_array().unwrap();
    let pos = |rule: &str| rules.iter().position(|r| r == rule).unwrap();
    assert!(pos("PROCESS-NAME,tailscale.exe,DIRECT") < pos("RULE-SET,google,节点选择"));
    assert!(
        pos("IP-CIDR6,fd7a:115c:a1e0::/48,DIRECT,no-resolve") < pos("RULE-SET,google,节点选择")
    );
    assert!(pos("RULE-SET,microsoft@cn,DIRECT") < pos("RULE-SET,google,节点选择"));
    assert!(pos("RULE-SET,geolocation-!cn,节点选择") < pos("RULE-SET,cn-domains,DIRECT"));
    assert_eq!(rules.last(), Some(&json!("MATCH,节点选择")));
}

#[test]
fn extracted_desktop_uses_only_materialized_outbounds_and_survives_service_recheck() -> Result<()> {
    let raw = r"
proxy-anchor: &node {type: socks5, server: edge.example, port: 1080}
proxies:
  - {<<: *node, name: '剩余流量 20 GB'}
  - {<<: *node, name: Auto}
  - {<<: *node, name: Zürich}
  - {<<: *node, name: Zürich}
  - {type: direct, name: local}
proxy-groups: [{name: broken, filter: '['}]
rules: ['MATCH,DIRECT']
external-controller: '0.0.0.0:9090'
dns: {nameserver: [system]}
"
    .as_bytes();
    let patch =
        b"tun: {route-exclude-address: [192.0.2.0/24]}\nsniffer: {skip-domain: ['+.example']}";
    let candidate = compile_profile(
        raw,
        ProfileMode::ExtractNodes,
        false,
        &settings(),
        Some(patch),
    )?;
    let stage = compile_for_service(
        candidate.as_bytes(),
        &ControllerInjection::named_pipe()?,
        Policy::default(),
    )?;
    for yaml in [candidate, stage] {
        let root = yaml::parse(yaml.as_bytes())?;
        assert!(!root.contains_key("external-controller"));
        let nodes = root["proxies"].as_array().unwrap();
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0]["name"], "Auto-1");
        assert_eq!(nodes[2]["name"], "Zürich-2");
        assert!(nodes.iter().all(|n| n["server"] == "edge.example"));
        assert_eq!(root["proxy-groups"][0]["name"], "节点选择");
        assert_eq!(root["proxy-groups"][0]["proxies"], json!(["自动测速"]));
        assert_eq!(root["proxy-groups"][1]["name"], "自动测速");
        assert_eq!(root["proxy-groups"][2]["name"], "GLOBAL");
        assert_eq!(
            root["proxy-groups"][2]["proxies"],
            json!(["节点选择", "自动测速"])
        );
        assert_eq!(
            root["tun"]["route-exclude-address"],
            json!(["192.0.2.0/24"])
        );
        assert_eq!(root["profile"]["store-selected"], true);
        assert_eq!(root["profile"]["store-fake-ip"], true);
        assert_eq!(root["dns"]["ipv6"], false);
        assert_eq!(
            root["dns"]["default-nameserver"],
            json!([
                "https://223.5.5.5/dns-query",
                "https://1.12.12.12/dns-query"
            ])
        );
        assert_eq!(
            root["dns"]["nameserver"],
            json!([
                "https://1.1.1.1/dns-query#节点选择",
                "https://8.8.8.8/dns-query#节点选择"
            ])
        );
        assert_eq!(root["sniffer"]["skip-domain"], json!(["+.example"]));
        assert_eq!(root["sniffer"]["override-destination"], false);
        assert_desktop_rules(&root);
    }
    Ok(())
}

#[test]
fn extraction_fails_closed_without_nodes_or_with_local_references() {
    for input in [
        "{}",
        "proxy-providers: {}",
        "proxies: null",
        "proxies: []",
        "proxies: [{type: unknown}]",
        "proxies: [{type: reject}, {type: direct}, {type: ss, name: '到期时间 2027'}]",
    ] {
        assert!(matches!(
            compile_profile(
                input.as_bytes(),
                ProfileMode::ExtractNodes,
                false,
                &settings(),
                None
            ),
            Err(ConfigError::NoProxies)
        ));
    }
    assert!(matches!(
        compile_profile(
            b"proxies: [{type: ssh, private-key: key.pem}]",
            ProfileMode::ExtractNodes,
            false,
            &settings(),
            None
        ),
        Err(ConfigError::Policy(_))
    ));
}

#[test]
fn runtime_wins_but_explicit_servers_and_advanced_options_survive() -> Result<()> {
    let raw = b"dns: {nameserver: [https://1.1.1.1/dns-query]}\nsniffer: {skip-domain: ['+.test']}";
    let patch = br"
mode: direct
mixed-port: 0
log-level: debug
allow-lan: true
find-process-mode: off
ipv6: true
tun: {enable: false, auto-route: false, strict-route: false, mtu: 1200, stack: system}
dns: {default-nameserver: ['tls://9.9.9.9'], enable: false}
sniffer: {enable: false, sniff: {tls: {override-destination: true, ports: [8443]}}}
rules: ['MATCH,DIRECT']
";
    let mut runtime = settings();
    runtime.sniffer.enable = true;
    let root = yaml::parse(compile(raw, &runtime, Some(patch))?.as_bytes())?;
    assert_eq!(root["mixed-port"], 7890);
    assert_eq!(root["mode"], "rule");
    assert_eq!(root["allow-lan"], false);
    assert_eq!(root["ipv6"], false);
    assert_eq!(root["dns"]["ipv6"], false);
    assert_eq!(root["log-level"], "info");
    assert_eq!(root["find-process-mode"], "strict");
    assert_eq!(root["dns"]["enable"], true);
    runtime.ipv6 = true;
    let v6 = yaml::parse(compile(raw, &runtime, Some(patch))?.as_bytes())?;
    assert_eq!(v6["ipv6"], true);
    assert_eq!(v6["dns"]["ipv6"], true);
    assert_eq!(
        root["dns"]["nameserver"],
        json!(["https://1.1.1.1/dns-query"])
    );
    assert_eq!(root["dns"]["default-nameserver"], json!(["tls://9.9.9.9"]));
    assert_eq!(
        root["tun"],
        json!({"enable":true,"auto-route":true,"strict-route":true,"mtu":1400,"stack":"mips","dns-hijack":["any:53"]})
    );
    assert_eq!(root["sniffer"]["sniff"]["tls"], json!({"ports":[8443]}));
    assert!(root["sniffer"]["sniff"].get("TLS").is_none());
    assert_eq!(root["sniffer"]["skip-domain"], json!(["+.test"]));
    assert_eq!(root["rules"], json!(["MATCH,DIRECT"]));
    Ok(())
}

#[test]
fn null_sections_do_not_suppress_runtime_defaults() -> Result<()> {
    let mut runtime = settings();
    runtime.sniffer.enable = true;
    let raw = b"sniffer: {sniff: null}\ntun: {dns-hijack: null}";
    let root = yaml::parse(compile(raw, &runtime, None)?.as_bytes())?;
    assert_eq!(root["sniffer"]["sniff"]["TLS"]["ports"], json!([443, 8443]));
    assert_eq!(root["tun"]["dns-hijack"], json!(["any:53"]));
    Ok(())
}

#[test]
fn provider_helpers_and_hijack_targets_are_idempotent_and_confined() -> Result<()> {
    let source = br"
rule-anchor: &mrs {type: http, behavior: domain, format: mrs, url: 'https://example.org/steam@cn.mrs'}
rule-providers:
  steam: {<<: *mrs, path: ./rules/steam@cn.mrs}
  other: {<<: *mrs, path: ./providers/geo!cn.mrs}
tun: {dns-hijack: ['udp://any:53', 'tcp://any:53', '192.0.2.1:5353']}
";
    let compiled = compile(source, &settings(), None)?;
    let stage = compile_for_service(
        compiled.as_bytes(),
        &ControllerInjection::named_pipe()?,
        Policy::default(),
    )?;
    for text in [compiled, stage] {
        let root = yaml::parse(text.as_bytes())?;
        assert!(!root.contains_key("rule-anchor"));
        assert_eq!(
            root["tun"]["dns-hijack"],
            json!(["udp://any:53", "tcp://any:53", "192.0.2.1:5353"])
        );
    }
    let target = compile(b"tun: {dns-hijack: ['1.1.1.1:53']}", &settings(), None)?;
    assert_eq!(
        yaml::parse(target.as_bytes())?["tun"]["dns-hijack"],
        json!(["1.1.1.1:53", "any:53"])
    );
    for path in [
        "./rules/../escape",
        "././rules/x",
        "./rules/NUL.mrs",
        "./rules/file:stream",
        "./rules/CON.txt",
        "./rules/short~1",
        "./rules/x.",
    ] {
        let raw = format!(
            "rule-anchor: &r {{type: http, url: 'https://example.org/r', path: '{path}'}}\nrule-providers: {{p: {{<<: *r}}}}"
        );
        assert!(compile(raw.as_bytes(), &settings(), None).is_err());
    }
    Ok(())
}

#[test]
fn extracted_dialer_dependencies_must_survive_group_removal() {
    let extract =
        |raw: &[u8]| compile_profile(raw, ProfileMode::ExtractNodes, false, &settings(), None);
    assert!(
        extract(b"proxies: [{type: http, name: a}, {type: http, name: b, dialer-proxy: a}]")
            .is_ok()
    );
    assert!(extract(b"proxies: [{type: http, name: a, dialer_proxy: removed}]").is_err());
}
