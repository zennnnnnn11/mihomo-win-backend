use super::*;
use clap::Parser;
use std::time::Duration;
use tokio::time::timeout;

async fn reply(client: &mut Connection) -> (Snapshot, Outcome) {
    let mut current = None;
    loop {
        match client.events.recv().await {
            Some(Event::Snapshot(s)) => current = Some(*s),
            Some(Event::Done(result)) => {
                return (
                    current.unwrap_or_else(|| Snapshot::empty(State::Failed)),
                    result,
                );
            }
            _ => return (Snapshot::empty(State::Failed), Err("通道已关闭")),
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
        assert_eq!(result, Err(INVALID_BYPASS));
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
                overview: true,
                visible: true,
                animate: false,
            };
            for off in [
                TelemetryScope {
                    overview: false,
                    ..visible
                },
                TelemetryScope {
                    visible: false,
                    ..visible
                },
            ] {
                tx.scope(visible);
                c.metrics
                    .wait_for(|v| v.rates.len() == 48 && v.memory.is_some())
                    .await
                    .unwrap();
                tx.scope(off);
                c.metrics
                    .wait_for(|v| v.rates.is_empty() && v.memory.is_none())
                    .await
                    .unwrap();
            }
            tx.scope(visible);
            c.metrics.wait_for(|v| v.rates.len() == 48).await.unwrap();
            tx.send(Command::StopCore);
            let (s, r) = reply(&mut c).await;
            assert!(r.is_ok() && s.port.is_none());
            c.metrics.wait_for(|v| v.rates.is_empty()).await.unwrap();
            tx.send(Command::SetSystemProxy(true));
            assert!(reply(&mut c).await.1.is_err());
            tx.send(Command::StartCore);
            assert!(reply(&mut c).await.1.is_ok());
            c.metrics.wait_for(|v| v.rates.len() == 48).await.unwrap();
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
    v.grain = false;
    v.save(path).unwrap();
    v.motion = false;
    v.save(path).unwrap();
    assert_eq!(Appearance::load(path).unwrap(), v);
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
        assert!(first.nodes.groups[0].fixed.is_some());
        assert_eq!(first.library.len(), 3);
        let derived = slug("", "Zürich Alpine!", &first.library).unwrap();
        assert_eq!(derived.as_str(), "z-rich-alpine.yaml");
        assert!(slug("alpine", "", &first.library).is_err());

        let tx = client.client.clone();
        // Unfix fixed UrlTest group, then select another node and test delay.
        assert!(tx.send(Command::Nodes(Probe::Unfix("自动选择".into()))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_ok() && s.nodes.groups[0].fixed.is_none());

        assert!(tx.send(Command::Nodes(Probe::Select(
            "手动选择".into(),
            "东京 · Tokyo 01".into()
        ))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_ok());
        assert_eq!(
            s.nodes.groups[1].selected.as_deref(),
            Some("东京 · Tokyo 01")
        );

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
            options: SubscriptionImportOptions::default(),
        }))));
        let (s, res) = reply(&mut client).await;
        assert!(res.is_ok());
        let added = s.library.iter().find(|p| p.name == name).unwrap();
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
                .is_some_and(|r| r.failed)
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
