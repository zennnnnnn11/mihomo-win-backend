use std::num::{NonZeroU32, NonZeroU64};

use serde_json::json;

use super::{check_exchanges, envelope, ready_session};
use crate::{
    config::RoutingMode,
    controller::{
        Connection, ConnectionId, Connections, CoreVersion, DelayProbeOverride, DnsAnswer,
        DnsRecordType, DnsResponse, Network, Proxy, RuleChange,
    },
    ipc::{
        AppContainerId, ErrorCode, FRAME_TIMEOUT, FrameError, LoopbackEntry,
        MAX_REQUEST_FRAME_SIZE, Request, Response, SessionError, read_frame, write_frame,
    },
    update::{Asset, UpdateProgress, UpdateStage},
    windows::{FirewallRuleState, FirewallStatus, LoopbackStatus},
};

#[tokio::test]
async fn proxy_and_group_operations_have_typed_success_replies() {
    let proxy = || "node-1".to_owned();
    let group = || "🌐".to_owned();
    let delay_ms = NonZeroU32::new(42).unwrap();
    check_exchanges([
        (Request::Hello, Response::Hello),
        (
            Request::GetCoreVersion,
            Response::CoreVersion(CoreVersion {
                version: "v1.19.36".into(),
                meta: true,
            }),
        ),
        (Request::GetProxies, Response::Proxies(vec![])),
        (Request::GetGroups, Response::Groups(vec![])),
        (
            Request::SelectProxy {
                group: group(),
                proxy: proxy(),
            },
            Response::Applied,
        ),
        (Request::UnfixProxy { group: group() }, Response::Applied),
        (
            Request::TestProxyDelay {
                proxy: proxy(),
                probe: DelayProbeOverride::default(),
            },
            Response::ProxyDelay { delay_ms },
        ),
        (
            Request::TestGroupDelay {
                group: group(),
                keep_fixed: true,
                probe: DelayProbeOverride {
                    url: Some("https://probe.example/204".into()),
                    timeout_ms: Some(30_000),
                },
            },
            Response::GroupDelay {
                delays_ms: [(proxy(), Some(delay_ms)), ("down".into(), None)].into(),
            },
        ),
        (
            Request::SetRoutingMode {
                mode: RoutingMode::Direct,
            },
            Response::Applied,
        ),
    ])
    .await;
}

#[tokio::test]
async fn rules_connections_and_dns_round_trip_including_synthetic_flows() {
    let id = ConnectionId::from_u128(123);
    let flow = Connection {
        id,
        network: Network::Tcp,
        source: None,
        destination_ip: None,
        destination_port: 443,
        host: Some("example.invalid".into()),
        process: None,
        started_at_unix_ms: 100,
        upload_bytes: 0,
        download_bytes: 1,
        chains: vec![],
        rule: "MATCH".into(),
        rule_payload: String::new(),
    };
    let mut missing = serde_json::to_value(&flow).unwrap();
    missing.as_object_mut().unwrap().remove("source");
    assert_eq!(serde_json::from_value::<Connection>(missing).unwrap(), flow);

    check_exchanges([
        (Request::Hello, Response::Hello),
        (Request::GetRules, Response::Rules(vec![])),
        (
            Request::SetRulesDisabled {
                changes: vec![
                    RuleChange {
                        index: 1,
                        disabled: false,
                    },
                    RuleChange {
                        index: 2,
                        disabled: true,
                    },
                ],
            },
            Response::Applied,
        ),
        (
            Request::GetConnections,
            Response::Connections(Connections {
                upload_total_bytes: 0,
                download_total_bytes: 1,
                connections: vec![flow],
            }),
        ),
        (Request::CloseConnection { id }, Response::Applied),
        (Request::CloseAllConnections, Response::Applied),
        (Request::FlushDnsCache, Response::Applied),
        (Request::FlushFakeIpCache, Response::Applied),
        (
            Request::DnsQuery {
                name: "example.invalid".into(),
                record_type: DnsRecordType::Aaaa,
            },
            Response::DnsResult(DnsResponse {
                rcode: 0,
                answers: vec![DnsAnswer {
                    name: "example.invalid.".into(),
                    record_type: 28,
                    ttl_seconds: 60,
                    data: "2001:db8::1".into(),
                }],
            }),
        ),
    ])
    .await;
}

#[tokio::test]
async fn admin_operations_round_trip_without_client_supplied_policy() {
    let firewall = |state| {
        Response::FirewallStatus(FirewallStatus {
            inbound_tcp: state,
            inbound_udp: state,
        })
    };
    let id = AppContainerId(NonZeroU64::MIN);
    let entry = LoopbackEntry {
        id,
        status: LoopbackStatus {
            app_container_sid: "S-1-15-2-1-2-3-4-5-6-7".into(),
            display_name: "Example".into(),
            exempt: false,
        },
    };
    let asset = Asset::Mrs {
        key: "geo_private-1".parse().unwrap(),
    };
    check_exchanges([
        (Request::Hello, Response::Hello),
        (
            Request::GetFirewallStatus,
            firewall(FirewallRuleState::Missing),
        ),
        (Request::ApplyFirewall, firewall(FirewallRuleState::Enabled)),
        (
            Request::RemoveFirewall,
            firewall(FirewallRuleState::Missing),
        ),
        (Request::ListUwpLoopback, Response::UwpLoopback(vec![entry])),
        (
            Request::SetUwpLoopbackExemption { id, exempt: true },
            Response::Applied,
        ),
        (
            Request::GetCapabilities,
            Response::Capabilities(crate::ipc::Capabilities::default()),
        ),
        (Request::GetUpdateStatus, Response::UpdateStatus(None)),
        (
            Request::TriggerUpdate {
                asset: asset.clone(),
            },
            Response::UpdateAccepted,
        ),
        (
            Request::GetUpdateStatus,
            Response::UpdateStatus(Some(UpdateProgress {
                asset,
                stage: UpdateStage::Verifying,
            })),
        ),
    ])
    .await;
}

#[test]
fn reject_privileged_overrides_and_missing_required_fields() {
    for body in [
        json!({"apply_firewall":{"executable":"x.exe"}}),
        json!({"remove_firewall":{"rule":"other"}}),
        json!({"set_uwp_loopback_exemption":{"id":0,"exempt":true}}),
        json!({"set_uwp_loopback_exemption":{"id":1,"sid":"S-1-5-18","exempt":true}}),
        json!({"trigger_update":{"asset":"core","url":"https://example.invalid"}}),
        json!({"trigger_update":{"asset":"core","sha256":"bad"}}),
        json!({"trigger_update":{"asset":{"mrs":{"key":"../private"}}}}),
        json!({"trigger_update":{"asset":{"mrs":{"key":"https://example.invalid"}}}}),
        json!({"trigger_update":{"asset":{"mrs":{"key":"x".repeat(65)}}}}),
        json!({"test_proxy_delay":{"proxy":"one","url":"https://example.invalid"}}),
        json!({"test_group_delay":{"group":"one"}}),
        json!({"test_proxy_delay":{"proxy":"p","probe":{"expected_status":200}}}),
        json!({"healthcheck_proxy_provider":{"name":"p","url":"https://other"}}),
        json!({"update_rule_provider":{"name":"r","path":"other.yaml"}}),
        json!({"close_connection":{"id":"../"}}),
        json!({"dns_query":{"name":"localhost","record_type":"unknown"}}),
        json!({"subscribe":{"topic":{"connections":{"interval":99}}}}),
        json!({"subscribe":{"topic":{"logs":{"level":"info","file":"x"}}}}),
    ] {
        assert!(
            serde_json::from_value::<Request>(body.clone()).is_err(),
            "{body}"
        );
    }
}

#[test]
fn incompatible_success_replies_close_the_session() {
    for (request, reply) in [
        (Request::GetGroups, Response::Proxies(vec![])),
        (Request::ApplyFirewall, Response::Applied),
        (
            Request::TriggerUpdate { asset: Asset::Core },
            Response::UpdateStatus(None),
        ),
        (Request::GetRules, Response::Subscribed),
    ] {
        let mut session = ready_session();
        session.on_request(&envelope(2, request)).unwrap();
        assert_eq!(
            session.on_response(&envelope(2, reply)),
            Err(SessionError::WrongResponse)
        );
        assert!(session.is_closed());
    }
}

#[tokio::test]
async fn large_proxy_list_is_a_valid_response_but_exceeds_the_request_budget() {
    let proxies = (0..1000)
        .map(|n| Proxy {
            name: format!("proxy-{n}"),
            protocol: "example".into(),
            udp: true,
            alive: true,
            delay_ms: None,
        })
        .collect();
    let frame = envelope(2, Response::Proxies(proxies));
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &frame).await.unwrap();
    let mut reader = bytes.as_slice();
    assert!(matches!(
        read_frame::<Request>(&mut reader, FRAME_TIMEOUT).await,
        Err(FrameError::TooLarge {
            limit: MAX_REQUEST_FRAME_SIZE
        })
    ));
    assert_eq!(reader.len(), bytes.len() - 4);
    assert_eq!(
        read_frame::<Response>(&mut bytes.as_slice(), FRAME_TIMEOUT)
            .await
            .unwrap(),
        Some(frame)
    );
}

#[test]
fn too_large_error_does_not_poison_control_session() {
    let mut session = ready_session();
    session.on_request(&envelope(2, Request::GetRules)).unwrap();
    session
        .on_response(&envelope(2, Response::Error(ErrorCode::ResponseTooLarge)))
        .unwrap();
    session.on_request(&envelope(3, Request::Status)).unwrap();
}

#[test]
fn empty_overrides_preserve_original_delay_frames() {
    for value in [
        json!({"test_proxy_delay":{"proxy":"one"}}),
        json!({"test_group_delay":{"group":"g","keep_fixed":false}}),
    ] {
        let request: Request = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&request).unwrap(), value);
        assert!(request.timeout() > request.controller_timeout());
        assert!(request.controller_timeout() > super::REQUEST_TIMEOUT);
    }
    assert_eq!(Request::GetRules.timeout(), super::REQUEST_TIMEOUT);
}

#[tokio::test]
async fn provider_catalogs_and_maintenance_have_distinct_replies() {
    use crate::controller::{ProxyProvider, RuleProvider, SubscriptionUsage};

    check_exchanges([
        (Request::Hello, Response::Hello),
        (
            Request::GetProxyProviders,
            Response::ProxyProviders(vec![ProxyProvider {
                name: "remote".into(),
                vehicle_type: "HTTP".into(),
                proxies: vec!["東京".into()],
                updated_at: None,
                usage: Some(SubscriptionUsage {
                    total: u64::MAX,
                    ..SubscriptionUsage::default()
                }),
            }]),
        ),
        (
            Request::GetRuleProviders,
            Response::RuleProviders(vec![RuleProvider {
                name: "regional".into(),
                vehicle_type: "File".into(),
                behavior: "Domain".into(),
                format: Some("MRS".into()),
                rule_count: 1 << 40,
                updated_at: None,
            }]),
        ),
        (
            Request::UpdateRuleProvider {
                name: "regional".into(),
            },
            Response::Applied,
        ),
        (
            Request::UpdateProxyProvider {
                name: "remote".into(),
            },
            Response::Applied,
        ),
        (
            Request::HealthcheckProxyProvider {
                name: "remote".into(),
            },
            Response::Applied,
        ),
        (Request::RunCoreGc, Response::Applied),
        (
            Request::RunCoreGc,
            Response::Error(ErrorCode::CoreGcUnavailable),
        ),
    ])
    .await;
}
