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
            for disabled in [false, true] {
                sender.send(Command::SetRuleDisabled(RuleChange {
                    index: rule.index,
                    disabled,
                }));
                let (snapshot, result) = reply(&mut client).await;
                assert!(result.is_ok());
                assert_eq!(snapshot.rules[2].disabled, disabled);
                assert_eq!(snapshot.rules[3], first.rules[3]);
            }
            sender.send(Command::SetRuleDisabled(RuleChange {
                index: 9999,
                disabled: true,
            }));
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
            sender.send(Command::CloseAllConnections);
            assert!(reply(&mut client).await.1.is_ok());
            sender.scope(scope);
            let resumed = client
                .metrics
                .wait_for(|data| data.stream == Stream::Connections)
                .await
                .unwrap()
                .clone();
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
                .wait_for(|data| data.stream == Stream::Idle && data.flows.is_none())
                .await
                .unwrap();
        })
        .await
        .unwrap();
    });
    bridge.shutdown().unwrap();
}
