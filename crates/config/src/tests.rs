use std::{fs, num::NonZeroU16};

use serde_json::json;
use sha2::{Digest, Sha256};

use super::*;

mod overrides;
mod profiles;

#[test]
fn effective_desktop_tun_uses_runtime_switches() -> Result<()> {
    let raw = b"proxies: [{name: node, type: socks5, server: 192.0.2.1, port: 1080}]";
    let mut options = settings();
    let inspect = |options: &RuntimeSettings| {
        let bytes = compile_profile(raw, ProfileMode::ExtractNodes, false, options, None)?;
        effective_tun(bytes.as_bytes())
    };
    let tun = inspect(&options)?;
    assert!(tun.enabled && tun.auto_route && tun.ipv4_enabled && !tun.ipv6_enabled);
    assert_eq!(tun.device, "Meta");
    assert_eq!(
        tun.local_dns,
        Some(LocalDnsTarget {
            source: [198, 18, 0, 1].into(),
            peer: ([198, 18, 0, 2], 53).into(),
        })
    );
    assert_eq!(tun.exclusions.len(), 2);
    assert_eq!(
        tun.exclusions[0],
        (std::net::IpAddr::from([100, 64, 0, 0]), 10)
    );
    assert_eq!(tun.exclusions[1].0.to_string(), "fd7a:115c:a1e0::");
    assert_eq!(tun.exclusions[1].1, 48);
    options.ipv6 = true;
    options.tun.auto_route = false;
    let dual = inspect(&options)?;
    assert!(dual.ipv6_enabled && !dual.auto_route);
    options.tun.enable = false;
    let disabled = inspect(&options)?;
    assert!(!disabled.enabled && disabled.local_dns.is_none());
    Ok(())
}

#[test]
fn effective_tun_filters_exclusions_and_honors_device_and_families() -> Result<()> {
    let tun = effective_tun(
        br"
ipv6: true
tun:
  enable: true
  device: PrivateLink
  inet4-address: ['100.70.0.5/30']
  inet6-address: []
  route-exclude-address: ['10.0.0.0/8', 'bad', '::/129']
  inet4-route-exclude-address: ['192.168.0.0/16', '::/0', '10.0.0.0/33']
  inet6-route-exclude-address: ['fd00::/8', '0.0.0.0/0']
  dns-hijack: ['100.70.0.6:53']
dns: {enable: true}
hosts: {LOCALHOST: ['127.0.0.1']}
",
    )?;
    assert_eq!(tun.device, "PrivateLink");
    assert!(tun.ipv4_enabled && !tun.ipv6_enabled && tun.auto_route);
    assert_eq!(tun.exclusions.len(), 3);
    assert_eq!(
        tun.exclusions[0],
        (std::net::IpAddr::from([10, 0, 0, 0]), 8)
    );
    assert_eq!(
        tun.exclusions[1],
        (std::net::IpAddr::from([192, 168, 0, 0]), 16)
    );
    assert_eq!(tun.exclusions[2].0.to_string(), "fd00::");
    assert_eq!(
        tun.local_dns.map(|target| target.peer),
        Some(([100, 70, 0, 6], 53).into())
    );
    Ok(())
}

#[test]
fn local_dns_requires_a_safe_unambiguous_hijacked_peer() -> Result<()> {
    let mut base = json!({
        "tun": {"enable": true, "device": "", "dns-hijack": ["any:53"]},
        "dns": {"enable": true, "fake-ip-range": "198.18.0.1/16"},
        "hosts": {"LocalHost": "127.0.0.1"}
    });
    let inspect = |doc: &serde_json::Value| effective_tun(doc.to_string().as_bytes());
    assert_eq!(inspect(&base)?.device, "Meta");
    for (path, value) in [
        ("/dns/use-hosts", json!(false)),
        ("/dns/enable", json!(false)),
        ("/hosts/LocalHost", json!("192.0.2.1")),
        ("/hosts/LocalHost", json!(["127.0.0.1", "::1"])),
        ("/tun/enable", json!(false)),
        ("/tun/dns-hijack", json!([])),
        ("/tun/dns-hijack", json!(["any:54", "198.18.0.3:53"])),
        ("/tun/inet4-address", json!(["10.0.0.1/30"])),
    ] {
        let mut doc = base.clone();
        let (section, key) = path[1..].split_once('/').ok_or(ConfigError::InvalidYaml)?;
        doc[section][key] = value;
        assert!(inspect(&doc)?.local_dns.is_none(), "{path}");
    }
    for address in [
        "8.8.8.1/30",
        "100.128.0.1/30",
        "198.20.0.1/16",
        "10.0.0.0/30",
        "10.0.0.2/30",
        "10.0.0.3/30",
        "10.0.0.1/33",
        "invalid",
    ] {
        base["dns"]["fake-ip-range"] = json!(address);
        assert!(inspect(&base)?.local_dns.is_none(), "{address}");
    }
    for address in [
        "198.19.255.253/16",
        "10.1.2.1/30",
        "172.31.0.1/24",
        "192.168.0.1/24",
    ] {
        base["dns"]["fake-ip-range"] = json!(address);
        for rule in ["tcp://any:53", "udp://any:53", "0.0.0.0:53"] {
            base["tun"]["dns-hijack"] = json!([rule]);
            assert!(inspect(&base)?.local_dns.is_some(), "{address} {rule}");
        }
    }
    Ok(())
}

fn settings() -> RuntimeSettings {
    serde_json::from_value(json!({
        "mixed_port":7890, "primary_dns":"1.1.1.1", "additional_dns":["2001:4860:4860::8888"],
        "tun":{"enable":true,"mtu":1400,"auto_route":true,"strict_route":true}
    }))
    .unwrap()
}

#[test]
fn outbound_documents_round_trip_through_profile_yaml()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use mihomo_outbound::{OutboundNode, SudokuNode, VmessNode, to_proxies_json, to_proxies_yaml};

    let nodes = [
        OutboundNode::Vmess(Box::new(VmessNode {
            name: Some("测试 🚀".into()),
            alter_id: Some(0),
            tls: Some(false),
            alpn: Some(vec![]),
            servername: Some(String::new()),
            ..VmessNode::default()
        })),
        OutboundNode::Sudoku(Box::new(SudokuNode {
            padding_rate: Some(0.375),
            ..SudokuNode::default()
        })),
    ];
    let json = to_proxies_json(&nodes)?;
    let yaml = to_proxies_yaml(&nodes)?;
    let document = yaml::parse(yaml.as_bytes())?;
    assert_eq!(document, yaml::parse(json.as_bytes())?);
    assert_eq!(
        document["proxies"],
        json!([
            {"type":"vmess","name":"测试 🚀","alterId":0,"tls":false,"alpn":[],"servername":""},
            {"type":"sudoku","padding-rate":0.375}
        ])
    );
    Ok(())
}

#[test]
fn profiles_are_committed_by_index_and_export_is_atomic() -> Result<()> {
    let data = tempfile::tempdir()?;
    let inbox = tempfile::tempdir()?;
    let store = ProfileStore::open(data.path())?;
    let a = "a.yaml".parse().unwrap();
    let b = "b.yaml".parse().unwrap();
    let raw = b"# source comment\nrules: ['MATCH,DIRECT']\nsecret: no\n";
    let m = store.import(&b, "Work", raw)?;
    assert_eq!(m.sha256.0, <[u8; 32]>::from(Sha256::digest(raw)));
    assert_ne!(m.modified_at_unix_ms, 0);
    store.import(&a, "Personal", raw)?;
    assert_eq!(store.list()?[0].config, a);
    store.delete(&a)?;
    assert!(matches!(store.read_raw(&a), Err(ConfigError::NotFound)));
    assert_eq!(store.update_display_name(&b, "Home")?.sha256, m.sha256);
    let reopened = ProfileStore::open(data.path())?;
    assert_eq!(reopened.list()?[0].display_name, "Home");
    assert!(store.import(&b, "Broken", b"{{:").is_err());
    assert_eq!(store.read_raw(&b)?, raw);
    store.export_candidate(&b, inbox.path(), &settings(), None)?;
    let path = inbox.path().join(&b);
    let before = fs::read(&path)?;
    assert!(!yaml::parse(&before)?.contains_key("secret"));
    assert!(
        store
            .export_candidate(&b, inbox.path(), &settings(), Some(b"geox-url: {}"))
            .is_err()
    );
    assert_eq!(fs::read(&path)?, before);
    store.import(&b, "New", b"{}")?;
    store.export_candidate(&b, inbox.path(), &settings(), None)?;
    assert_ne!(fs::read(&path)?, before);
    assert_eq!(fs::read_dir(inbox.path())?.count(), 1);
    let meta = store.list()?.remove(0);
    fs::write(
        data.path()
            .join("profiles")
            .join(format!("{}.yaml", meta.sha256)),
        b"oops",
    )?;
    assert!(matches!(
        reopened.read_raw(&b),
        Err(ConfigError::CorruptStore)
    ));
    store.delete(&b)?;
    assert_eq!(store.list()?, Vec::<ProfileMetadata>::new());
    Ok(())
}

#[test]
fn parser_limits_and_duplicate_keys() {
    let controller = ControllerInjection::named_pipe().unwrap();
    for input in [
        "hosts: &a [*a, *a]".to_owned(),
        "hosts: {a: *undefined}".into(),
        "hosts: &a {b: &b {c: *a}}".into(),
        "hosts: &a {<<: *a}".into(),
        "hosts: {<<: [{a: b}, 42]}".into(),
        "hosts: {<<: 1}".into(),
        "hosts: {<<: {a: 1}, <<: {b: 2}}".into(),
        "hosts: {<<: {a: 1}, a: 2, a: 3}".into(),
        "x-key: &k a\nhosts: {a: 1, *k : 2}".into(),
        "x-key: &k '<<'\nhosts: {*k : {a: b}}".into(),
        "hosts: {a: 1, b: 2, a: 3}".into(),
        "dns: {}\ndns: {}".into(),
        "hosts: {a: one, a: two}".into(),
        "hosts: { '<<': {secret: injected} }".into(),
        "hosts: !include file".into(),
        "{}\n---\n{}".into(),
        format!("rules: {}{}", "[".repeat(64), "]".repeat(64)),
        format!(
            "hosts:\n{}",
            (1..50).fold(String::new(), |mut out, i| {
                out.push_str(&" ".repeat(i));
                out.push_str("a:\n");
                out
            })
        ),
    ] {
        assert!(
            matches!(
                compile(input.as_bytes(), &settings(), None),
                Err(ConfigError::InvalidYaml)
            ),
            "{input}"
        );
    }
    let huge = vec![b' '; MAX_CONFIG_BYTES + 1];
    assert!(matches!(
        compile(b"{}", &settings(), Some(&huge)),
        Err(ConfigError::TooLarge)
    ));
    assert!(matches!(
        compile_for_service(&huge, &controller, Policy::default()),
        Err(ConfigError::TooLarge)
    ));
}

#[test]
fn templates_expand_before_policy_and_preserve_yaml_merge_order() -> Result<()> {
    let raw = br"
x-members: &members [DIRECT, REJECT]
x-p: &p
  name: template
  type: select
  proxies: *members
  filter: '^(?!slow).*`(?<=US)west'
x-fallback: &other {type: fallback, interval: 600}
x-policy: &policy
  external-controller: injected
  secret: injected
  geo-auto-update: true
  ntp: {write-to-system: true}
  dns: {nameserver: ['https://doh.pub/dns-query#h3=true']}
<<: *policy
proxy-groups:
  - name: first
    <<: *p
  - <<: [*p, *other]
    name: second
  - <<: [*other, *p]
    name: third
rules: ['MATCH,first']
";
    let patch = b"x-tun: &tun {enable: true, dns-hijack: []}\ntun: {<<: *tun}\n";
    let candidate = compile(raw, &settings(), Some(patch))?;
    assert_eq!(candidate, compile(raw, &settings(), Some(patch))?);
    let pipe = ControllerInjection::named_pipe()?;
    let staged = compile_for_service(candidate.as_bytes(), &pipe, Policy::default())?;
    assert_eq!(
        staged,
        compile_for_service(staged.as_bytes(), &pipe, Policy::default())?
    );
    // Direct inbox submissions receive exactly the same expansion and policy.
    let direct = compile_for_service(raw, &pipe, Policy::default())?;
    for text in [&candidate, &staged, &direct] {
        for token in ["x-", "&members", "*members", "<<", "&p", "*p", "injected"] {
            assert!(!text.contains(token), "{token}");
        }
        let map = yaml::parse(text.as_bytes())?;
        assert_eq!(map["geo-auto-update"], false);
        assert_eq!(map["ntp"]["write-to-system"], false);
        let groups = &map["proxy-groups"];
        assert_eq!(groups[0]["name"], "first");
        assert_eq!(groups[0]["proxies"], json!(["DIRECT", "REJECT"]));
        assert_eq!(groups[1]["name"], "second");
        assert_eq!(groups[1]["type"], "select");
        assert_eq!(groups[1]["interval"], 600);
        assert_eq!(groups[2]["type"], "fallback");
        assert_eq!(groups[2]["filter"], "^(?!slow).*`(?<=US)west");
    }
    assert_eq!(
        yaml::parse(candidate.as_bytes())?["tun"]["dns-hijack"],
        json!(["any:53"])
    );
    Ok(())
}

#[test]
fn expanded_templates_cannot_bypass_regexes_or_path_checks() -> Result<()> {
    let pipe = ControllerInjection::named_pipe()?;
    let profile =
        b"dns: {nameserver: [1.1.1.1]}\nx-p: &p {filter: 'ok`['}\nproxy-groups: [{<<: *p}]";
    for result in [
        compile(profile, &settings(), None),
        compile(b"{}", &settings(), Some(profile)),
        compile_for_service(profile, &pipe, Policy::default()),
    ] {
        assert!(
            matches!(result, Err(ConfigError::InvalidRegex { location }) if location == "proxy-groups[0].filter[1]")
        );
    }
    for fragment in [
        "x-p: &p {type: http, url: 'https://example.org', PATH: ../a}\nproxy-providers: {p: {<<: *p}}",
        "x-evil: &evil {tls: {private-key: ../a}}\n<<: *evil",
        "x-evil: &evil {unsupported: true}\n<<: *evil",
        "x-dns: &d [system]\ndns: {nameserver: *d}",
    ] {
        assert!(
            matches!(
                compile(fragment.as_bytes(), &settings(), None),
                Err(ConfigError::Policy(_))
            ),
            "{fragment}"
        );
    }
    // Each layer has a separate YAML anchor namespace.
    assert!(matches!(
        compile(b"x-hosts: &h {}", &settings(), Some(b"hosts: *h")),
        Err(ConfigError::InvalidYaml)
    ));
    Ok(())
}

#[test]
fn alias_bombs_hit_the_expansion_budget_even_in_discarded_helpers() {
    let bomb = br"
x-a: &a [0,0,0,0,0,0,0,0,0,0]
x-b: &b [*a,*a,*a,*a,*a,*a,*a,*a,*a,*a]
x-c: &c [*b,*b,*b,*b,*b,*b,*b,*b,*b,*b]
x-d: &d [*c,*c,*c,*c,*c,*c,*c,*c,*c,*c]
x-e: &e [*d,*d,*d,*d,*d,*d,*d,*d,*d,*d]
x-f: &f [*e,*e,*e,*e,*e,*e,*e,*e,*e,*e]
x-g: &g [*f,*f,*f,*f,*f,*f,*f,*f,*f,*f]
x-h: &h [*g,*g,*g,*g,*g,*g,*g,*g,*g,*g]
x-i: [*h,*h,*h,*h,*h,*h,*h,*h,*h,*h]
dns: {nameserver: [1.1.1.1]}
";
    assert!(matches!(yaml::parse(bomb), Err(ConfigError::InvalidYaml)));
    let pipe = ControllerInjection::named_pipe().unwrap();
    assert!(matches!(
        compile_for_service(bomb, &pipe, Policy::default()),
        Err(ConfigError::InvalidYaml)
    ));
}

#[test]
fn alias_limits_cover_scalar_bytes_and_depth_at_the_destination() {
    // A small sequence of large scalars can exceed the byte cap well
    // before reaching the node cap. The merge drops every repeated key.
    let large = format!(
        "x-src: &m {{key: '{}'}}\nhosts: {{<<: [{}*m]}}",
        "a".repeat(8192),
        "*m,".repeat(1024)
    );
    assert!(matches!(
        yaml::parse(large.as_bytes()),
        Err(ConfigError::TooLarge)
    ));

    let nested =
        |count: usize, item: &str| format!("{}{item}{}", "[".repeat(count), "]".repeat(count));
    let anchor = nested(15, "0");
    let valid = format!("x-a: &a {anchor}\nhosts: {}", nested(15, "*a"));
    assert!(yaml::parse(valid.as_bytes()).is_ok());
    let too_deep = format!("x-a: &a {anchor}\nhosts: {}", nested(16, "*a"));
    assert!(matches!(
        yaml::parse(too_deep.as_bytes()),
        Err(ConfigError::InvalidYaml)
    ));
}

#[test]
fn canonical_escaping_cannot_overflow_the_output_budget() {
    let mut root = yaml::Mapping::new();
    // Quoting doubles each backslash, even though the input value fits.
    root.insert("hosts".into(), json!("\\".repeat(MAX_CONFIG_BYTES / 2)));
    assert!(matches!(yaml::emit(root), Err(ConfigError::TooLarge)));
}

#[test]
fn mandatory_policy_runs_last_and_round_trips() -> Result<()> {
    let raw = br"
mixed-port: 1
mode: direct
geo-auto-update: true
ntp: {enable: true, write-to-system: true}
dns: {enhanced-mode: fake-ip}
tun: {device: test}
proxies: [{name: '001', type: direct}]
proxy-groups: [{name: test, type: select, proxies: ['001']}]
rules: ['MATCH,test']
hosts: {example.org: 127.0.0.1}
tunnels: []
sniffer: {enable: true}
";
    let patch = br"
mode: global
dns: {enable: false}
tun: {dns-hijack: [], stack: mixed}
geo-auto-update: true
ntp: {write-to-system: true}
external-ui: x
external-ui-name: x
external-ui-url: x
external-controller: x
external-controller-tls: x
external-controller-unix: x
external-controller-pipe: x
external-controller-routing-mark: 1
external-controller-cors: {}
external-doh-server: x
secret: danger
";
    let candidate = compile(raw, &settings(), Some(patch))?;
    let map = yaml::parse(candidate.as_bytes())?;
    assert!(
        !map.keys()
            .any(|k| k.starts_with("external") || k == "secret")
    );
    assert_eq!(map["mixed-port"], 7890);
    assert_eq!(map["mode"], "rule");
    assert_eq!(
        map["tun"],
        json!({"enable":true,"auto-route":true,"strict-route":true,"mtu":1400,
        "device":"test","stack":"mips","dns-hijack":["any:53"]})
    );
    assert_eq!(
        map["dns"],
        json!({"enable":true, "ipv6":false, "enhanced-mode":"fake-ip", "nameserver":["1.1.1.1","2001:4860:4860::8888"]})
    );
    assert_eq!(map["ntp"], json!({"enable":true,"write-to-system":false}));
    assert_eq!(map["geo-auto-update"], false);
    assert_eq!(map["proxies"][0]["name"], "001");
    assert_eq!(map["find-process-mode"], "strict");
    assert_eq!(compile(raw, &settings(), Some(patch))?, candidate);
    let pipe = ControllerInjection::named_pipe()?;
    let stage = compile_for_service(candidate.as_bytes(), &pipe, Policy::default())?;
    assert_eq!(
        yaml::parse(stage.as_bytes())?["external-controller-pipe"],
        pipe.pipe_name().unwrap()
    );
    assert_eq!(
        stage,
        compile_for_service(stage.as_bytes(), &pipe, Policy::default())?
    );
    let http = ControllerInjection::loopback(NonZeroU16::new(1234).unwrap())?;
    let stage = compile_for_service(stage.as_bytes(), &http, Policy::default())?;
    let map = yaml::parse(stage.as_bytes())?;
    assert_eq!(map["external-controller"], "127.0.0.1:1234");
    assert!(!map.contains_key("external-controller-pipe"));
    assert_eq!(map["secret"].as_str().unwrap().len(), 64);
    Ok(())
}

#[test]
fn explicit_upstreams_survive_profile_layer_overrides_and_service_recompilation() -> Result<()> {
    let pipe = ControllerInjection::named_pipe()?;
    let plain = compile(b"{}", &settings(), None)?;
    assert_eq!(compile(plain.as_bytes(), &settings(), None)?, plain);
    let upstreams = json!([
        "https://doh.pub/dns-query",
        "https://dns.example/dns-query#Proxy&h3=true",
        "tls://223.5.5.5:853",
        "quic://dns.adguard.com:784",
        "tcp://1.1.1.1",
        "udp://8.8.8.8:53",
        "1.1.1.1:53",
        "9.9.9.9#DIRECT",
        "2001:db8::1",
        "[2001:db8::1]:53#DIRECT",
        "tls://[2001:db8::2]:853#Proxy"
    ]);
    let profile = json!({"dns": {"nameserver": upstreams}}).to_string();
    let candidate = compile(profile.as_bytes(), &settings(), None)?;
    assert_eq!(compile(candidate.as_bytes(), &settings(), None)?, candidate);
    let map = yaml::parse(candidate.as_bytes())?;
    assert_eq!(map["dns"]["nameserver"], upstreams);
    assert_eq!(
        map["dns"]["default-nameserver"],
        json!(["1.1.1.1", "2001:4860:4860::8888"])
    );
    let stage = compile_for_service(candidate.as_bytes(), &pipe, Policy::default())?;
    assert_eq!(yaml::parse(stage.as_bytes())?["dns"], map["dns"]);

    let patch = br"
dns:
  nameserver: ['https://dns.example/dns-query#h3=true']
  default-nameserver: ['https://1.1.1.1/dns-query', 'tls://[2001:db8::1]:853', '8.8.4.4:53']
";
    let updated = compile(profile.as_bytes(), &settings(), Some(patch))?;
    let staged = compile_for_service(updated.as_bytes(), &pipe, Policy::default())?;
    let dns = &yaml::parse(staged.as_bytes())?["dns"];
    assert_eq!(
        dns["nameserver"],
        json!(["https://dns.example/dns-query#h3=true"])
    );
    assert_eq!(
        dns["default-nameserver"],
        json!([
            "https://1.1.1.1/dns-query",
            "tls://[2001:db8::1]:853",
            "8.8.4.4:53"
        ])
    );
    Ok(())
}

#[test]
fn invalid_dns_in_any_layer_or_bootstrap_list_is_rejected() -> Result<()> {
    let pipe = ControllerInjection::named_pipe()?;
    for bad in [
        "",
        " ",
        "system",
        "system://",
        "SYSTEM://local#h3=true",
        "system#Proxy",
        "dhcp://system",
        "file:///etc/hosts",
        "http://dns.example",
        "127.0.0.1:0",
        "1.1.1.1:65536",
        "dns.example",
        "https://",
        "https:///dns-query",
        "udp://:53",
        "tcp://1.1.1.1:",
        "quic://dns.example:99999",
        "udp://a..b",
        "tls://1.1.1.1:0",
        "tcp://1.1.1.1/path",
        "https://user@dns.example",
        "https://dns.example/dns-query#",
        "1.1.1.1# ",
        " https://dns.example",
        "tls://dns.exa\tmple",
        "https://dns.example/#a\u{1f}",
        "1.1.1.1#Proxy\n",
    ] {
        for key in ["nameserver", "default-nameserver"] {
            let mut dns = json!({"nameserver":["1.1.1.1"]});
            dns[key] = json!(["9.9.9.9", bad]);
            let input = json!({"dns":dns}).to_string();
            let bytes = input.as_bytes();
            for result in [
                compile(bytes, &settings(), None),
                compile(b"{}", &settings(), Some(bytes)),
                compile_for_service(bytes, &pipe, Policy::default()),
            ] {
                assert!(
                    matches!(result, Err(ConfigError::Policy(_))),
                    "{input} {result:?}"
                );
            }
        }
    }
    assert!(matches!(
        yaml::parse(b"dns: {nameserver: ['https://dns.example/#a\x7f']}"),
        Err(ConfigError::InvalidYaml)
    ));
    for bad in [
        "[]",
        "null",
        "[42]",
        "system",
        "['https://doh.pub/dns-query']",
    ] {
        let profile = format!("dns: {{default-nameserver: {bad}}}");
        assert!(matches!(
            compile(profile.as_bytes(), &settings(), None),
            Err(ConfigError::Policy("dns.default-nameserver"))
        ));
    }
    Ok(())
}

#[test]
fn service_rechecks_raw_input() -> Result<()> {
    let pipe = ControllerInjection::named_pipe()?;
    for bad in [
        "{}",
        "dns: {nameserver: []}",
        "dns: {nameserver: [system]}",
        "dns: {nameserver: [system://]}",
    ] {
        assert!(compile_for_service(bad.as_bytes(), &pipe, Policy::default()).is_err());
    }
    let stage = compile_for_service(b"dns: {nameserver: [9.9.9.9]}\nsecret: stolen\nexternal-controller: unsafe\nntp: {write-to-system: true}\ngeo-auto-update: true", &pipe, Policy::default())?;
    let map = yaml::parse(stage.as_bytes())?;
    assert_eq!(map["tun"]["enable"], false);
    assert_eq!(map["tun"]["stack"], "mips");
    assert_eq!(map["ntp"]["write-to-system"], false);
    assert_eq!(map["geo-auto-update"], false);
    assert!(!map.contains_key("secret") && !map.contains_key("external-controller"));
    Ok(())
}

#[test]
fn shadows_fail_after_merging_at_both_trust_boundaries() -> Result<()> {
    let pipe = ControllerInjection::named_pipe()?;
    for fragment in [
        "tun: {File-Descriptor: 4}",
        "tun: {file_deſcriptor: 4}",
        "tun: {Enable: true, enable: false}",
        "tun: {ſtac\u{212a}: system}",
        "tun: {MTU: 0}",
        "tun: {DNS_Hijack: []}",
        "tun: {strict_route: true}",
        "x-opt: &opt {Auto-Route: true}\ntun: {<<: *opt}",
        "ntp: {Write-To-System: true}",
        "ntp: {write_to_ſystem: true}",
        "profile: {Store_Selected: true}",
        "profile: {store-fake-ip: false, ſtore-fake-ip: true}",
        "sniffer: {sniff: {HTTP: {Override_Destination: true}}}",
        "tunnels: [{Address: '127.0.0.1:8080'}]",
        "geo_auto_update: true",
        "Proxy_Groups: []",
        "Tun: {enable: true}",
        "proxies: [{Type: ssh, type: wireguard, private-key: value}]",
        "proxies: [{type: wireguard, private_\u{212a}ey: value}]",
        "proxies: [{type: ssh, options: {type: wireguard, private-key: path}}]",
        "proxies: [{type: direct, option: {Client_\u{212a}ey: key}}]",
        "proxies: [{type: direct, skip-cert-verify: true, Skip_Cert_Verify: false}]",
        "proxy-groups: [{type: select, Filter: ok}]",
        "proxy-groups: [{type: select, Exclude_Filter: ok}]",
        "proxy-groups: [{Exclude-Filter: 'ok`['}]",
        "proxy-groups: [{type: wireguard, private-key: path}]",
        "proxy-providers: {p: {type: inline, file_path: secret}}",
        "proxy-providers: {p: {type: inline, Payload: []}}",
        "proxy-providers: {p: {type: inline, payload: [{type: wireguard, Type: ssh}]}}",
        "proxy-providers: {p: {type: inline, override: {ca_file: path}}}",
        "proxy-providers: {p: {type: inline, Filter: ok}}",
        "rule-providers: {r: {type: inline, Behavior: classical, payload: ['DOMAIN-REGEX,[']}}",
        "rule-providers: {r: {type: inline, behavior: classical, Payload: ['DOMAIN-REGEX,[']}}",
    ]
    .into_iter()
    .map(|s| format!("dns: {{nameserver: [1.1.1.1]}}\n{s}"))
    .chain(
        [
            "Nameserver: [system]",
            "nameſerver: [system]",
            "default_nameserver: [system]",
            "Enable: false",
            "fallback-filter: {GeoIP: true}",
        ]
        .map(|s| format!("dns: {{nameserver: [1.1.1.1], {s}}}")),
    ) {
        let bytes = fragment.as_bytes();
        for result in [
            compile(bytes, &settings(), None),
            compile(b"{}", &settings(), Some(bytes)),
            compile_for_service(bytes, &pipe, Policy::default()),
        ] {
            assert!(matches!(result, Err(ConfigError::Policy(_))), "{fragment}");
        }
    }
    Ok(())
}

#[test]
fn option_checks_preserve_data_keys_and_protocol_spelling() -> Result<()> {
    let raw = br"
hosts: {My_Host: 127.0.0.1}
dns:
  nameserver: [1.1.1.1]
  nameserver-policy: {Example_COM: [9.9.9.9]}
profile: {store-selected: true, store-fake-ip: false}
sniffer: {sniff: {HTTP: {ports: [80]}}}
proxies:
  - {name: A, type: vmess, alterId: 0, skip_cert_verify: false, ws-opts: {headers: {Host: example.com, X_Test: value}}}
  - &wg {name: B, type: wireguard, private-key: inline}
proxy-providers:
  My_Group: {type: inline, payload: [*wg]}
  my-group: {type: http, url: 'https://example.org', header: {User-Agent: [agent]}}
proxy-groups: [{type: select, name: My_Group, proxies: [A, B]}]
sub-rules: {MY_Rules: ['MATCH,DIRECT']}
";
    let candidate = compile(raw, &settings(), None)?;
    let service = compile_for_service(
        candidate.as_bytes(),
        &ControllerInjection::named_pipe()?,
        Policy::default(),
    )?;
    let input = yaml::parse(raw)?;
    let result = yaml::parse(service.as_bytes())?;
    for key in [
        "hosts",
        "profile",
        "sniffer",
        "proxies",
        "proxy-providers",
        "proxy-groups",
        "sub-rules",
    ] {
        assert_eq!(result[key], input[key]);
    }
    assert_eq!(
        result["dns"]["nameserver-policy"],
        input["dns"]["nameserver-policy"]
    );
    Ok(())
}

#[test]
fn privileged_paths_are_confined() {
    let allow = Policy {
        allow_file_providers: true,
    };
    for bad in [
        r"tls: {certificate: 'C:\Windows\x'}",
        "geox-url: {mmdb: file:///etc/shadow}",
        "proxies: [{type: ssh, Private_Key: x}]",
        "proxy-providers: {bad: {type: http, url: 'file:///x'}}",
        "rule-providers: {r: {type: file, Path: providers/r.yaml}}",
    ] {
        assert!(
            compile_with_policy(b"{}", &settings(), Some(bad.as_bytes()), allow).is_err(),
            "{bad}"
        );
    }
    for path in [
        r"C:\Windows\x",
        r"\\server\share",
        "../x",
        "providers/../x",
        "providers/x:stream",
        "providers/NUL.dat",
        "providers/x. /y",
        "providers//x",
        "providers/longna~1",
        r"providers/a\b",
    ] {
        for kind in ["proxy-providers", "rule-providers"] {
            let raw = format!(
                "{kind}: {{r: {{type: http, url: 'https://example.org/r', path: '{path}'}}}}"
            );
            assert!(
                compile_with_policy(raw.as_bytes(), &settings(), None, allow).is_err(),
                "{raw}"
            );
        }
    }
    let file = b"rule-providers: {r: {type: file, path: providers/safe.yaml}}";
    assert!(compile(file, &settings(), None).is_err());
    assert!(compile_with_policy(file, &settings(), None, allow).is_ok());
}

#[test]
fn regex_uses_mihomo_delimiters_and_rule_payloads() {
    let valid = br"
proxy-groups: [{filter: '^(?=.*HK)(?!.*slow).*`(?<=US)west'}]
proxy-providers: {p: {type: inline, exclude-filter: 'test$'}}
rules: ['DOMAIN-REGEX,a{1,3},DIRECT']
sub-rules: {list: ['PROCESS-NAME-REGEX,foo.*,DIRECT']}
";
    assert!(compile(valid, &settings(), None).is_ok());
    for bad in [
        "proxy-groups: [{filter: '(foo`bar)'}]",
        "proxy-groups: [{exclude-filter: 'ok`['}]",
        "proxy-providers: {p: {type: inline, filter: '['}}",
        "proxy-providers: {p: {type: inline, exclude-filter: 'x('}}",
        "rules: ['DOMAIN-REGEX,[,DIRECT']",
        "rules: ['PROCESS-NAME-REGEX,(,DIRECT']",
        "rules: ['AND,((DOMAIN-REGEX,[),(NETWORK,TCP)),DIRECT']",
        "rules: ['SUB-RULE,(DOMAIN-REGEX,[),sub']",
        "sub-rules: {sub: ['PROCESS-PATH-REGEX,[,DIRECT']}",
    ] {
        assert!(
            matches!(
                compile(b"{}", &settings(), Some(bad.as_bytes())),
                Err(ConfigError::InvalidRegex { .. })
            ),
            "{bad}"
        );
    }
}

#[test]
fn failed_persist_cleans_up_the_temporary_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let occupied = dir.path().join("occupied.yaml");
    fs::create_dir(&occupied)?;
    fs::write(occupied.join("keep"), b"old")?;
    assert!(write_atomic(&occupied, b"new").is_err());
    assert_eq!(fs::read(occupied.join("keep"))?, b"old");
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
fn independent_profile_handles_serialize_index_commits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = ProfileStore::open(dir.path())?;
    std::thread::scope(|scope| {
        for i in 0..8 {
            let dir = dir.path();
            scope.spawn(move || {
                let store = ProfileStore::open(dir).unwrap();
                let name = format!("work-{i}.yaml").parse().unwrap();
                store.import(&name, "test", b"{}").unwrap();
                store.update_display_name(&name, "done").unwrap();
            });
        }
    });
    let list = store.list()?;
    assert_eq!(list.len(), 8);
    assert!(list.iter().all(|meta| meta.display_name == "done"));
    Ok(())
}

#[test]
fn untrusted_candidate_and_overrides_cannot_skip_checks() -> Result<()> {
    let injection = ControllerInjection::named_pipe()?;
    let call = |input: &str| {
        compile_for_service(
            format!("dns: {{nameserver: [1.1.1.1]}}\n{input}").as_bytes(),
            &injection,
            Policy::default(),
        )
    };
    assert!(matches!(
        call("proxy-groups: [{filter: 'valid`['}]"),
        Err(ConfigError::InvalidRegex { .. })
    ));
    for input in [
        "tun: {enable: 'true'}",
        "tun: {enable: true, mtu: 0}",
        "tun: {stack: unrecognized}",
        "proxy-providers: {p: {type: file, path: providers/x.yaml}}",
        "rule-providers: {r: {type: http, url: 'https://x', PATH: '../x'}}",
        "tls: {private-key: 'keys/local.key'}",
    ] {
        assert!(call(input).is_err(), "{input}");
    }
    assert!(compile(b"{}", &settings(), Some(b"dns: {nameserver: [system]}")).is_err());
    assert!(call("tun: {enable: true, stack: gVisor, dns-hijack: ['tcp://any:53']}").is_ok());
    assert!(call("tun: {enable: true, dns-hijack: ['not-an-address']}").is_err());
    let input = "external-controller-pipe: spoof\nEXTERNAL-UI: spoof\nSECRET: spoof\ntun: {enable: true}\nntp: {write-to-system: true}";
    let staged = call(input)?;
    assert!(!staged.contains("spoof"));
    let map = yaml::parse(staged.as_bytes())?;
    assert_eq!(map["dns"]["enable"], true);
    assert_eq!(map["tun"]["dns-hijack"], json!(["any:53"]));
    assert_eq!(map["ntp"]["write-to-system"], false);
    Ok(())
}

#[test]
fn sniffer_is_opt_in_and_overrides_merge_before_service_checks() -> Result<()> {
    let mut runtime = settings();
    assert!(!runtime.sniffer.enable && !runtime.sniffer.override_destination);
    assert!(runtime.sniffer.force_dns_mapping && runtime.sniffer.parse_pure_ip);
    let plain = compile(b"{}", &runtime, None)?;
    assert!(!yaml::parse(plain.as_bytes())?.contains_key("sniffer"));

    let raw = b"sniffer: {enable: true, override-destination: true, skip-domain: [local]}";
    let original = compile(raw, &runtime, None)?;
    assert_eq!(
        yaml::parse(original.as_bytes())?["sniffer"],
        yaml::parse(raw)?["sniffer"]
    );

    runtime.sniffer.enable = true;
    runtime.sniffer.parse_pure_ip = false;
    let patch = br"
sniffer:
  force-domain: ['+.example.org']
  force-dns-mapping: false
  sniff: {TLS: {ports: [9443]}}
";
    let candidate = compile(raw, &runtime, Some(patch))?;
    let pipe = ControllerInjection::named_pipe()?;
    let staged = compile_for_service(candidate.as_bytes(), &pipe, Policy::default())?;
    let expected = json!({
        "enable": true, "override-destination": false,
        "parse-pure-ip": false, "force-dns-mapping": true,
        "skip-domain": ["local"], "force-domain": ["+.example.org"],
        "sniff": {
            "HTTP": {"ports":[80,"8080-8880"]},
            "TLS": {"ports":[9443]},
            "QUIC": {"ports":[443,8443]},
        }
    });
    for text in [&candidate, &staged] {
        assert_eq!(yaml::parse(text.as_bytes())?["sniffer"], expected);
    }
    let shadow = b"sniffer: {sniff: {TLS: {override_destination: true}}}";
    assert!(matches!(
        compile(raw, &runtime, Some(shadow)),
        Err(ConfigError::Policy(_))
    ));
    Ok(())
}

#[test]
fn route_patch_matches_a_fresh_compile_and_survives_service_injection() -> Result<()> {
    use compiler::{candidate_state, with_routing_mode};
    use mihomo_contract::config::RoutingMode;
    let mut s = settings();
    let source = b"proxies: [{name: edge, type: socks5, server: 192.0.2.1, port: 1080}]";
    let compile = |settings: &RuntimeSettings| {
        compile_profile(source, ProfileMode::ExtractNodes, false, settings, None)
    };
    let initial = compile(&s)?;
    s.mode = RoutingMode::Global;
    let routed = with_routing_mode(initial.as_bytes(), s.mode)?;
    assert_eq!(routed, compile(&s)?);
    let applied = candidate_state(routed.as_bytes())?;
    assert_ne!(applied.digest, candidate_state(initial.as_bytes())?.digest);
    assert_eq!(applied.runtime.mode, s.mode);
    assert!(applied.runtime.tun_enabled);
    let (private, expected) = compiler::prepare_for_service(
        routed.as_bytes(),
        &ControllerInjection::named_pipe()?,
        Policy::default(),
    )?;
    assert_eq!(expected, applied);
    assert_eq!(
        candidate_state(private.as_bytes())?.runtime,
        applied.runtime
    );
    Ok(())
}

#[test]
fn desktop_base_puts_manual_selector_first_and_reserves_its_group_names() -> Result<()> {
    let source = r"
proxies:
  - {name: 节点选择, type: socks5, server: 192.0.2.1, port: 1080}
  - {name: 自动测速, type: socks5, server: 192.0.2.2, port: 1080}
"
    .as_bytes();
    let compiled = compile_profile(source, ProfileMode::ExtractNodes, false, &settings(), None)?;
    let map = yaml::parse(compiled.as_bytes())?;
    let groups = map["proxy-groups"].as_array().unwrap();
    let names: Vec<_> = groups.iter().map(|g| g["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["节点选择", "自动测速", "GLOBAL"]);
    assert_eq!(groups[0]["proxies"], json!(["自动测速"]));
    assert_eq!(groups[2]["proxies"], json!(["节点选择", "自动测速"]));
    assert_eq!(
        map["dns"]["nameserver"],
        json!([
            "https://1.1.1.1/dns-query#节点选择",
            "https://8.8.8.8/dns-query#节点选择"
        ])
    );
    assert_eq!(map["rule-providers"]["gfw"]["proxy"], "DIRECT");
    assert_eq!(
        map["rules"].as_array().unwrap().last().unwrap(),
        "MATCH,节点选择"
    );
    let proxies: Vec<_> = map["proxies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(proxies, vec!["节点选择-1", "自动测速-1"]);
    Ok(())
}

#[test]
fn controller_credentials_and_mixed_port_boundaries() -> Result<()> {
    let pipe = ControllerInjection::named_pipe()?;
    assert!(pipe.pipe_name().is_some());
    assert!(pipe.http_credentials().is_none());

    let port = std::num::NonZeroU16::new(9090).ok_or(ConfigError::Policy("port"))?;
    let http = ControllerInjection::loopback(port)?;
    assert!(http.pipe_name().is_none());
    let (actual_port, secret) = http
        .http_credentials()
        .ok_or(ConfigError::Policy("credentials"))?;
    assert_eq!(actual_port, port);
    assert_eq!(secret.len(), 64);
    assert!(secret.bytes().all(|b| b.is_ascii_hexdigit()));
    let staged = compile_for_service(b"dns: {nameserver: [1.1.1.1]}", &http, Policy::default())?;
    let map = yaml::parse(staged.as_bytes())?;
    assert_eq!(map["external-controller"], "127.0.0.1:9090");
    assert_eq!(map["secret"], secret);

    for (input, expected) in [
        ("mixed-port: 1", 1),
        ("mixed-port: 7890", 7890),
        ("mixed-port: 65535", 65535),
    ] {
        assert_eq!(compiler::mixed_port(input)?.get(), expected);
    }
    for invalid in [
        "{}",
        "mixed-port: 0",
        "mixed-port: 65536",
        "mixed-port: 70000",
        "mixed-port: '7890'",
    ] {
        assert!(matches!(
            compiler::mixed_port(invalid),
            Err(ConfigError::Policy("mixed-port"))
        ));
    }
    Ok(())
}

#[test]
fn policy_enforces_path_length_nested_arrays_scopes_urls_and_hosts() {
    let allow_files = Policy {
        allow_file_providers: true,
    };
    let make_path = |total: usize| format!("providers/{}.yaml", "a".repeat(total - 15));
    let provider_at = |len: usize| {
        format!(
            "dns: {{nameserver: [1.1.1.1]}}\nproxy-providers: {{p: {{type: file, path: '{}'}}}}",
            make_path(len)
        )
    };
    assert!(
        compile_with_policy(provider_at(200).as_bytes(), &settings(), None, allow_files).is_ok()
    );
    for len in [201, 202] {
        assert!(matches!(
            compile_with_policy(provider_at(len).as_bytes(), &settings(), None, allow_files),
            Err(ConfigError::Policy("provider.path"))
        ));
    }

    let array_ref = br"
proxies:
  - name: n
    type: socks5
    server: 192.0.2.1
    port: 1080
    nested:
      - ca-file: /etc/ssl/cert.pem
";
    assert!(matches!(
        compile(array_ref, &settings(), None),
        Err(ConfigError::Policy("local file reference"))
    ));

    let inline_rules = br"
rule-providers:
  r:
    type: inline
    behavior: domain
    payload: ['+.example.com']
";
    assert!(compile(inline_rules, &settings(), None).is_ok());

    let smuggled_payload = br"
proxy-groups:
  - name: g
    type: select
    payload:
      - {type: wireguard, private-key: secret}
";
    assert!(matches!(
        compile(smuggled_payload, &settings(), None),
        Err(ConfigError::Policy("private-key"))
    ));

    let bad_scheme = br"
rule-providers:
  r:
    type: http
    url: 'ftp://example.com/list.yaml'
";
    assert!(matches!(
        compile(bad_scheme, &settings(), None),
        Err(ConfigError::Policy("provider.url"))
    ));

    assert!(
        compile(
            b"dns: {nameserver: ['https://dns.google/dns-query']}",
            &settings(),
            None
        )
        .is_ok()
    );
    for bad_host in ["tls://1.2.3", "tls://12345"] {
        let input = format!("dns: {{nameserver: ['{bad_host}']}}");
        assert!(matches!(
            compile(input.as_bytes(), &settings(), None),
            Err(ConfigError::Policy("dns.nameserver"))
        ));
    }

    for key in ["tls", "geox-url"] {
        let input = format!("{key}: {{}}");
        assert!(matches!(
            compile(input.as_bytes(), &settings(), None),
            Err(ConfigError::Policy("tls/geox-url"))
        ));
    }
}

#[test]
fn diagnostics_enforces_path_limit_exact_rule_shadow_and_ntp_guard() {
    // 5 nested segments of 700 bytes each (3,500) + leaf key (596) == exact 4,096
    // (while product 3,500 * 596 >> 4,096 and each key stays under YAML's 1,024-char implicit limit).
    let seg = "a".repeat(700);
    let build = |leaf: &str, value: u8| {
        format!(
            "{seg}:\n  {seg}:\n    {seg}:\n      {seg}:\n        {seg}:\n          {leaf}: {value}\n"
        )
    };
    let exact_key = "b".repeat(596);
    let hints = override_diagnostics(
        Some(&build(&exact_key, 1)),
        Some(&build(&exact_key, 2)),
        &settings(),
    );
    assert!(!hints.truncated);
    assert_eq!(hints.shadows.len(), 1);

    for over in [597, 598] {
        let long_key = "b".repeat(over);
        let hints = override_diagnostics(
            Some(&build(&long_key, 1)),
            Some(&build(&long_key, 2)),
            &settings(),
        );
        assert!(hints.truncated);
        assert_eq!(hints.shadows, []);
    }

    let hints = override_diagnostics(
        Some("prepend-rules: ['DOMAIN,a.example,DIRECT']"),
        Some("rules: ['MATCH,DIRECT']"),
        &settings(),
    );
    assert_eq!(hints.shadows.len(), 1);
    assert_eq!(hints.shadows[0].path, vec!["prepend-rules"]);

    let hints = override_diagnostics(Some("ntp: {enable: true}"), None, &settings());
    assert_eq!(hints.errors, []);
    assert_eq!(hints.shadows, []);
}

#[test]
fn store_enforces_bounded_reads_metadata_timestamps_errors_and_exact_index_limit()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let store = ProfileStore::open(home.path())?;
    let name: ConfigName = "exact.yaml".parse()?;
    let exact_raw = format!("{{}} #{}", "x".repeat(MAX_CONFIG_BYTES - 4));
    assert_eq!(exact_raw.len(), MAX_CONFIG_BYTES);
    let meta = store.import(&name, "Exact", exact_raw.as_bytes())?;
    assert!(meta.modified_at_unix_ms > 1_000_000_000_000);
    assert_eq!(store.metadata(&name)?, Some(meta.clone()));
    assert_eq!(store.metadata(&"absent.yaml".parse()?)?, None);
    assert_eq!(store.read_raw(&name)?.len(), MAX_CONFIG_BYTES);

    let content_path = home
        .path()
        .join("profiles")
        .join(format!("{}.yaml", meta.sha256));
    for extra in [1, 2] {
        let mut oversized = vec![b'x'; MAX_CONFIG_BYTES + extra];
        oversized[0] = b'#';
        fs::write(&content_path, &oversized)?;
        assert!(matches!(store.read_raw(&name), Err(ConfigError::TooLarge)));
    }

    let cap_home = tempfile::tempdir()?;
    let cap_store = ProfileStore::open(cap_home.path())?;
    let cap_name: ConfigName = "cap.yaml".parse()?;
    cap_store.import(&cap_name, "Cap", b"{}")?;
    let index_path = cap_home.path().join("profiles/index.json");
    let base_len = fs::read(&index_path)?.len();
    let pad = MAX_CONFIG_BYTES - base_len;
    cap_store.update_display_name(&cap_name, &format!("Cap{}", "a".repeat(pad)))?;
    let exact_bytes = fs::read(&index_path)?;
    let exact_meta = cap_store.metadata(&cap_name)?;
    assert_eq!(exact_bytes.len(), MAX_CONFIG_BYTES);
    assert!(matches!(
        cap_store.update_display_name(&cap_name, &format!("Cap{}", "a".repeat(pad + 1))),
        Err(ConfigError::IndexCapacity)
    ));
    assert_eq!(fs::read(&index_path)?, exact_bytes);
    assert_eq!(cap_store.metadata(&cap_name)?, exact_meta);

    let bad_home = tempfile::tempdir()?;
    fs::create_dir_all(bad_home.path().join("profiles/index.json"))?;
    let bad_store = ProfileStore::open(bad_home.path())?;
    assert!(matches!(bad_store.list(), Err(ConfigError::Io(_))));
    Ok(())
}

#[test]
fn yaml_enforces_exact_budgets_depths_anchored_keys_and_output_limits() -> Result<()> {
    let exact_input = format!("{{}} #{}", "a".repeat(MAX_CONFIG_BYTES - 4));
    assert_eq!(exact_input.len(), MAX_CONFIG_BYTES);
    assert!(yaml::parse(exact_input.as_bytes()).is_ok());

    // Exact Budget::node limit: key "a" (1) + value scalar (X) + anchor reserve (X)
    // + key "b" (1) + alias reserve (X) == MAX_CONFIG_BYTES (8_388_608).
    let x = (MAX_CONFIG_BYTES - 2) / 3;
    assert_eq!(2 + 3 * x, MAX_CONFIG_BYTES);
    let exact_nodes = format!("a: &s {}\nb: *s\n", "a".repeat(x));
    assert!(yaml::parse(exact_nodes.as_bytes()).is_ok());
    let over_nodes = format!("a: &s {}\nb: *s\n", "a".repeat(x + 1));
    assert!(matches!(
        yaml::parse(over_nodes.as_bytes()),
        Err(ConfigError::TooLarge)
    ));

    let anchored_keys = b"a:\n  &k host: 1\nb:\n  *k : 2\n";
    let map = yaml::parse(anchored_keys)?;
    assert_eq!(map["a"]["host"], 1);
    assert_eq!(map["b"]["host"], 2);

    // Build a 2-level anchored object and reference it at exact DEPTH (32) vs DEPTH + 1 (33),
    // both as a normal value and via YAML `<<` merge.
    let nested_doc = |levels: usize, via_merge: bool| {
        let mut s = String::from("anchor: &a\n  x:\n    y: 1\n");
        for i in 0..levels {
            let indent = "  ".repeat(i);
            s.push_str(&indent);
            s.push('k');
            s.push_str(&i.to_string());
            s.push_str(":\n");
        }
        let indent = "  ".repeat(levels);
        s.push_str(&indent);
        s.push_str(if via_merge { "<<: *a\n" } else { "m: *a\n" });
        s
    };
    // Root is depth 1; `levels` keys put the final mapping at depth `levels + 1`,
    // `m`/`<<` passes `depth + 1` = `levels + 2` into reserve_tree, and `y` is +2 deeper.
    // So `levels = 28` => max depth 32 (ok), `levels = 29` => max depth 33 (Err).
    assert!(yaml::parse(nested_doc(28, false).as_bytes()).is_ok());
    assert!(matches!(
        yaml::parse(nested_doc(29, false).as_bytes()),
        Err(ConfigError::InvalidYaml)
    ));
    assert!(yaml::parse(nested_doc(28, true).as_bytes()).is_ok());
    assert!(matches!(
        yaml::parse(nested_doc(29, true).as_bytes()),
        Err(ConfigError::InvalidYaml)
    ));

    let empty_out = yaml::emit(yaml::parse(b"a: ''")?)?;
    let payload_len = MAX_CONFIG_BYTES - empty_out.len();
    let mut exact_map = yaml::Mapping::new();
    exact_map.insert("a".into(), json!("a".repeat(payload_len)));
    let emitted = yaml::emit(exact_map)?;
    assert_eq!(emitted.len(), MAX_CONFIG_BYTES);
    for extra in [1, 2] {
        let mut over_map = yaml::Mapping::new();
        over_map.insert("a".into(), json!("a".repeat(payload_len + extra)));
        assert!(matches!(yaml::emit(over_map), Err(ConfigError::TooLarge)));
    }
    Ok(())
}

const TEXTUAL_SCALAR_TEMPLATE: &[u8] = b"x-id: &sid 48e5
x-dual: &dual 4430
x-base: &base
  type: vless
  server: edge.example
  port: *dual
  tls: true
  udp: false
  reality-opts:
    public-key: pubkey
    short-id: *sid
    support-x25519mlkem768: true
proxies:
  - <<: *base
    name: 101
    uuid: 12e3
    xhttp-opts:
      headers:
        X-Ver: 1.00
      download-settings:
        port: *dual
        reality-opts:
          public-key: pubkey
          short-id: *dual
  - name: 102
    type: trojan
    server: edge.example
    port: 443
    password: 12e3
    dialer-proxy: 101
    alpn: [h2, 1.1]
  - name: 103
    type: sudoku
    server: edge.example
    port: 443
    padding-rate: 0.375
proxy-providers:
  inline-set:
    type: inline
    filter: 101
    payload:
      - name: 201
        type: vless
        server: edge.example
        port: 443
        uuid: 00001234
        reality-opts:
          public-key: pubkey
          short-id: *sid
proxy-groups:
  - name: 999
    type: select
    filter: 12e3
    proxies: [101, 102, 103]
    use: [inline-set]
rules:
  - MATCH,999
";

#[test]
fn yaml_preserves_reality_short_ids_and_dual_use_anchors() -> Result<()> {
    let matrix = b"proxies:
  - {name: p0, type: vless, server: a.example, port: 443, uuid: 48e5, reality-opts: {public-key: pk, short-id: 48e5}}
  - {name: p1, type: vless, server: a.example, port: 443, uuid: 12345678, reality-opts: {public-key: pk, short-id: 48E5}}
  - {name: p2, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk, short-id: 0e12}}
  - {name: p3, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk, short-id: 12e34}}
  - {name: p4, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk, short-id: 12345678}}
  - {name: p5, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk, short-id: 01234567}}
  - {name: p6, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk, short-id: 00000000}}
  - {name: p7, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk, short-id: deadbeef}}
  - {name: p8, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk, short-id: '48e5'}}
  - {name: p9, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk, short-id: ''}}
  - {name: p10, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk, short-id: null}}
  - {name: p11, type: vless, server: a.example, port: 443, uuid: u, reality-opts: {public-key: pk}}
";
    let parsed = yaml::parse(matrix)?;
    let proxies = parsed["proxies"]
        .as_array()
        .ok_or(ConfigError::InvalidYaml)?;
    let expected = [
        json!("48e5"),
        json!("48E5"),
        json!("0e12"),
        json!("12e34"),
        json!("12345678"),
        json!("01234567"),
        json!("00000000"),
        json!("deadbeef"),
        json!("48e5"),
        json!(""),
        serde_json::Value::Null,
    ];
    for (idx, exp) in expected.iter().enumerate() {
        assert_eq!(proxies[idx]["reality-opts"]["short-id"], *exp);
    }
    assert!(proxies[11]["reality-opts"].get("short-id").is_none());
    assert_eq!(proxies[0]["uuid"], json!("48e5"));
    assert_eq!(proxies[1]["uuid"], json!("12345678"));
    assert_eq!(proxies[0]["port"], json!(443));

    // Verify numeric anchor still cannot be used as a YAML mapping key.
    assert!(matches!(
        yaml::parse(b"x: &n 123\nmap:\n  *n: 1\n"),
        Err(ConfigError::InvalidYaml)
    ));

    let doc = yaml::parse(TEXTUAL_SCALAR_TEMPLATE)?;
    let p = doc["proxies"].as_array().ok_or(ConfigError::InvalidYaml)?;
    assert_eq!(p[0]["name"], json!("101"));
    assert_eq!(p[0]["port"], json!(4430));
    assert_eq!(p[0]["tls"], json!(true));
    assert_eq!(p[0]["udp"], json!(false));
    assert_eq!(p[0]["uuid"], json!("12e3"));
    assert_eq!(p[0]["reality-opts"]["short-id"], json!("48e5"));
    assert_eq!(p[0]["reality-opts"]["support-x25519mlkem768"], json!(true));
    assert_eq!(p[0]["xhttp-opts"]["headers"]["X-Ver"], json!("1.00"));
    assert_eq!(p[0]["xhttp-opts"]["download-settings"]["port"], json!(4430));
    assert_eq!(
        p[0]["xhttp-opts"]["download-settings"]["reality-opts"]["short-id"],
        json!("4430")
    );
    assert_eq!(p[1]["name"], json!("102"));
    assert_eq!(p[1]["password"], json!("12e3"));
    assert_eq!(p[1]["dialer-proxy"], json!("101"));
    assert_eq!(p[1]["alpn"], json!(["h2", "1.1"]));
    assert_eq!(p[2]["padding-rate"], json!(0.375));
    assert_eq!(doc["proxy-providers"]["inline-set"]["filter"], json!("101"));
    assert_eq!(
        doc["proxy-providers"]["inline-set"]["payload"][0]["reality-opts"]["short-id"],
        json!("48e5")
    );
    assert_eq!(doc["proxy-groups"][0]["name"], json!("999"));
    assert_eq!(doc["proxy-groups"][0]["filter"], json!("12e3"));
    assert_eq!(
        doc["proxy-groups"][0]["proxies"],
        json!(["101", "102", "103"])
    );
    Ok(())
}

#[test]
fn yaml_textual_scalars_survive_golden_overrides_and_service_recompile() -> Result<()> {
    use compiler::{prepare_for_service, with_routing_mode};
    use mihomo_contract::config::RoutingMode;

    let pipe = ControllerInjection::named_pipe()?;
    for mode in [ProfileMode::Preserve, ProfileMode::ExtractNodes] {
        let compiled = compile_profile_layered(
            TEXTUAL_SCALAR_TEMPLATE,
            mode,
            false,
            &settings(),
            Overrides {
                global: Some(b"dns:\n  enable: true\n"),
                profile: None,
            },
        )?;
        let patched = with_routing_mode(compiled.as_bytes(), RoutingMode::Global)?;
        let (service_yaml, _) = prepare_for_service(patched.as_bytes(), &pipe, Policy::default())?;
        assert!(service_yaml.contains("48e5"));
        assert!(!service_yaml.contains("4800000"));
        let final_doc = yaml::parse(service_yaml.as_bytes())?;
        let final_proxies = final_doc["proxies"]
            .as_array()
            .ok_or(ConfigError::InvalidYaml)?;
        assert_eq!(final_proxies[0]["name"], json!("101"));
        assert_eq!(final_proxies[0]["port"], json!(4430));
        assert_eq!(final_proxies[0]["reality-opts"]["short-id"], json!("48e5"));
        assert_eq!(
            final_proxies[0]["xhttp-opts"]["download-settings"]["reality-opts"]["short-id"],
            json!("4430")
        );
        assert_eq!(final_proxies[1]["password"], json!("12e3"));
        assert_eq!(final_proxies[1]["dialer-proxy"], json!("101"));
    }

    let override_with_short_id = b"proxies:
  - name: 777
    type: vless
    server: edge.example
    port: 443
    uuid: 48e5
    reality-opts:
      public-key: pubkey
      short-id: 0e12
";
    let compiled_ov = compile_profile_layered(
        b"rules:\n  - MATCH,DIRECT\n",
        ProfileMode::Preserve,
        false,
        &settings(),
        Overrides {
            global: None,
            profile: Some(override_with_short_id),
        },
    )?;
    let ov_doc = yaml::parse(compiled_ov.as_bytes())?;
    assert_eq!(ov_doc["proxies"][0]["name"], json!("777"));
    assert_eq!(
        ov_doc["proxies"][0]["reality-opts"]["short-id"],
        json!("0e12")
    );
    Ok(())
}
