use super::*;
use crate::bridge::{
    preview::Preview,
    worker::{Progress, Schedule, unix_ms},
};
use mihomo_backend::{
    SubscriptionRefreshOutcome,
    update::{UpdateFailure, UpdateStage},
};
use tokio::time::advance;

// An injected due batch and the real preview update state machine run in
// the production request loop, without GPUI, filesystem, network or Win32.
struct Fixture {
    preview: Preview,
    due: Option<u64>,
    refreshed: bool,
}
impl Service for Fixture {
    fn catalogues(&self) -> Option<Catalogues> {
        Some(Catalogues {
            nodes: Arc::default(),
            rules: Arc::default(),
            providers: providers::Providers::default(),
        })
    }
    fn next_due(&self) -> Option<u64> {
        self.due
    }
    async fn execute(&mut self, command: Command) -> Outcome {
        match command {
            Command::RefreshDue => {
                assert!(self.due.take().is_some());
                self.refreshed = true;
                Err("部分订阅未能自动更新")
            }
            Command::ReloadCore => {
                self.due = Some(0);
                Ok("replanned")
            }
            _ => self.preview.execute(command).await,
        }
    }
    async fn changed(&mut self) {
        std::future::pending::<()>().await;
    }
    async fn progress(&mut self) -> Progress {
        self.preview.progress().await
    }
    async fn snapshot(&mut self) -> Snapshot {
        let mut snapshot = self.preview.snapshot().await;
        if self.refreshed {
            snapshot.version = Some("new".into());
        }
        snapshot
    }
}

struct Harness {
    tx: mpsc::UnboundedSender<Option<Command>>,
    events: mpsc::UnboundedReceiver<Event>,
    visible: watch::Sender<bool>,
    _stop: tokio::sync::oneshot::Sender<()>,
    worker: JoinHandle<()>,
}
impl Harness {
    async fn new() -> Self {
        let (tx, requests) = mpsc::unbounded_channel();
        let (output, mut events) = mpsc::unbounded_channel();
        let (visible, inspect) = watch::channel(false);
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let mut session = Session {
            inspect,
            shutdown,
            requests,
            events: output,
            running: watch::channel(false).0,
            samples: watch::channel(Metrics::default()).0,
        };
        let worker = tokio::spawn(async move {
            let mut fixture = Fixture {
                preview: Preview::new(),
                due: None,
                refreshed: false,
            };
            serve(&mut fixture, &mut session).await;
        });
        assert!(matches!(events.recv().await, Some(Event::Snapshot(_))));
        Self {
            tx,
            events,
            visible,
            _stop: stop,
            worker,
        }
    }
    async fn quiet(&mut self) {
        tokio::task::yield_now().await;
        advance(Duration::from_secs(3600)).await;
        tokio::task::yield_now().await;
        assert!(matches!(
            self.events.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }
    async fn next(&mut self) -> Event {
        timeout(Duration::from_secs(3), self.events.recv())
            .await
            .unwrap()
            .unwrap()
    }
    async fn stop(self) {
        self.tx.send(None).unwrap();
        self.worker.await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn controller_changes_only_publish_affected_state() {
    let mut h = Harness::new().await;
    h.tx.send(Some(Command::RefreshRules)).unwrap();
    assert!(matches!(h.next().await, Event::Catalogues(_)));
    assert!(matches!(h.next().await, Event::Done(Ok(_))));

    h.tx.send(Some(Command::CloseAllConnections)).unwrap();
    assert!(matches!(h.next().await, Event::Done(Ok(_))));

    h.tx.send(Some(Command::Refresh)).unwrap();
    assert!(matches!(h.next().await, Event::Snapshot(_)));
    assert!(matches!(h.next().await, Event::Done(Ok(_))));
    h.stop().await;
}

#[test]
fn earliest_backend_deadline_and_no_immediate_loop_on_failure() {
    let mut schedule = Schedule::default();
    let now = unix_ms();
    schedule.plan([now + 5000, now - 1, now + 300].into_iter());
    assert_eq!(schedule.next, Some(now - 1));
    schedule.retry(now);
    schedule.plan([now - 1, now + 300].into_iter());
    assert_eq!(schedule.next, Some(now + 300));
    schedule.plan([now - 1].into_iter());
    assert!(schedule.next.is_some_and(|when| when >= now + 900_000));
    schedule.plan(std::iter::empty());
    assert_eq!(schedule.next, None);
    schedule.plan([u64::MAX].into_iter());
    assert_eq!(schedule.next, Some(u64::MAX));
}

#[test]
fn active_reload_and_partial_failure_are_independent() {
    let mut catalog = catalog::Catalog::default();
    let mut active = SubscriptionRefreshOutcome {
        config: "active.yaml".parse().unwrap(),
        error: None,
        summary: None,
        reloaded: true,
    };
    let mut other = SubscriptionRefreshOutcome {
        config: "other.yaml".parse().unwrap(),
        error: Some("offline".into()),
        summary: None,
        reloaded: false,
    };
    assert_eq!(
        catalog.record_batch(&[active.clone(), other.clone()]),
        (true, true)
    );
    assert!(catalog.errors.contains(&other.config));
    active.reloaded = false;
    assert_eq!(catalog.record_batch(&[active]), (false, false));
    assert!(catalog.errors.contains(&other.config));
    other.error = None;
    assert_eq!(catalog.record_batch(&[other]), (false, false));
    assert!(catalog.errors.is_empty());
}

#[tokio::test(start_paused = true)]
async fn tray_sleeps_until_replanned_and_due_never_acknowledges_a_manual_action() {
    let mut h = Harness::new().await;
    h.quiet().await;
    h.tx.send(Some(Command::ReloadCore)).unwrap();
    assert!(matches!(h.next().await, Event::Snapshot(_)));
    assert!(matches!(h.next().await, Event::Done(Ok("replanned"))));
    assert!(matches!(
        h.next().await,
        Event::Background(Background::RefreshDue)
    ));
    assert!(matches!(
        h.next().await,
        Event::Background(Background::Idle)
    ));
    assert!(matches!(h.next().await, Event::Snapshot(s) if s.version.as_deref() == Some("new")));
    assert!(matches!(h.next().await, Event::Warning(_)));
    h.quiet().await;
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn preview_mrs_only_advances_in_visible_preferences_or_by_manual_refresh() {
    let mut h = Harness::new().await;
    let asset = Asset::Mrs {
        key: "geo_CN-4".parse().unwrap(),
    };
    h.tx.send(Some(Command::TriggerUpdate(asset.clone())))
        .unwrap();
    assert!(
        matches!(h.next().await, Event::Snapshot(s) if s.update.as_ref().is_some_and(|p| p.asset == asset))
    );
    assert!(matches!(h.next().await, Event::Done(Ok(_))));
    h.quiet().await;
    h.visible.send_replace(true);
    assert!(matches!(
        h.next().await,
        Event::Progress(Some(UpdateProgress {
            stage: UpdateStage::Downloading {
                received_bytes: 25,
                ..
            },
            ..
        }))
    ));
    h.visible.send_replace(false);
    h.quiet().await;
    h.tx.send(Some(Command::RefreshUpdateStatus)).unwrap();
    assert!(matches!(
        h.next().await,
        Event::Progress(Some(UpdateProgress {
            stage: UpdateStage::Downloading {
                received_bytes: 50,
                ..
            },
            ..
        }))
    ));
    assert!(matches!(h.next().await, Event::Done(Ok(_))));
    h.visible.send_replace(true);
    for index in 0..5 {
        let Event::Progress(Some(progress)) = h.next().await else {
            panic!("unexpected reply")
        };
        assert_eq!(progress.asset, asset);
        assert_eq!(progress.stage == UpdateStage::Complete, index == 4);
    }
    h.quiet().await;
    h.stop().await;
}

#[test]
fn failed_and_missing_assets_have_no_timer() {
    let failed = UpdateProgress {
        asset: Asset::GeoIp,
        stage: UpdateStage::Failed {
            reason: UpdateFailure::Install,
        },
    };
    assert!(worker::next_check(Some(&failed)).is_none());
    assert!(worker::next_check(None).is_none());
}
