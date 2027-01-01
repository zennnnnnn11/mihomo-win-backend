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
    waiting: bool,
    download: tokio::sync::oneshot::Receiver<()>,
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
    fn refreshing(&self) -> bool {
        self.waiting
    }
    async fn changed(&mut self) -> Command {
        if !self.waiting {
            return std::future::pending().await;
        }
        (&mut self.download).await.unwrap();
        Command::RefreshDue
    }
    async fn execute(&mut self, command: Command) -> CommandResult {
        match command {
            Command::RefreshDue if !self.waiting => {
                self.waiting = true;
                Ok("fetching")
            }
            Command::RefreshDue => {
                self.waiting = false;
                assert!(self.due.take().is_some());
                self.refreshed = true;
                Err("部分订阅未能自动更新".into())
            }
            Command::ReloadCore => {
                self.due = Some(0);
                Ok("replanned")
            }
            _ => self.preview.execute(command).await,
        }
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
    release: Option<tokio::sync::oneshot::Sender<()>>,
    worker: JoinHandle<()>,
}
impl Harness {
    async fn new() -> Self {
        let (tx, requests) = mpsc::unbounded_channel();
        let (output, mut events) = mpsc::unbounded_channel();
        let (visible, inspect) = watch::channel(false);
        let mut session = Session {
            inspect,
            requests,
            events: output,
            running: watch::channel(false).0,
            samples: watch::channel(Metrics::default()).0,
        };
        let (release, download) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            let mut fixture = Fixture {
                preview: Preview::new(),
                due: None,
                refreshed: false,
                waiting: false,
                download,
            };
            serve(&mut fixture, &mut session).await;
        });
        assert!(matches!(events.recv().await, Some(Event::Snapshot(_))));
        Self {
            tx,
            events,
            visible,
            release: Some(release),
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
fn transient_only_cache_never_attributes_a_retired_download_to_a_new_source() {
    use mihomo_backend::{Error, SubscriptionError, SubscriptionRefreshIssue as Issue};
    let mut catalog = catalog::Catalog::default();
    let mut outcome = SubscriptionRefreshOutcome {
        config: "active.yaml".parse().unwrap(),
        error: None,
        summary: None,
        reloaded: false,
    };
    for (error, expected) in [
        (Error::Busy, Some(Issue::Busy)),
        (Error::StaleSubscription, Some(Issue::Stale)),
        (
            Error::SubscriptionReload(Box::new(Error::Disconnected)),
            Some(Issue::ReloadUnconfirmed),
        ),
        (Error::Subscription(SubscriptionError::HtmlResponse), None),
        (
            Error::Subscription(SubscriptionError::HttpStatus(403)),
            None,
        ),
    ] {
        outcome.error = Some(error.to_string());
        assert!(catalog.record_batch(std::slice::from_ref(&outcome)));
        assert_eq!(catalog.errors.get(&outcome.config).copied(), expected);
    }
}

#[test]
fn obsolete_scheduled_outcomes_leave_newer_card_state_alone() {
    use mihomo_backend::{Error, SubscriptionError, SubscriptionRefreshIssue as Issue};
    let mut catalog = catalog::Catalog::default();
    let mut item = SubscriptionRefreshOutcome {
        config: "active.yaml".parse().unwrap(),
        error: Some(Error::StaleSubscription.to_string()),
        summary: None,
        reloaded: false,
    };
    catalog.record_scheduled(&item);
    assert!(catalog.errors.is_empty());
    item.error = Some(Error::Busy.to_string());
    catalog.record_scheduled(&item);
    for error in [
        Error::StaleSubscription,
        Error::Subscription(SubscriptionError::Transport),
    ] {
        item.error = Some(error.to_string());
        catalog.record_scheduled(&item);
        assert_eq!(catalog.errors.get(&item.config), Some(&Issue::Busy));
    }
    item.error = None;
    catalog.record_scheduled(&item);
    assert!(catalog.errors.is_empty());
}

#[test]
fn batch_marks_and_clears_only_the_affected_sources() {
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
    assert!(catalog.record_batch(&[active.clone(), other.clone()]));
    assert!(!catalog.errors.contains_key(&active.config));
    assert_eq!(
        catalog.errors.get(&other.config),
        Some(&mihomo_backend::SubscriptionRefreshIssue::Unknown)
    );
    active.reloaded = false;
    assert!(!catalog.record_batch(&[active]));
    assert!(catalog.errors.contains_key(&other.config));
    other.error = None;
    assert!(!catalog.record_batch(&[other]));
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
    // A slow network response must not block a foreground command, start
    // the same batch twice or clear the user's pending state.
    h.tx.send(Some(Command::RefreshRules)).unwrap();
    assert!(matches!(h.next().await, Event::Catalogues(_)));
    assert!(matches!(h.next().await, Event::Done(Ok(_))));
    h.quiet().await;
    h.release.take().unwrap().send(()).unwrap();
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

#[tokio::test(start_paused = true)]
async fn shutdown_accepts_queued_commands_then_drops_an_unfinished_download() {
    let mut h = Harness::new().await;
    h.tx.send(Some(Command::ReloadCore)).unwrap();
    assert!(matches!(h.next().await, Event::Snapshot(_)));
    assert!(matches!(h.next().await, Event::Done(Ok(_))));
    assert!(matches!(
        h.next().await,
        Event::Background(Background::RefreshDue)
    ));
    h.tx.send(Some(Command::RefreshRules)).unwrap();
    h.tx.send(None).unwrap();
    assert!(matches!(h.next().await, Event::Catalogues(_)));
    assert!(matches!(h.next().await, Event::Done(Ok(_))));
    timeout(Duration::from_secs(1), h.worker)
        .await
        .unwrap()
        .unwrap();
    assert!(h.release.unwrap().is_closed());
}
