//! Power transitions are ordered. Network bursts use one outstanding wakeup.

mod registration;
mod session;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, mpsc},
    time::{Instant, sleep_until},
};

pub use registration::Monitor;
pub use session::SessionMonitor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Suspended,
    Resumed,
    NetworkChanged,
    RecoveryDue,
}

struct Signals {
    power: mpsc::UnboundedSender<Event>,
    network: Arc<Notify>,
    display_off: AtomicBool,
}

impl Signals {
    fn display_changed(&self, state: u32) {
        // The registration baseline can arm the next wake, but cannot itself signal one.
        match state {
            0 => self.display_off.store(true, Ordering::Relaxed),
            1 | 2 if self.display_off.swap(false, Ordering::Relaxed) => self.network.notify_one(),
            _ => {}
        }
    }
}

pub struct Events {
    power: mpsc::UnboundedReceiver<Event>,
    network: Arc<Notify>,
    suspended: bool,
    burst: Option<(Instant, Instant)>,
}

fn channel() -> (Signals, Events) {
    let (tx, rx) = mpsc::unbounded_channel();
    let network = Arc::new(Notify::new());
    (
        Signals {
            power: tx,
            network: network.clone(),
            display_off: AtomicBool::new(false),
        },
        Events {
            power: rx,
            network,
            suspended: false,
            burst: None,
        },
    )
}

impl Events {
    /// Returns immediate events and one recovery wakeup after 2 s quiet or 10 s total.
    /// Ends when the registration is dropped. No timer runs during suspend.
    pub async fn next(&mut self) -> Option<Event> {
        let deadline = self.burst.map(|(_, due)| due);
        let event = tokio::select! {
            biased;
            power = self.power.recv() => power?,
            () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => Event::RecoveryDue,
            () = self.network.notified() => Event::NetworkChanged,
        };
        match event {
            Event::Suspended => {
                self.suspended = true;
                self.burst = None;
            }
            Event::RecoveryDue => self.burst = None,
            Event::Resumed | Event::NetworkChanged => {
                if event == Event::Resumed {
                    self.suspended = false;
                }
                if !self.suspended {
                    let now = Instant::now();
                    let start = self.burst.map_or(now, |(start, _)| start);
                    self.burst = Some((
                        start,
                        (now + Duration::from_secs(2)).min(start + Duration::from_secs(10)),
                    ));
                }
            }
        }
        Some(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{advance, timeout};

    #[tokio::test(start_paused = true)]
    async fn only_display_wake_requests_inspection() {
        for baseline in [0, 1, 2] {
            let (tx, mut events) = channel();
            tx.display_changed(baseline);
            let quiet = Duration::from_secs(1);
            assert!(timeout(quiet, events.next()).await.is_err());
            if baseline == 0 {
                tx.display_changed(1);
                assert_eq!(events.next().await, Some(Event::NetworkChanged));
                assert_eq!(events.next().await, Some(Event::RecoveryDue));
            }
            for wake in [1, 2] {
                tx.display_changed(0);
                tx.display_changed(0);
                tx.display_changed(99);
                assert!(timeout(quiet, events.next()).await.is_err());
                tx.display_changed(wake);
                assert_eq!(events.next().await, Some(Event::NetworkChanged));
                tx.display_changed(2);
                tx.display_changed(1);
                assert_eq!(events.next().await, Some(Event::RecoveryDue));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn recovery_waits_for_quiet_and_cancels_on_suspend() {
        let (tx, mut events) = channel();
        tx.network.notify_one();
        assert_eq!(events.next().await, Some(Event::NetworkChanged));
        assert!(tx.power.send(Event::Suspended).is_ok());
        assert_eq!(events.next().await, Some(Event::Suspended));
        tx.network.notify_one();
        assert_eq!(events.next().await, Some(Event::NetworkChanged));
        assert!(events.burst.is_none());
        advance(Duration::from_secs(20)).await;
        assert!(tx.power.send(Event::Resumed).is_ok());
        assert_eq!(events.next().await, Some(Event::Resumed));
        advance(Duration::from_secs(1)).await;
        tx.network.notify_one();
        assert_eq!(events.next().await, Some(Event::NetworkChanged));
        let before = Instant::now();
        assert_eq!(events.next().await, Some(Event::RecoveryDue));
        assert_eq!(before.elapsed(), Duration::from_secs(2));
        drop(tx);
        assert_eq!(events.next().await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn continuous_changes_never_starve_recovery() {
        let (tx, mut events) = channel();
        let start = Instant::now();
        for _ in 0..10 {
            tx.network.notify_one();
            assert_eq!(events.next().await, Some(Event::NetworkChanged));
            advance(Duration::from_secs(1)).await;
        }
        tx.network.notify_one();
        assert_eq!(events.next().await, Some(Event::RecoveryDue));
        assert_eq!(start.elapsed(), Duration::from_secs(10));
    }
}
