//! Host-side checks of the contract and the documents used by the VM suite.
//! Kernel acceptance, build profile and forwarding require a guest.
mod edges;
mod fixtures;
mod inventory;
mod layer2;
mod subscriptions;

use super::TestResult;
use mihomo_outbound::{
    AnytlsNode, BasicOption, HttpNode, OutboundNode, SnellNode, SnellObfsOptions,
    SnellSimpleObfsOptions, VmessNode, WireGuardReserved, WsOptions, to_json, to_proxies_json,
    to_proxies_yaml,
};
use serde_json::value::RawValue;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn verify(nodes: &[OutboundNode], expected: &str) -> TestResult {
    let json = to_proxies_json(nodes)?;
    let yaml = to_proxies_yaml(nodes)?;
    assert_eq!(json, format!(r#"{{"proxies":{expected}}}"#));
    assert_eq!(yaml, format!("proxies: {expected}\n"));
    let document: BTreeMap<&str, &RawValue> = serde_json::from_str(&json)?;
    assert_eq!(document.len(), 1);
    let entries: Vec<&RawValue> = serde_json::from_str(document["proxies"].get())?;
    let flow: Vec<&RawValue> =
        serde_json::from_str(yaml.strip_prefix("proxies: ").ok_or("missing key")?)?;
    assert_eq!(nodes.len(), entries.len());
    assert_eq!(nodes.len(), flow.len());
    for ((node, entry), item) in nodes.iter().zip(entries).zip(flow) {
        let single = to_json(node)?;
        assert_eq!(single, entry.get());
        assert_eq!(single, item.get());
        inventory::verify(&single)?;
    }
    Ok(())
}

#[test]
fn contract_fixtures_match_both_wire_formats() -> TestResult {
    let mut labels = BTreeSet::new();
    for &(id, make) in fixtures::EXAMPLES.iter().chain(fixtures::ADDITIONAL) {
        assert!(labels.insert(id));
        let (nodes, expected) = make();
        verify(&nodes, expected).map_err(|e| format!("{id} - {e}"))?;
    }
    assert_eq!(labels.len(), 89);
    Ok(())
}

#[test]
fn all_protocol_examples_together_and_empty_batch() -> TestResult {
    let mut batch = Vec::new();
    let mut expected = Vec::new();
    for &(id, make) in fixtures::EXAMPLES {
        let (nodes, json) = make();
        assert_eq!(nodes.len(), 1);
        let inner = json
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or("array")?;
        let fields: BTreeMap<&str, &RawValue> = serde_json::from_str(inner)?;
        let kind: &str = serde_json::from_str(fields["type"].get())?;
        assert_eq!(id, format!("example:{kind}"));
        expected.push(inner);
        batch.extend(nodes);
    }
    assert_eq!(batch.len(), 29);
    verify(&batch, &format!("[{}]", expected.join(",")))?;
    verify(&[], "[]")
}

fn simple_modes() -> Vec<OutboundNode> {
    ["", "http", "tls"]
        .into_iter()
        .enumerate()
        .map(|(i, mode)| {
            OutboundNode::Snell(Box::new(SnellNode {
                name: Some(format!("snell-{i}")),
                server: Some("127.0.0.1".into()),
                port: Some(443),
                psk: Some("fixture-only".into()),
                obfs_opts: Some(SnellObfsOptions::Simple(SnellSimpleObfsOptions {
                    mode: Some(mode.into()),
                    ..SnellSimpleObfsOptions::default()
                })),
                ..SnellNode::default()
            }))
        })
        .collect()
}

#[test]
fn snell_simple_modes() -> TestResult {
    let nodes = simple_modes();
    verify(
        &nodes,
        concat!(
            r#"[{"type":"snell","name":"snell-0","server":"127.0.0.1","port":443,"psk":"fixture-only","obfs-opts":{"mode":""}},"#,
            r#"{"type":"snell","name":"snell-1","server":"127.0.0.1","port":443,"psk":"fixture-only","obfs-opts":{"mode":"http"}},"#,
            r#"{"type":"snell","name":"snell-2","server":"127.0.0.1","port":443,"psk":"fixture-only","obfs-opts":{"mode":"tls"}}]"#
        ),
    )
}

fn snapshots() -> Result<[OutboundNode; 3], Box<dyn std::error::Error>> {
    let http = HttpNode {
        name: Some("http".into()),
        server: Some("127.0.0.1".into()),
        port: Some(443),
        ..HttpNode::default()
    };
    assert_eq!(
        to_json(&OutboundNode::Http(Box::new(http.clone())))?,
        r#"{"type":"http","name":"http","server":"127.0.0.1","port":443}"#
    );
    let mut headers = BTreeMap::from([("X-🚀".into(), "🚀 \\uD83D\\uDE80 \0".into())]);
    let original = HttpNode {
        name: Some("中文🚀".into()),
        password: Some(String::new()),
        tls: Some(false),
        headers: Some(headers.clone()),
        basic: BasicOption {
            routing_mark: Some(0),
            ..BasicOption::default()
        },
        ..http.clone()
    };
    headers.insert("X-🚀".into(), "mutable".into());
    let mut changed = original.clone();
    assert_eq!(original, changed);
    changed.name = Some("later".into());
    assert_ne!(original, changed);
    assert_ne!(original.headers.as_ref(), Some(&headers));
    Ok([
        OutboundNode::Http(Box::new(original)),
        OutboundNode::Anytls(Box::new(AnytlsNode {
            name: Some("empty-alpn".into()),
            server: http.server.clone(),
            port: http.port,
            password: Some("fixture-only".into()),
            alpn: Some(vec![]),
            ..AnytlsNode::default()
        })),
        OutboundNode::Http(Box::new(HttpNode {
            name: Some("empty-headers".into()),
            headers: Some(BTreeMap::new()),
            ..http
        })),
    ])
}

#[test]
fn presence_snapshots_equality_and_unicode() -> TestResult {
    let nodes = snapshots()?;
    verify(
        &nodes,
        concat!(
            r#"[{"type":"http","routing-mark":0,"name":"中文🚀","server":"127.0.0.1","port":443,"#,
            r#""password":"","tls":false,"headers":{"X-🚀":"🚀 \\uD83D\\uDE80 \u0000"}},"#,
            r#"{"type":"anytls","name":"empty-alpn","server":"127.0.0.1","port":443,"password":"fixture-only","alpn":[]},"#,
            r#"{"type":"http","name":"empty-headers","server":"127.0.0.1","port":443,"headers":{}}]"#,
        ),
    )
}

#[test]
fn nested_records_redact_fixture_credentials() {
    let secret = "fixture-secret-should-not-be-logged";
    let ws = WsOptions {
        path: Some(secret.into()),
        ..WsOptions::default()
    };
    let vmess = VmessNode {
        name: Some(secret.into()),
        server: Some("127.0.0.1".into()),
        port: Some(443),
        uuid: Some(secret.into()),
        ws_opts: Some(ws.clone()),
        ..VmessNode::default()
    };
    let reserved = WireGuardReserved::Base64(secret.into());
    for text in [
        format!("{ws:?}"),
        format!("{vmess:?}"),
        format!("{reserved:?}"),
    ] {
        assert!(text.contains("<redacted>"));
        assert!(!text.contains(secret));
    }
}
