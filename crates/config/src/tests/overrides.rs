use super::*;
use crate::diagnostics::{Layer, Owner, Problem, RulePosition, Shadow};
use mihomo_contract::config::RoutingMode;
use serde_json::Value;

fn compile_layers(raw: &[u8], global: &str, profile: &str) -> Result<String> {
    compile_profile_layered(
        raw,
        ProfileMode::Preserve,
        false,
        &settings(),
        Overrides {
            global: Some(global.as_bytes()),
            profile: Some(profile.as_bytes()),
        },
    )
}

#[test]
fn pipeline_preserves_order_and_finishes_with_runtime_and_service_policy() -> Result<()> {
    let raw = b"hosts: {a: base, b: base}\nrules: ['DOMAIN,base,DIRECT','MATCH,DIRECT']";
    let global = "hosts: {a: global, c: global}
mixed-port: 42
prepend-rules: ['DOMAIN,g1,DIRECT','DOMAIN,g2,DIRECT']
append-rules: ['DOMAIN,g3,DIRECT']";
    let local = "hosts: {a: local}
mixed-port: 43
geo-auto-update: true
ntp: {write-to-system: true}
external-controller: public
prepend-rules: ['DOMAIN,p1,DIRECT']
append-rules: ['DOMAIN,p2,DIRECT','DOMAIN,p3,DIRECT']";
    let candidate = compile_layers(raw, global, local)?;
    let parsed = parse_mapping(candidate.as_bytes())?;
    assert_eq!(
        parsed["hosts"],
        json!({"a":"local","b":"base","c":"global"})
    );
    assert_eq!(parsed["mixed-port"], 7890);
    assert_eq!(parsed["geo-auto-update"], false);
    assert_eq!(parsed["ntp"]["write-to-system"], false);
    assert_eq!(
        parsed["rules"],
        json!([
            "DOMAIN,p1,DIRECT",
            "DOMAIN,g1,DIRECT",
            "DOMAIN,g2,DIRECT",
            "DOMAIN,base,DIRECT",
            "DOMAIN,g3,DIRECT",
            "DOMAIN,p2,DIRECT",
            "DOMAIN,p3,DIRECT",
            "MATCH,DIRECT"
        ])
    );
    for key in ["external-controller", "prepend-rules", "append-rules"] {
        assert!(!parsed.contains_key(key));
    }
    let controller = ControllerInjection::named_pipe()?;
    let (active, applied) =
        compiler::prepare_for_service(candidate.as_bytes(), &controller, Policy::default())?;
    assert_eq!(applied.digest, digest(candidate.as_bytes()));
    let output = parse_mapping(active.as_bytes())?;
    assert_eq!(
        output["external-controller-pipe"].as_str(),
        controller.pipe_name()
    );
    assert_eq!(output["rules"], parsed["rules"]);
    Ok(())
}

#[test]
fn direct_replacement_precedes_insertions_regardless_of_key_order() -> Result<()> {
    let global = "append-rules: [after]\nrules: [global,'MATCH,G']\nprepend-rules: [before]";
    let local = "prepend-rules: [first]\nappend-rules: [last]\nrules: [local,'MATCH,L']";
    for (patch, expected) in [
        ("{}", json!(["before", "global", "after", "MATCH,G"])),
        (local, json!(["first", "local", "last", "MATCH,L"])),
        ("rules: []", json!([])),
        ("rules: []\nappend-rules: [a,a]", json!(["a", "a"])),
    ] {
        let candidate = compile_layers(b"rules: [base]", global, patch)?;
        assert_eq!(parse_mapping(candidate.as_bytes())?["rules"], expected);
    }
    let empty = compile_layers(b"{}", "prepend-rules: []", "append-rules: []")?;
    assert!(!parse_mapping(empty.as_bytes())?.contains_key("rules"));
    Ok(())
}

#[test]
fn only_the_last_well_formed_match_is_reserved() -> Result<()> {
    for (last, terminal) in [
        ("MATCH,DIRECT", true),
        ("  mATCh \t, x  ", true),
        ("MATCH,节点选择", true),
        ("MATCH", false),
        ("MATCH,  ", false),
        ("MATCH,,", false),
        ("MATCHED,x", false),
        ("\u{a0}MATCH,x", false),
        ("FINAL,x", false),
    ] {
        let base = json!({"rules":["MATCH,earlier",last]}).to_string();
        let yaml = compile_layers(base.as_bytes(), "append-rules: [g]", "append-rules: [p]")?;
        let rules = parse_mapping(yaml.as_bytes())?;
        let expected = if terminal {
            json!(["MATCH,earlier", "g", "p", last])
        } else {
            json!(["MATCH,earlier", last, "g", "p"])
        };
        assert_eq!(rules["rules"], expected);
    }
    Ok(())
}

#[test]
fn both_generated_bases_accept_both_layers() -> Result<()> {
    let raw = b"proxies: [{name: node, type: socks5, server: 192.0.2.1, port: 1080}]";
    for (mode, last) in [
        (ProfileMode::ExtractNodes, "MATCH,节点选择"),
        (ProfileMode::Preserve, "MATCH,Proxy"),
    ] {
        let candidate = compile_profile_layered(
            raw,
            mode,
            true,
            &settings(),
            Overrides {
                global: Some(b"prepend-rules: [first]"),
                profile: Some(b"append-rules: [last]"),
            },
        )?;
        let root = parse_mapping(candidate.as_bytes())?;
        let rules = root["rules"].as_array().ok_or(ConfigError::InvalidYaml)?;
        assert_eq!(rules[0], "first");
        assert_eq!(rules[rules.len() - 2..], [json!("last"), json!(last)]);
    }
    Ok(())
}

#[test]
fn rule_errors_are_typed_redacted_and_cannot_reach_service() -> Result<()> {
    let pipe = ControllerInjection::named_pipe()?;
    for kind in ["append-rules", "prepend-rules"] {
        for (value, expected) in [
            ("private", None),
            ("null", None),
            ("[private, 42]", Some(1)),
            ("[{}]", Some(0)),
            ("['  ']", Some(0)),
        ] {
            let text = format!("{kind}: {value}");
            for error in [
                compile_layers(b"{}", &text, "rules: []"),
                compile_layers(b"{}", "{}", &text),
            ] {
                assert!(
                    matches!(error, Err(ConfigError::InvalidDirective {kind: k, index}) if k == kind && index == expected)
                );
                assert!(!format!("{error:?}").contains("private"));
            }
        }
        let raw = format!("{kind}: []\ndns: {{nameserver: [1.1.1.1]}}");
        assert!(matches!(
            compile_for_service(raw.as_bytes(), &pipe, Policy::default()),
            Err(ConfigError::Policy("unmaterialized rule directive"))
        ));
        let bad_regex = format!("{kind}: ['DOMAIN-REGEX,[,DIRECT']");
        assert!(matches!(
            compile_layers(b"{}", "{}", &bad_regex),
            Err(ConfigError::InvalidRegex { .. })
        ));
    }
    assert!(matches!(
        compile_layers(b"rules: false", "{}", "append-rules: [x]"),
        Err(ConfigError::Policy("rules"))
    ));
    Ok(())
}

#[test]
fn shared_input_expansion_node_and_output_limits() {
    let comment = format!("{{}} #{}", "x".repeat(MAX_CONFIG_BYTES / 3));
    assert!(matches!(
        compile_layers(comment.as_bytes(), &comment, &comment),
        Err(ConfigError::TooLarge)
    ));
    let aliases = format!(
        "x-item: &x '{}'\nappend-rules: [{}*x]",
        "a".repeat(8192),
        "*x,".repeat(360)
    );
    assert!(matches!(
        compile_layers(
            aliases.replace("append-rules", "x-list").as_bytes(),
            &aliases,
            &aliases
        ),
        Err(ConfigError::TooLarge)
    ));
    let nodes = format!("prepend-rules: [{}a]", "a,".repeat(70_000));
    assert!(matches!(
        compile_layers(
            b"{}",
            &nodes,
            &format!("append-rules: [{}a]", "a,".repeat(135_000))
        ),
        Err(ConfigError::InvalidYaml)
    ));
    let escaped = format!("append-rules: ['{}']", "\\".repeat(MAX_CONFIG_BYTES / 2));
    assert!(matches!(
        compile_layers(b"{}", "{}", &escaped),
        Err(ConfigError::TooLarge)
    ));
}

fn shadow(layer: Layer, segments: &[&str], immediate: Owner, final_owner: Owner) -> Shadow {
    Shadow {
        layer,
        path: segments.iter().map(|s| (*s).to_owned()).collect(),
        immediate,
        final_owner,
    }
}

#[test]
fn diagnostics_trace_dotted_paths_and_immediate_and_final_owners() {
    let global = "hosts: {a.b: old}
mixed-port: 80
secret: credential
geo-auto-update: true
ntp: {write-to-system: true}
dns: {nameserver: [1.1.1.1], default-nameserver: [8.8.8.8]}";
    let local = "hosts: {a.b: new}
mixed-port: 81
secret: other
external-controller-pipe: pipe";
    let hints = override_diagnostics(Some(global), Some(local), &settings());
    assert_eq!(
        hints.shadows,
        [
            shadow(
                Layer::Global,
                &["hosts", "a.b"],
                Owner::Profile,
                Owner::Profile
            ),
            shadow(
                Layer::Global,
                &["mixed-port"],
                Owner::Profile,
                Owner::Runtime
            ),
            shadow(Layer::Global, &["secret"], Owner::Profile, Owner::Policy),
            shadow(
                Layer::Profile,
                &["mixed-port"],
                Owner::Runtime,
                Owner::Runtime
            ),
            shadow(Layer::Profile, &["secret"], Owner::Policy, Owner::Policy),
            shadow(
                Layer::Global,
                &["geo-auto-update"],
                Owner::Policy,
                Owner::Policy
            ),
            shadow(
                Layer::Global,
                &["ntp", "write-to-system"],
                Owner::Policy,
                Owner::Policy
            ),
            shadow(
                Layer::Profile,
                &["external-controller-pipe"],
                Owner::Policy,
                Owner::Policy
            ),
        ]
    );
    assert_eq!(
        hints,
        override_diagnostics(Some(global), Some(local), &settings())
    );
    assert!(!format!("{hints:?}").contains("credential"));
}

#[test]
fn diagnostics_match_runtime_ownership_for_every_mtu_and_sniffer_setting() {
    let text = "mixed-port: 80
mode: direct
log-level: debug
find-process-mode: always
allow-lan: true
ipv6: true
tun: {enable: false, stack: system, auto-route: false, strict-route: false, mtu: 1234}
dns: {enable: false, ipv6: true, nameserver: [1.1.1.1]}
sniffer:
  enable: false
  override-destination: true
  force-dns-mapping: false
  parse-pure-ip: false
  sniff: {h.TTp: {ports: [80], override-destination: true}}";
    let mut runtime = settings();
    for mtu in [None, NonZeroU16::new(1400)] {
        for enable in [false, true] {
            runtime.tun.mtu = mtu;
            runtime.sniffer.enable = enable;
            let hints = override_diagnostics(Some(text), None, &runtime);
            let mut expected = vec![
                vec!["mixed-port"],
                vec!["mode"],
                vec!["log-level"],
                vec!["find-process-mode"],
                vec!["allow-lan"],
                vec!["ipv6"],
                vec!["tun", "enable"],
                vec!["tun", "stack"],
                vec!["tun", "auto-route"],
                vec!["tun", "strict-route"],
                vec!["dns", "enable"],
                vec!["dns", "ipv6"],
            ];
            if mtu.is_some() {
                expected.push(vec!["tun", "mtu"]);
            }
            if enable {
                for key in [
                    "enable",
                    "override-destination",
                    "force-dns-mapping",
                    "parse-pure-ip",
                ] {
                    expected.push(vec!["sniffer", key]);
                }
                expected.push(vec!["sniffer", "sniff", "h.TTp", "override-destination"]);
            }
            assert_eq!(hints.shadows.len(), expected.len());
            for path in expected {
                assert!(hints.shadows.contains(&shadow(
                    Layer::Global,
                    &path,
                    Owner::Runtime,
                    Owner::Runtime
                )));
            }
        }
    }
}

#[test]
fn rule_warnings_track_original_positions_after_replacement() {
    let global = "rules: ['MATCH,x',old]\nprepend-rules: [p]\nappend-rules: [a]";
    let local =
        "rules: ['match,x',item,'MATCH,y']\nprepend-rules: ['MATCH,z']\nappend-rules: [end]";
    let mut runtime = settings();
    for mode in [RoutingMode::Rule, RoutingMode::Global, RoutingMode::Direct] {
        runtime.mode = mode;
        let hints = override_diagnostics(Some(global), Some(local), &runtime);
        assert_eq!(
            hints.rules_bypassed,
            (mode != RoutingMode::Rule).then_some(mode)
        );
        assert_eq!(
            hints.nonterminal_matches,
            [
                RulePosition {
                    layer: Layer::Profile,
                    key: "prepend-rules",
                    index: 0
                },
                RulePosition {
                    layer: Layer::Profile,
                    key: "rules",
                    index: 0
                },
            ]
        );
        for key in ["rules", "prepend-rules", "append-rules"] {
            assert!(hints.shadows.contains(&shadow(
                Layer::Global,
                &[key],
                Owner::Profile,
                Owner::Profile
            )));
        }
        assert_eq!(hints.shadows.len(), 3);
    }
}

#[test]
fn invalid_drafts_report_only_layer_and_sanitized_errors() {
    let hints = override_diagnostics(
        Some("private: ["),
        Some("append-rules: [private, false]"),
        &settings(),
    );
    assert_eq!(
        hints.errors,
        [
            (Layer::Global, Problem::InvalidYaml),
            (
                Layer::Profile,
                Problem::InvalidDirective {
                    kind: "append-rules",
                    index: Some(1)
                }
            ),
        ]
    );
    assert!(!format!("{hints:?}").contains("private"));
    assert_eq!(
        override_diagnostics(None, Some("rules: [false]"), &settings()).errors,
        [(Layer::Profile, Problem::InvalidRules)]
    );
    let many = format!("rules: [{}'MATCH,x']", "'MATCH,x',".repeat(500));
    let clipped = override_diagnostics(None, Some(&many), &settings());
    assert!(clipped.truncated);
    assert_eq!(clipped.nonterminal_matches.len(), 256);
}

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn legacy_index_round_trips_without_leaking_or_orphaning_override_text() -> TestResult {
    let home = tempfile::tempdir()?;
    let store = ProfileStore::open(home.path())?;
    let name = "work.yaml".parse()?;
    let bytes = b"rules: ['MATCH,DIRECT']";
    let meta = store.import(&name, "Work", bytes)?;
    let dir = home.path().join("profiles");
    let index = dir.join("index.json");
    let mut legacy: Value = serde_json::from_slice(&fs::read(&index)?)?;
    let fields = legacy["work.yaml"]
        .as_object_mut()
        .ok_or("missing metadata")?;
    assert!(!fields.contains_key("override_yaml"));
    fields.remove("mode");
    fields.remove("proxy_fragment");
    fs::write(&index, serde_json::to_vec(&legacy)?)?;
    let (before, text) = store.profile_override(&name)?;
    assert_eq!(before.metadata, meta);
    assert_eq!(text, None);
    let local = "append-rules: ['DOMAIN,private,DIRECT']\n";
    let save =
        |text, expected| store.set_profile_override(&name, text, expected, &settings(), None);
    let (after, compiled) = save(Some(local), Some(&before))?;
    assert_eq!(after.metadata.sha256, meta.sha256);
    assert!(after.metadata.modified_at_unix_ms > meta.modified_at_unix_ms);
    assert_eq!(after.override_sha256, Some(digest(local.as_bytes())));
    assert_eq!(
        store.list_profile_revisions()?,
        std::slice::from_ref(&after)
    );
    assert_eq!(save(Some(local), Some(&after))?.0, after);
    let reopened = ProfileStore::open(home.path())?;
    assert_eq!(
        reopened.profile_override(&name)?,
        (after.clone(), Some(local.to_owned()))
    );
    assert!(!serde_json::to_string(&reopened.list()?)?.contains("private"));
    assert!(!serde_json::to_string(&after)?.contains("private"));
    assert_eq!(reopened.read_raw(&name)?, bytes);
    let inbox = tempfile::tempdir()?;
    reopened.export_candidate(&name, inbox.path(), &settings(), None)?;
    assert_eq!(digest(&fs::read(inbox.path().join(&name))?), compiled);
    let saved = fs::read(&index)?;
    assert!(matches!(
        save(None, Some(&before)),
        Err(ConfigError::StaleRevision)
    ));
    assert!(matches!(
        save(Some("append-rules: 3"), Some(&after)),
        Err(ConfigError::InvalidDirective { .. })
    ));
    assert_eq!(fs::read(&index)?, saved);
    let (cleared, _) = save(None, Some(&after))?;
    assert_eq!(cleared.override_sha256, None);
    assert!(!fs::read_to_string(&index)?.contains("override_yaml"));
    save(Some(local), None)?;
    store.update_display_name(&name, "new")?;
    store.update_mode(&name, ProfileMode::Preserve)?;
    store.update_details(&name, "title", ProfileMode::Preserve)?;
    store.import(&name, "Replaced", b"{}")?;
    assert_eq!(store.profile_override(&name)?.1.as_deref(), Some(local));
    store.delete(&name)?;
    assert_eq!(fs::read_to_string(&index)?, "{}");
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    store.import(&name, "fresh", bytes)?;
    assert_eq!(store.profile_override(&name)?.1, None);
    Ok(())
}

#[test]
fn index_capacity_is_distinct_from_yaml_limit_and_fails_atomically() -> TestResult {
    let home = tempfile::tempdir()?;
    let store = ProfileStore::open(home.path())?;
    let name = "test.yaml".parse()?;
    store.import(&name, "Test", b"{}")?;
    let file = home.path().join("profiles/index.json");
    let before = fs::read(&file)?;
    let text = format!("{{}} #{}", "\\".repeat(MAX_CONFIG_BYTES / 2));
    assert!(matches!(
        store.set_profile_override(&name, Some(&text), None, &settings(), None),
        Err(ConfigError::IndexCapacity)
    ));
    assert_eq!(fs::read(&file)?, before);
    let replaced = b"hosts: {}";
    assert!(matches!(
        store.import(&name, &text, replaced),
        Err(ConfigError::IndexCapacity)
    ));
    assert!(
        !home
            .path()
            .join("profiles")
            .join(format!("{}.yaml", digest(replaced)))
            .exists()
    );
    assert_eq!(fs::read(&file)?, before);
    Ok(())
}
