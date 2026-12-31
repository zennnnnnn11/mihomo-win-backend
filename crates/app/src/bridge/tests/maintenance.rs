use super::*;
use crate::bridge::{
    preview::Preview,
    providers::{Job, Kind},
};
use mihomo_backend::controller::DelayProbeOverride;

#[tokio::test]
async fn provider_jobs_use_the_source_catalogue_and_only_touch_selected_entries() {
    let mut service = Preview::new();
    for kind in [Kind::Rules, Kind::Proxies] {
        assert!(service.execute(Command::LoadProviders(kind)).await.is_ok());
    }
    let initial = service.snapshot().await;
    let source = initial.providers;
    assert_eq!(source.rules.items().len(), 4);
    assert_eq!(source.proxies.items().len(), 2);
    assert!(source.proxies.items()[0].usage.is_some());
    let single = Job::Refresh(Kind::Rules, Some(2));
    service
        .execute(Command::Maintain(single, source.clone()))
        .await
        .unwrap();
    let changed = service.snapshot().await;
    assert!(!Arc::ptr_eq(&initial.rules, &changed.rules));
    for (i, (a, b)) in source
        .rules
        .items()
        .iter()
        .zip(changed.providers.rules.items())
        .enumerate()
    {
        assert_eq!(a != b, i == 2);
    }
    assert!(
        service
            .execute(Command::Maintain(single, source.clone()))
            .await
            .is_err()
    );
    let all = Job::Refresh(Kind::Rules, None);
    service
        .execute(Command::Maintain(all, changed.providers.clone()))
        .await
        .unwrap();
    let next = service.snapshot().await;
    assert!(
        next.providers
            .rules
            .items()
            .iter()
            .zip(changed.providers.rules.items())
            .all(|(after, before)| after.rule_count == before.rule_count + 1)
    );
    service
        .execute(Command::Maintain(Job::Health(0), source.clone()))
        .await
        .unwrap();
    let tested = service.snapshot().await;
    for (i, provider) in source.proxies.items().iter().enumerate() {
        for name in &provider.proxies {
            assert_eq!(
                initial.nodes.entries[name].delay_ms != tested.nodes.entries[name].delay_ms,
                i == 0
            );
        }
    }
    service
        .execute(Command::Maintain(
            Job::Refresh(Kind::Proxies, Some(0)),
            tested.providers,
        ))
        .await
        .unwrap();
    let one = service.snapshot().await;
    assert_ne!(
        one.providers.proxies.items()[0].updated_at,
        source.proxies.items()[0].updated_at
    );
    assert_eq!(one.providers.proxies.items()[1], source.proxies.items()[1]);
    service
        .execute(Command::Maintain(
            Job::Refresh(Kind::Proxies, None),
            one.providers,
        ))
        .await
        .unwrap();
    let all = service.snapshot().await;
    assert_ne!(
        all.providers.proxies.items()[1].updated_at,
        source.proxies.items()[1].updated_at
    );
    service.execute(Command::StopCore).await.unwrap();
    let stopped = service.snapshot().await;
    assert!(stopped.providers.missing(Kind::Proxies) && stopped.providers.missing(Kind::Rules));
    assert!(
        service
            .execute(Command::Maintain(Job::Health(0), all.providers))
            .await
            .is_err()
    );
    assert!(
        service
            .execute(Command::LoadProviders(Kind::Rules))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn probe_and_sniffer_round_trip_independently() {
    let mut service = Preview::new();
    let probe = DelayProbeOverride {
        url: Some("https://example.org/204".into()),
        timeout_ms: Some(7200),
    };
    service
        .execute(Command::SaveProbe(probe.clone()))
        .await
        .unwrap();
    let invalid = DelayProbeOverride {
        timeout_ms: Some(499),
        ..probe.clone()
    };
    assert!(service.execute(Command::SaveProbe(invalid)).await.is_err());
    for option in Sniff::ALL {
        let before = service.snapshot().await.settings.runtime.sniffer;
        let on = !option.enabled(before);
        service
            .execute(Command::Update(Edit::Sniffer(option, on)))
            .await
            .unwrap();
        let settings = service.snapshot().await.settings;
        assert_eq!(settings.delay_probe, probe);
        for key in Sniff::ALL {
            assert_eq!(
                key.enabled(settings.runtime.sniffer),
                if key == option {
                    on
                } else {
                    key.enabled(before)
                }
            );
        }
    }
    service
        .execute(Command::SaveProbe(DelayProbeOverride::default()))
        .await
        .unwrap();
    let settings = service.snapshot().await.settings;
    assert!(settings.delay_probe.is_empty());
    assert!(settings.runtime.sniffer.enable);
}

#[test]
fn gc_requires_debug_and_releases_preview_memory_without_changing_log_level() {
    assert_eq!(
        live::message(&mihomo_backend::Error::Service(
            mihomo_backend::ErrorCode::CoreGcUnavailable
        )),
        DEBUG_REQUIRED
    );
    let (bridge, mut client) = BackendBridge::start(Options {
        preview: true,
        ..Options::default()
    })
    .unwrap();
    bridge.runtime.block_on(async {
        timeout(Duration::from_secs(5), async {
            let Some(Event::Snapshot(first)) = client.events.recv().await else {
                panic!("missing snapshot")
            };
            let tx = client.client.clone();
            tx.scope(TelemetryScope {
                visible: true,
                stream: Stream::Overview,
                ..TelemetryScope::default()
            });
            let before = client
                .metrics
                .wait_for(|m| m.memory.is_some())
                .await
                .unwrap()
                .memory
                .unwrap();
            assert!(tx.send(Command::Collect));
            let (s, result) = reply(&mut client).await;
            assert_eq!(result, Err(CommandError::Failed(DEBUG_REQUIRED)));
            assert_eq!(
                s.settings.runtime.log_level,
                first.settings.runtime.log_level
            );
            assert_eq!(client.metrics.borrow().memory, Some(before));
            assert!(tx.send(Command::Update(Edit::Log(LogLevel::Debug))));
            assert!(reply(&mut client).await.1.is_ok());
            assert!(tx.send(Command::Collect));
            let (s, result) = reply(&mut client).await;
            assert_eq!(result, Ok(RELEASED));
            assert_eq!(s.settings.runtime.log_level, LogLevel::Debug);
            assert!(client.metrics.borrow().memory.is_some_and(|n| n < before));
        })
        .await
        .unwrap();
    });
    bridge.shutdown().unwrap();
}
