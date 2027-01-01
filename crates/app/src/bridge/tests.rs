mod automation;
mod maintenance;
mod monitor;

use super::*;
use clap::Parser;
use std::time::Duration;
use tokio::time::timeout;

async fn reply(client: &mut Connection) -> (Snapshot, CommandResult) {
    let mut current = None;
    loop {
        match client.events.recv().await {
            Some(Event::Snapshot(s)) => current = Some(*s),
            Some(Event::Done(result)) => {
                return (
                    current.unwrap_or_else(|| Snapshot::empty(State::Offline)),
                    result,
                );
            }
            _ => return (Snapshot::empty(State::Offline), Err("通道已关闭".into())),
        }
    }
}
#[test]
fn dispatch_and_validation_preserve_last_good_settings() {
    let temp = tempfile::tempdir().unwrap();
    let opts = Options::try_parse_from([
        "app",
        "--preview",
        "--service-name",
        "no-service",
        "--pipe-name",
        "no-pipe",
        "--data-dir",
        temp.path().to_str().unwrap(),
        "--inbox-dir",
        "unused",
    ])
    .unwrap();
    let (bridge, mut client) = BackendBridge::start(opts).unwrap();
    bridge.runtime.block_on(async {
        let Some(Event::Snapshot(first)) = client.events.recv().await else {
            panic!("missing preview")
        };
        assert_eq!(first.endpoint().as_deref(), Some("127.0.0.1:7890"));
        assert!((first.fraction() - 0.342).abs() < 1e-6);
        let tx = client.client.clone();
        assert!(tx.send(Command::SetRoutingMode(RoutingMode::Direct)));
        assert!(tx.send(Command::Update(Edit::Listener(
            8080_u16.try_into().unwrap(),
            "a\u{200b}b".into()
        ))));
        let (s, result) = reply(&mut client).await;
        assert!(result.is_ok());
        assert_eq!(s.settings.runtime.mode, RoutingMode::Direct);
        let (s, result) = reply(&mut client).await;
        assert_eq!(result, Err(CommandError::Failed(INVALID_BYPASS)));
        assert_eq!(s.port, Some(7890));
        assert!(tx.send(Command::Update(Edit::Listener(
            8888_u16.try_into().unwrap(),
            "localhost, ::1".into()
        ))));
        let (s, result) = reply(&mut client).await;
        assert!(result.is_ok());
        assert_eq!(s.port, Some(8888));
        assert_eq!(s.settings.system_proxy_bypass, "localhost;[::1]");
        assert!(tx.send(Command::SetUwpLoopback(AppId::Preview(1), true)));
        let (s, result) = reply(&mut client).await;
        assert!(result.is_ok() && s.apps.unwrap()[1].exempt);
        assert!(tx.send(Command::Save(Appearance::default())));
    });
    bridge.shutdown().unwrap();
    assert_eq!(temp.path().read_dir().unwrap().count(), 0);
}
#[test]
fn scope_tracks_page_visibility_and_confirmed_lifecycle() {
    let (bridge, mut c) = BackendBridge::start(Options {
        preview: true,
        ..Default::default()
    })
    .unwrap();
    bridge.runtime.block_on(async {
        timeout(Duration::from_secs(5), async {
            let first = c.events.recv().await;
            assert!(matches!(first, Some(Event::Snapshot(_))));
            let tx = c.client.clone();
            let visible = TelemetryScope {
                stream: Stream::Overview,
                paused: false,
                visible: true,
                animate: false,
            };
            for off in [
                TelemetryScope {
                    stream: Stream::Idle,
                    ..visible
                },
                TelemetryScope {
                    visible: false,
                    animate: true,
                    ..visible
                },
            ] {
                tx.scope(visible);
                c.metrics
                    .wait_for(|v| v.rates.len() == 61 && v.memory.is_some())
                    .await
                    .unwrap();
                tx.scope(off);
                c.metrics
                    .wait_for(|v| v.rates.is_empty() && v.memory.is_none())
                    .await
                    .unwrap();
            }
            tx.scope(visible);
            c.metrics.wait_for(|v| v.rates.len() == 61).await.unwrap();
            tx.send(Command::StopCore);
            let (s, r) = reply(&mut c).await;
            assert!(r.is_ok() && s.port.is_none());
            c.metrics.wait_for(|v| v.rates.is_empty()).await.unwrap();
            tx.send(Command::SetSystemProxy(true));
            assert!(reply(&mut c).await.1.is_err());
            tx.send(Command::StartCore);
            assert!(reply(&mut c).await.1.is_ok());
            c.metrics.wait_for(|v| v.rates.len() == 61).await.unwrap();

            let scope = tx.scope.subscribe();
            tx.scope(visible);
            assert!(matches!(scope.has_changed(), Ok(false)));
            tx.suspend();
            assert_eq!(tx.current_scope(), TelemetryScope::default());
            assert!(
                c.metrics
                    .wait_for(|v| v.stream == Stream::Idle)
                    .await
                    .is_ok()
            );
        })
        .await
        .unwrap();
    });
    bridge.shutdown().unwrap();
}
#[test]
fn atomic_preferences_round_trip_and_invalid_json() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut v = Appearance::load(path).unwrap();
    assert_eq!(v, Appearance::default());
    std::fs::write(
        path.join("ui-prefs.json"),
        br#"{"grain":true,"mica":false}"#,
    )
    .unwrap();
    v.mica = false;
    assert_eq!(Appearance::load(path).unwrap(), v);
    v.save(path).unwrap();
    v.motion = false;
    v.save(path).unwrap();
    assert_eq!(Appearance::load(path).unwrap(), v);
    assert!(
        !std::fs::read_to_string(path.join("ui-prefs.json"))
            .unwrap()
            .contains("grain")
    );
    assert_eq!(path.read_dir().unwrap().count(), 1);
    std::fs::write(path.join("ui-prefs.json"), b"oops").unwrap();
    assert!(Appearance::load(path).is_err());
}
#[test]
fn unknown_and_over_quota_are_bounded() {
    let mut s = Snapshot::empty(State::Offline);
    assert!(s.endpoint().is_none() && s.fraction().abs() < f32::EPSILON);
    s.usage = Some(SubscriptionUsage {
        upload: u64::MAX,
        download: 5,
        total: 1,
        expire: 0,
    });
    assert!((s.fraction() - 1.).abs() < f32::EPSILON);
}

#[test]
fn proxies_profiles_slugs_and_override_yaml_round_trip_in_preview() {
    use super::catalog::{Probe, ProfileOp, slug};
    use mihomo_backend::SubscriptionImportOptions;

    let (bridge, mut client) = BackendBridge::start(Options {
        preview: true,
        ..Default::default()
    })
    .unwrap();
    bridge.runtime.block_on(async {
        let Some(Event::Snapshot(first)) = client.events.recv().await else {
            panic!("missing preview");
        };
        assert_eq!(first.nodes.groups.len(), 4);
        assert!(
            first
                .nodes
                .groups
                .iter()
                .any(|g| g.name == "自动选择" && g.fixed.is_some())
        );
        assert_eq!(first.library.len(), 3);
        let derived = slug("", "Zürich Alpine!", &first.library).unwrap();
        assert_eq!(derived.as_str(), "z-rich-alpine.yaml");
        assert!(slug("alpine", "", &first.library).is_err());

        let tx = client.client.clone();
        // Unfix fixed UrlTest group, then select another node and test delay.
        assert!(tx.send(Command::Nodes(Probe::Unfix("自动选择".into()))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_ok());
        assert!(
            s.nodes
                .groups
                .iter()
                .any(|g| g.name == "自动选择" && g.fixed.is_none())
        );

        assert!(tx.send(Command::Nodes(Probe::Select(
            "手动选择".into(),
            "东京 · Tokyo 01".into()
        ))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_ok());
        assert!(s.nodes.groups.iter().any(|g| {
            g.name == "手动选择" && g.selected.as_deref() == Some("东京 · Tokyo 01")
        }));

        assert!(tx.send(Command::Nodes(Probe::Group {
            group: "自动选择".into(),
            keep_fixed: true,
        })));
        let (_, res) = reply(&mut client).await;
        assert!(res.is_ok());

        // Import subscription masks secret token in URL.
        let name = slug("my-airport", "", &s.library).unwrap();
        assert!(tx.send(Command::Profile(Box::new(ProfileOp::Import {
            name: name.clone(),
            display: "My Airport".into(),
            url: "https://sub.example.test/api?token=SUPER_SECRET".into(),
            options: SubscriptionImportOptions {
                mode: mihomo_backend::ProfileMode::ExtractNodes,
                ..SubscriptionImportOptions::default()
            },
        }))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_ok());
        let added = s.library.iter().find(|p| p.name == name).unwrap();
        assert_eq!(added.mode, mihomo_backend::ProfileMode::ExtractNodes);
        let masked = &added.remote.as_ref().unwrap().masked_url;
        assert!(!masked.contains("SUPER_SECRET"));

        // Deleting currently running active profile is rejected; deleting inactive succeeds.
        assert!(tx.send(Command::Profile(Box::new(ProfileOp::Delete(
            "alpine.yaml".parse().unwrap(),
        )))));
        assert!(reply(&mut client).await.1.is_err());

        assert!(tx.send(Command::Profile(Box::new(ProfileOp::Delete(name.clone())))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_ok() && s.library.iter().all(|p| p.name != name));

        // Partial batch refresh surfaces error while updating healthy subscriptions.
        assert!(tx.send(Command::Profile(Box::new(ProfileOp::RefreshAll))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_err());
        assert!(
            s.library
                .iter()
                .find(|p| p.name.as_str() == "pacific.yaml")
                .and_then(|p| p.remote.as_ref())
                .is_some_and(|r| r.issue
                    == Some(mihomo_backend::SubscriptionRefreshIssue::Download(
                        mihomo_backend::SubscriptionError::HttpStatus(403)
                    )))
        );

        // Invalid override YAML is rejected without overwriting previous valid override.
        let before = s.settings.override_yaml.clone();
        assert!(tx.send(Command::Profile(Box::new(ProfileOp::Override(Some(
            "mixed-port: [not-a-port".into(),
        ))))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_err() && s.settings.override_yaml == before);

        assert!(tx.send(Command::Profile(Box::new(ProfileOp::Override(None)))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_ok() && s.settings.override_yaml.is_none());
    });
    bridge.shutdown().unwrap();
}

// Replace just the receiver bodies. The same biased select used in production
// must drop each quiet future before it can open a different subscription.
#[tokio::test]
async fn subscriptions_drop_before_switch_pause_hide_stop_or_disconnect() {
    use mihomo_backend::lifecycle::BackendState;
    struct Lease(Stream, mpsc::UnboundedSender<(Stream, bool)>);
    impl Drop for Lease {
        fn drop(&mut self) {
            let _ = self.1.send((self.0, false));
        }
    }
    let (scope, visible) = watch::channel(TelemetryScope::default());
    let (running, active) = watch::channel(true);
    let (state, watchdog) = watch::channel(BackendState::Ready);
    let (samples, mut readings) = watch::channel(Metrics::default());
    let (lifecycle, mut events) = mpsc::unbounded_channel();
    let feed = telemetry::Feed {
        visible,
        active,
        samples,
    };
    let task = tokio::spawn(feed.drive(Some(watchdog), move |stream, _| {
        let sender = lifecycle.clone();
        async move {
            let _ = sender.send((stream, true));
            let _lease = Lease(stream, sender);
            std::future::pending::<()>().await;
        }
    }));
    let connections = Stream::Connections;
    let info = Stream::Logs(LogLevel::Info);
    let debug = Stream::Logs(LogLevel::Debug);
    let view = TelemetryScope {
        stream: connections,
        visible: true,
        ..Default::default()
    };
    timeout(Duration::from_secs(5), async {
        readings.changed().await.unwrap();
        assert!(events.try_recv().is_err());
        for (stream, visible, paused, expected) in [
            (connections, true, false, vec![(connections, true)]),
            (info, true, false, vec![(connections, false), (info, true)]),
            (
                connections,
                true,
                false,
                vec![(info, false), (connections, true)],
            ),
            (connections, true, true, vec![(connections, false)]),
            (info, true, false, vec![(info, true)]),
            (debug, true, false, vec![(info, false), (debug, true)]),
            (debug, true, true, vec![(debug, false)]),
            (info, true, false, vec![(info, true)]),
            (info, false, false, vec![(info, false)]),
            (connections, true, false, vec![(connections, true)]),
            (connections, false, false, vec![(connections, false)]),
            (
                Stream::Overview,
                true,
                false,
                vec![(Stream::Overview, true)],
            ),
            (Stream::Idle, true, false, vec![(Stream::Overview, false)]),
            (connections, true, false, vec![(connections, true)]),
        ] {
            scope.send_replace(TelemetryScope {
                stream,
                visible,
                paused,
                animate: false,
            });
            for event in expected {
                assert_eq!(events.recv().await, Some(event));
            }
        }
        running.send_replace(false);
        assert_eq!(events.recv().await, Some((connections, false)));
        scope.send_replace(TelemetryScope {
            stream: debug,
            ..view
        });
        readings
            .wait_for(|v| v.stream == Stream::Idle)
            .await
            .unwrap();
        running.send_replace(true);
        assert_eq!(events.recv().await, Some((debug, true)));
        state.send_replace(BackendState::Offline);
        assert_eq!(events.recv().await, Some((debug, false)));
        state.send_replace(BackendState::Ready);
        assert_eq!(events.recv().await, Some((debug, true)));
        drop(state);
        task.await.unwrap();
        assert_eq!(readings.borrow().stream, Stream::Idle);
        assert_eq!(events.recv().await, Some((debug, false)));
        assert_eq!(events.recv().await, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn preview_url_edit_is_atomic_and_distinguishes_identical_masks() {
    use crate::bridge::{catalog::ProfileOp, preview::Preview};
    use mihomo_backend::{ProfileMode, SubscriptionOptionsPatch};
    let mut preview = Preview::new();
    let before = preview.snapshot().await;
    let first = before.library[0].remote.as_ref().unwrap();
    assert!(first.usage.is_some());
    let edit = |index: usize, url: &str, rename: bool, interval| {
        Command::Profile(Box::new(ProfileOp::Edit {
            name: before.library[index].name.clone(),
            display: rename.then(|| "Renamed".into()),
            mode: rename.then_some(ProfileMode::ExtractNodes),
            patch: Some(SubscriptionOptionsPatch {
                url: Some(url.into()),
                update_interval_minutes: interval,
                ..SubscriptionOptionsPatch::default()
            }),
        }))
    };
    for op in [
        edit(0, "file:///secret", true, None),
        edit(1, "https://example.org", true, None),
    ] {
        let result = preview.execute(op).await;
        assert!(result.is_err() && !format!("{result:?}").contains("secret"));
    }
    let after = preview.snapshot().await;
    for (old, new) in before.library.iter().zip(&after.library) {
        assert_eq!(old.display, new.display);
        assert_eq!(old.mode, new.mode);
    }
    assert_eq!(after.usage, before.usage);
    let same = "https://ALPINE.example:443/api/v1/client/subscribe?fixture";
    let rotated = "https://alpine.example/api/v1/client/subscribe?secret";
    assert_eq!(
        preview.execute(edit(0, same, false, None)).await,
        Ok(catalog::URL_SAVED)
    );
    assert_eq!(preview.snapshot().await.usage, before.usage);
    assert_eq!(
        preview.execute(edit(0, rotated, false, None)).await,
        Ok(catalog::URL_SAVED)
    );
    let changed = preview.snapshot().await;
    let r = changed.library[0].remote.as_ref().unwrap();
    assert_eq!(r.masked_url, first.masked_url);
    assert!(r.usage.is_none() && changed.usage.is_none());
    assert_eq!((r.kind, r.updated), (first.kind, first.updated));
    assert_eq!(r.effective, None);
    let replacement = "https://user:pass@new.example/sub/private?secret#hidden";
    assert!(
        preview
            .execute(edit(2, replacement, true, Some(Some(3))))
            .await
            .is_ok()
    );
    let changed = preview.snapshot().await;
    let pacific = &changed.library[2];
    let r = pacific.remote.as_ref().unwrap();
    assert_eq!(pacific.display, "Renamed");
    assert_eq!(r.masked_url, "https://***@new.example/sub/***?***#***");
    assert!(r.issue.is_none());
    assert_eq!(r.effective, Some(15));
    assert!(
        preview
            .execute(edit(2, replacement, false, Some(None)))
            .await
            .is_ok()
    );
    assert_eq!(
        preview.snapshot().await.library[2]
            .remote
            .as_ref()
            .unwrap()
            .effective,
        None
    );
    assert!(
        preview
            .execute(Command::Profile(Box::new(ProfileOp::RefreshAll)))
            .await
            .is_ok()
    );
    let refreshed = preview.snapshot().await;
    let r = refreshed.library[2].remote.as_ref().unwrap();
    assert!(r.issue.is_none());
    assert_eq!(r.effective, Some(360));
    assert!(r.updated > first.updated);
}

#[tokio::test]
async fn preview_stores_compilation_mode_on_local_and_remote_profiles() {
    use crate::bridge::{Service, catalog::ProfileOp, preview::Preview};
    use mihomo_backend::ProfileMode;
    let mut preview = Preview::new();
    let before = preview.snapshot().await;
    for profile in before.library.iter().take(2) {
        assert_eq!(profile.mode, ProfileMode::Preserve);
        let op = ProfileOp::Edit {
            name: profile.name.clone(),
            display: None,
            mode: Some(ProfileMode::ExtractNodes),
            patch: None,
        };
        assert!(
            preview
                .execute(Command::Profile(Box::new(op)))
                .await
                .is_ok()
        );
    }
    let after = preview.snapshot().await;
    assert!(
        after
            .library
            .iter()
            .all(|p| p.mode == ProfileMode::ExtractNodes)
    );
}

#[test]
fn maintenance_drains_accepted_commands_and_seals_retained_clients() {
    let (bridge, mut connection) = BackendBridge::start(Options {
        preview: true,
        ..Default::default()
    })
    .unwrap();
    let retained = connection.client.clone();
    assert!(retained.send(Command::SetSystemProxy(false)));
    connection.client.close();
    assert!(!retained.send(Command::SetSystemProxy(true)));
    bridge.shutdown().unwrap();
    let mut completed = 0;
    let mut enabled = true;
    while let Ok(event) = connection.events.try_recv() {
        match event {
            Event::Snapshot(s) => enabled = s.settings.system_proxy_enabled,
            Event::Done(Ok(_)) => completed += 1,
            _ => {}
        }
    }
    assert_eq!(completed, 1);
    assert!(!enabled);
}

#[test]
fn pending_controls_can_undo_both_tun_edits_without_changing_live_status() {
    use crate::model::{Action, AppModel, Group, Setting};
    use mihomo_backend::lifecycle::{AppliedConfig, LiveRuntime};
    let mut s = Snapshot::empty(State::Running);
    s.settings.runtime.mode = RoutingMode::Rule;
    s.settings.runtime.tun.enable = true;
    s.sync = ConfigSync::Pending;
    s.applied = Some(AppliedConfig {
        digest: mihomo_backend::update::Sha256Digest([1; 32]),
        runtime: LiveRuntime {
            mode: RoutingMode::Direct,
            mixed_port: s.settings.runtime.mixed_port,
            tun_enabled: false,
        },
    });
    let mut model = AppModel::new(false, false);
    for saved in [true, false] {
        s.settings.runtime.tun.enable = saved;
        s.applied.as_mut().unwrap().runtime.tun_enabled = !saved;
        model.receive(s.clone());
        assert_eq!(model.enabled(Setting::Tun), saved);
        assert_eq!(Group::Route.label(&s), "规则");
        assert_eq!(s.mode(), RoutingMode::Direct);
        assert!(s.tun_difference().is_some());
        assert!(matches!(
            model.command(Action::Toggle(Setting::Tun)),
            Some(Command::Update(Edit::Tun(on))) if on != saved
        ));
        assert!(matches!(
            model.command(Action::Reload),
            Some(Command::ReloadCore)
        ));
        assert_eq!(model.enabled(Setting::Tun), saved);
    }
    s.settings.runtime.tun.enable = true;
    assert!(s.tun_difference().is_none());
}
