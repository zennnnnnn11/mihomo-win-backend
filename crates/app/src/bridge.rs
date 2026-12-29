//! The only boundary between the foreground GPUI executor and Tokio.
//! Both channels retain just the latest value. No tick, lock held across
//! await, or dependency on a Tokio context on the window thread.
use mihomo_backend::{Backend, BackendConfig, SubscriptionUsage, lifecycle::BackendState};
use std::io;
use tokio::{
    runtime::{Builder, Runtime},
    sync::watch,
    task::JoinHandle,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) state: BackendState,
    pub(crate) port: Option<u16>,
    pub(crate) version: Option<String>,
    pub(crate) usage: Option<SubscriptionUsage>,
    pub(crate) profiles: Option<usize>,
}

impl Snapshot {
    pub(crate) fn empty(state: BackendState) -> Self {
        Self {
            state,
            port: None,
            version: None,
            usage: None,
            profiles: None,
        }
    }

    pub(crate) fn endpoint(&self) -> Option<String> {
        self.port.map(|port| format!("127.0.0.1:{port}"))
    }

    pub(crate) fn fraction(&self) -> f32 {
        let Some(usage) = self.usage.filter(|u| u.total > 0) else {
            return 0.;
        };
        let used = usage.upload.saturating_add(usage.download).min(usage.total);
        let basis_points = u128::from(used) * 10_000 / u128::from(usage.total);
        f32::from(u16::try_from(basis_points).unwrap_or_default()) / 10_000.
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Refresh,
    Shutdown,
}

struct Session {
    events: watch::Sender<Snapshot>,
    requests: watch::Receiver<Request>,
}

impl Session {
    async fn refresh_requested(&mut self) -> bool {
        self.requests.changed().await.is_ok()
            && *self.requests.borrow_and_update() == Request::Refresh
    }
}

trait Service: Send + 'static {
    fn run(self, session: Session) -> impl Future<Output = mihomo_backend::Result<()>> + Send;
}

struct Preview;

impl Service for Preview {
    async fn run(self, mut session: Session) -> mihomo_backend::Result<()> {
        loop {
            session.events.send_replace(Snapshot {
                state: BackendState::Ready,
                port: Some(7890),
                version: Some("1.19.36".into()),
                usage: Some(SubscriptionUsage {
                    upload: 4_000_000_000,
                    download: 64_400_000_000,
                    total: 200_000_000_000,
                    expire: 0,
                }),
                profiles: Some(3),
            });
            if !session.refresh_requested().await {
                return Ok(());
            }
        }
    }
}

struct Live;

impl Live {
    async fn open() -> mihomo_backend::Result<Backend> {
        let mut config = BackendConfig::discover()?;
        config.single_instance_name = Some("MihomoBackend".into());
        let mut backend = Backend::open(config).await?;
        backend.start_monitor()?;
        Ok(backend)
    }

    async fn snapshot(backend: &Backend, state: BackendState) -> Snapshot {
        let mut snapshot = Snapshot::empty(state);
        snapshot.profiles = backend.list_profiles().ok().map(|list| list.len());
        if let Ok(settings) = backend.settings() {
            if state == BackendState::Ready {
                snapshot.port = settings.active_port.map(std::num::NonZeroU16::get);
            }
            if let Some(name) = settings.active_profile {
                snapshot.usage = backend
                    .list_subscriptions()
                    .ok()
                    .and_then(|list| list.into_iter().find(|s| s.config == name))
                    .and_then(|s| s.usage);
            }
        }
        if state == BackendState::Ready {
            snapshot.version = backend.core_version().await.ok().map(|v| v.version);
        }
        snapshot
    }

    async fn observe(backend: &Backend, session: &mut Session) -> bool {
        let mut states = backend.backend_state();
        loop {
            let state = *states.borrow_and_update();
            // A disconnect or quit must preempt a slow version request.
            tokio::select! {
                biased;
                refresh = session.refresh_requested() => if !refresh {return false;},
                changed = states.changed() => if changed.is_err() {return false;},
                snapshot = Self::snapshot(backend,state) => {
                    session.events.send_replace(snapshot);
                    tokio::select! {
                        refresh = session.refresh_requested() => {
                            if !refresh {return false;}
                            if state == BackendState::Failed {return true;}
                        },
                        changed = states.changed() => if changed.is_err() {return false;},
                    }
                }
            }
        }
    }
}

impl Service for Live {
    async fn run(self, mut session: Session) -> mihomo_backend::Result<()> {
        loop {
            session
                .events
                .send_replace(Snapshot::empty(BackendState::Connecting));
            match Self::open().await {
                Ok(backend) => {
                    let restart = Self::observe(&backend, &mut session).await;
                    let result = backend.shutdown(false).await;
                    if !restart {
                        return result;
                    }
                }
                Err(error) => {
                    eprintln!("Meridian: {error}");
                    session
                        .events
                        .send_replace(Snapshot::empty(BackendState::Failed));
                    if !session.refresh_requested().await {
                        return Ok(());
                    }
                }
            }
        }
    }
}

pub(crate) struct Client {
    pub(crate) events: watch::Receiver<Snapshot>,
    requests: watch::Sender<Request>,
}

impl Client {
    pub(crate) fn refresh(&self) {
        self.requests.send_replace(Request::Refresh);
    }
}

pub(crate) struct BackendBridge {
    runtime: Runtime,
    worker: JoinHandle<mihomo_backend::Result<()>>,
    requests: watch::Sender<Request>,
}

impl BackendBridge {
    pub(crate) fn start(preview: bool) -> io::Result<(Self, Client)> {
        if preview {
            Self::spawn(Preview)
        } else {
            Self::spawn(Live)
        }
    }

    fn spawn(service: impl Service) -> io::Result<(Self, Client)> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("meridian-backend")
            .enable_all()
            .build()?;
        let (events, receiver) = watch::channel(Snapshot::empty(BackendState::Connecting));
        let (requests, commands) = watch::channel(Request::Refresh);
        let worker = runtime.spawn(service.run(Session {
            events,
            requests: commands,
        }));
        let client = Client {
            events: receiver,
            requests: requests.clone(),
        };
        Ok((
            Self {
                runtime,
                worker,
                requests,
            },
            client,
        ))
    }

    // Called after the GPUI loop returns, never from the render thread during a frame.
    pub(crate) fn shutdown(self) -> mihomo_backend::Result<()> {
        self.requests.send_replace(Request::Shutdown);
        self.runtime.block_on(self.worker)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_repeatable_and_drains_even_with_a_subscriber() {
        let (bridge, mut client) = BackendBridge::start(true).unwrap();
        bridge.runtime.block_on(async {
            client.events.changed().await.unwrap();
            let first = client.events.borrow_and_update().clone();
            assert_eq!(first.endpoint().as_deref(), Some("127.0.0.1:7890"));
            assert!((first.fraction() - 0.342).abs() < 1e-6);
            client.refresh();
            client.events.changed().await.unwrap();
            assert_eq!(*client.events.borrow(), first);
        });
        bridge.shutdown().unwrap();
    }

    #[test]
    fn unknown_and_over_quota_are_bounded() {
        let mut s = Snapshot::empty(BackendState::Offline);
        assert!(s.endpoint().is_none() && s.fraction().abs() < f32::EPSILON);
        s.usage = Some(SubscriptionUsage {
            upload: u64::MAX,
            download: 5,
            total: 1,
            expire: 0,
        });
        assert!((s.fraction() - 1.).abs() < f32::EPSILON);
    }
}
