use super::*;

#[test]
fn rules_round_trip_by_stable_identity() {
    let (bridge, mut client) = BackendBridge::start(Options {
        preview: true,
        ..Default::default()
    })
    .unwrap();
    bridge.runtime.block_on(async {
        timeout(Duration::from_secs(5), async {
            let Some(Event::Snapshot(first)) = client.events.recv().await else {
                panic!("missing fixture")
            };
            assert_eq!(first.rules.len(), 48);
            let sender = client.client.clone();
            sender.send(Command::LoadRules);
            sender.send(Command::RefreshRules);
            let (refreshed, result) = reply(&mut client).await;
            assert!(result.is_ok());
            assert_eq!(refreshed.rules, first.rules);
            let rule = &first.rules[2];
            assert!(rule.disabled);
            let mut source = first.rules.clone();
            for disabled in [false, true] {
                sender.send(Command::SetRulesDisabled {
                    source: source.clone(),
                    changes: vec![RuleChange {
                        index: rule.index,
                        disabled,
                    }],
                });
                let (snapshot, result) = reply(&mut client).await;
                assert!(result.is_ok());
                assert_eq!(snapshot.rules[2].disabled, disabled);
                assert_eq!(snapshot.rules[3], first.rules[3]);
                source = snapshot.rules;
            }
            sender.send(Command::SetRulesDisabled {
                source: source.clone(),
                changes: vec![RuleChange {
                    index: 9999,
                    disabled: true,
                }],
            });
            assert!(reply(&mut client).await.1.is_err());
        })
        .await
        .unwrap();
    });
    bridge.shutdown().unwrap();
}
#[test]
fn paused_closes_and_log_clear_survive_resubscription() {
    let (bridge, mut client) = BackendBridge::start(Options {
        preview: true,
        ..Default::default()
    })
    .unwrap();
    bridge.runtime.block_on(async {
        timeout(Duration::from_secs(5), async {
            let sender = client.client.clone();
            let scope = TelemetryScope {
                stream: Stream::Connections,
                visible: true,
                ..Default::default()
            };
            sender.scope(scope);
            let flows = client
                .metrics
                .wait_for(|data| data.stream == Stream::Connections)
                .await
                .unwrap()
                .flows
                .clone()
                .unwrap();
            assert_eq!(flows.connections.len(), 12);
            let id = flows.connections[5].id;
            sender.scope(TelemetryScope {
                paused: true,
                ..scope
            });
            client
                .metrics
                .wait_for(|data| data.stream == Stream::Idle)
                .await
                .unwrap();
            sender.send(Command::CloseConnection(id));
            assert!(reply(&mut client).await.1.is_ok());
            let remaining = client.metrics.borrow().flows.clone().unwrap();
            assert_eq!(remaining.connections.len(), 11);
            assert!(!remaining.connections.iter().any(|flow| flow.id == id));
            assert_eq!(client.metrics.borrow().closed.len(), 4);
            assert_eq!(client.metrics.borrow().closed[0].flow.id, id);
            let first = remaining.connections[0].id;
            let second = remaining.connections[1].id;
            assert!(sender.send(Command::CloseConnections(vec![id, first, second])));
            assert!(reply(&mut client).await.1.is_ok());
            assert_eq!(client.metrics.borrow().active().len(), 9);
            assert_eq!(client.metrics.borrow().closed.len(), 6);
            assert!(sender.send(Command::CloseConnections(Vec::new())));
            assert!(reply(&mut client).await.1.is_err());
            assert_eq!(client.metrics.borrow().active().len(), 9);
            sender.clear_closed();
            assert!(client.metrics.borrow().closed.is_empty());
            sender.send(Command::CloseAllConnections);
            assert!(reply(&mut client).await.1.is_ok());
            sender.scope(scope);
            let resumed = client
                .metrics
                .wait_for(|data| data.stream == Stream::Connections)
                .await
                .unwrap()
                .clone();
            assert_eq!(resumed.closed.len(), 9);
            let remaining = resumed.flows.unwrap();
            assert_eq!(remaining.connections.len(), 0);
            sender.scope(TelemetryScope {
                stream: Stream::Logs(LogLevel::Info),
                ..scope
            });
            client
                .metrics
                .wait_for(|data| data.logs.len() == 24)
                .await
                .unwrap();
            sender.clear_logs();
            assert!(client.metrics.borrow().logs.is_empty());
            sender.scope(TelemetryScope {
                stream: Stream::Logs(LogLevel::Error),
                ..scope
            });
            client
                .metrics
                .wait_for(|data| data.stream == Stream::Logs(LogLevel::Error))
                .await
                .unwrap();
            assert!(client.metrics.borrow().logs.is_empty());
            sender.send(Command::StopCore);
            assert!(reply(&mut client).await.1.is_ok());
            client
                .metrics
                .wait_for(|data| {
                    data.stream == Stream::Idle && data.flows.is_none() && data.closed.is_empty()
                })
                .await
                .unwrap();
        })
        .await
        .unwrap();
    });
    bridge.shutdown().unwrap();
}
#[tokio::test]
async fn bulk_rules_only_submit_changed_matches_and_reject_a_stale_catalog() {
    use crate::monitor::{Control, Monitor, RuleStatus};
    let mut service = preview::Preview::new();
    let first = service.snapshot().await.rules;
    let mut monitor = Monitor {
        query: "DOMAIN".into(),
        ..Default::default()
    };
    monitor.filter_rules(&first);
    assert!(monitor.rules.len() < first.len() && monitor.matched_disabled > 0);
    let disable = Control::Filtered { disabled: true };
    let command = monitor.rule_command(&first, disable).unwrap();
    let stale = monitor.rule_command(&first, disable).unwrap();
    if let Command::SetRulesDisabled { changes, .. } = &command {
        assert_eq!(
            changes.len(),
            monitor.rules.len() - monitor.matched_disabled
        );
        assert!(changes.iter().all(|change| {
            change.disabled
                && first
                    .iter()
                    .any(|rule| rule.index == change.index && !rule.disabled)
        }));
    } else {
        panic!("expected one batch");
    }
    assert!(service.execute(command).await.is_ok());
    assert!(service.execute(stale).await.is_err());
    let revised = service.snapshot().await.rules;
    for (position, rule) in revised.iter().enumerate() {
        if monitor.rules.contains(&position) {
            assert!(rule.disabled);
        } else {
            assert_eq!(rule, &first[position]);
        }
    }
    monitor.filter_rules(&revised);
    assert!(monitor.rule_command(&revised, disable).is_none());
    monitor.status = RuleStatus::Enabled;
    monitor.filter_rules(&revised);
    assert_eq!(monitor.rules, Vec::<usize>::new());
    assert!(monitor.rule_command(&revised, disable).is_none());
    monitor.status = RuleStatus::Disabled;
    monitor.filter_rules(&revised);
    let enable = monitor
        .rule_command(&revised, Control::Filtered { disabled: false })
        .unwrap();
    assert!(service.execute(enable).await.is_ok());
    monitor.filter_rules(&service.snapshot().await.rules);
    assert_eq!(monitor.rules, Vec::<usize>::new());
}
