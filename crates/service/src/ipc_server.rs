//! Session framing and per-connection capabilities. No token or impersonation
//! guard is held across an await. Stream writes never run on the actor.
pub(crate) mod uwp;

use crate::{controller::Rpc, core::ChildPipe, policy::Context, supervisor::Handle};
use mihomo_contract::{
    controller::{Connections, LogEntry, Memory, Traffic},
    ipc::{
        AppContainerId, Envelope, ErrorCode as Error, FRAME_TIMEOUT, FrameError, LoopbackEntry,
        Request, RequestId, Response, Session, StreamEvent, StreamTopic, read_frame, write_frame,
    },
    lifecycle::CoreState,
    windows::LoopbackStatus,
};
use mihomo_controller::Client;
use mihomo_platform::pipe::{self, Listener};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    sync::{
        Semaphore,
        broadcast::{Receiver, error::RecvError},
        watch,
    },
    task::JoinSet,
    time::{self, Instant, timeout},
};

const CONNECTIONS: usize = pipe::MAX_INSTANCES;

struct Limiter {
    since: Instant,
    count: u32,
}

impl Limiter {
    fn take(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.since) >= Duration::from_secs(10) {
            self.since = now;
            self.count = 0;
        }
        if self.count >= 30 {
            return false;
        }
        self.count += 1;
        true
    }
}

struct Limits {
    mutations: Mutex<Limiter>,
    streams: Semaphore,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            mutations: Mutex::new(Limiter {
                since: Instant::now(),
                count: 0,
            }),
            streams: Semaphore::new(CONNECTIONS - 2),
        }
    }
}

fn mutates(req: &Request) -> bool {
    !matches!(
        req,
        Request::Hello
            | Request::Status
            | Request::GetCoreVersion
            | Request::GetProxies
            | Request::GetGroups
            | Request::GetRuleProviders
            | Request::GetProxyProviders
            | Request::GetRules
            | Request::GetConnections
            | Request::GetFirewallStatus
            | Request::ListUwpLoopback // Dedicated worker limit shared with UWP writes.
            | Request::GetCapabilities
            | Request::GetUpdateStatus
            | Request::Subscribe { .. }
    )
}

enum Feed {
    Lifecycle(Receiver<CoreState>),
    Traffic(Receiver<Traffic>),
    Memory(Receiver<Memory>),
    Connections(Receiver<Connections>),
    Logs(Receiver<LogEntry>),
}

async fn latest<T: Clone>(rx: &mut Receiver<T>) -> Result<T, RecvError> {
    loop {
        match rx.recv().await {
            Err(RecvError::Lagged(_)) => {}
            result => return result,
        }
    }
}

impl Feed {
    async fn next(&mut self) -> Result<StreamEvent, RecvError> {
        match self {
            Self::Lifecycle(rx) => rx.recv().await.map(StreamEvent::Lifecycle),
            Self::Traffic(rx) => latest(rx).await.map(StreamEvent::Traffic),
            Self::Memory(rx) => latest(rx).await.map(StreamEvent::Memory),
            Self::Connections(rx) => latest(rx).await.map(StreamEvent::Connections),
            Self::Logs(rx) => rx.recv().await.map(StreamEvent::Log),
        }
    }
}

struct Subscription {
    feed: Feed,
    generation: Option<watch::Receiver<Option<Client<ChildPipe>>>>,
}

impl Subscription {
    async fn next(&mut self) -> Option<StreamEvent> {
        if let Some(generation) = &mut self.generation {
            tokio::select! {
                biased;
                _ = generation.changed() => None,
                event = self.feed.next() => event.ok(),
            }
        } else {
            self.feed.next().await.ok()
        }
    }

    async fn forward<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        io: &mut S,
        id: RequestId,
        session: &mut Session,
        mut authorized: impl FnMut(&S) -> bool,
    ) {
        let mut check = time::interval(Duration::from_secs(1));
        loop {
            let event = tokio::select! {
                biased;
                _ = io.read_u8() => break, // EOF, transport failure or prohibited RPC
                _ = check.tick() => {
                    if !authorized(io) { break; }
                    continue;
                }
                event = self.next() => event,
            };
            let Some(event) = event else { break };
            let frame = Envelope::new(id, event);
            if !authorized(io)
                || session.on_event(&frame).is_err()
                || write_frame(io, &frame).await.is_err()
            {
                break;
            }
        }
    }
}

trait Backend {
    async fn request(&self, request: Request) -> Rpc;
    async fn list(&self) -> Result<Vec<LoopbackStatus>, Error>;
    async fn exempt(&self, sid: String, value: bool) -> Rpc;
    fn subscribe(&self, topic: StreamTopic) -> Result<Subscription, Error>;
}

struct Service {
    handle: Handle,
    ctx: Arc<Context>,
    uwp: uwp::Workers,
}

impl Backend for Service {
    async fn request(&self, request: Request) -> Rpc {
        match request {
            Request::GetCapabilities => Ok(Response::Capabilities(self.ctx.policy.capabilities())),
            other => self.handle.request(other).await,
        }
    }
    async fn list(&self) -> Result<Vec<LoopbackStatus>, Error> {
        self.uwp.list().await
    }
    async fn exempt(&self, sid: String, value: bool) -> Rpc {
        if !self.ctx.policy.allow_uwp_loopback {
            return Err(Error::AccessDenied);
        }
        self.uwp.set(sid, value).await?;
        Ok(Response::Applied)
    }
    fn subscribe(&self, topic: StreamTopic) -> Result<Subscription, Error> {
        let mut generation = self.handle.clients.clone();
        let current = generation.borrow_and_update().clone();
        let client = || current.as_ref().ok_or(Error::InvalidState);
        let feed = match topic {
            StreamTopic::LifecycleEvents => Feed::Lifecycle(self.handle.events.subscribe()),
            StreamTopic::Traffic => Feed::Traffic(client()?.stream_traffic()),
            StreamTopic::Memory => Feed::Memory(client()?.stream_memory()),
            StreamTopic::Connections { interval } => {
                Feed::Connections(client()?.stream_connections(interval))
            }
            StreamTopic::Logs { level } => Feed::Logs(client()?.stream_logs(level)),
        };
        Ok(Subscription {
            feed,
            generation: (topic != StreamTopic::LifecycleEvents).then_some(generation),
        })
    }
}

#[derive(Default)]
struct Capabilities(HashMap<AppContainerId, String>);

impl Capabilities {
    async fn dispatch(&mut self, backend: &impl Backend, request: Request) -> Rpc {
        match request {
            Request::Hello => Ok(Response::Hello),
            Request::ListUwpLoopback => {
                static NEXT: AtomicU64 = AtomicU64::new(1);
                self.0.clear();
                let mut entries = Vec::new();
                for status in backend.list().await? {
                    let n = NEXT
                        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                        .map_err(|_| Error::Internal)?;
                    let id = AppContainerId(NonZeroU64::new(n).ok_or(Error::Internal)?);
                    self.0.insert(id, status.app_container_sid.clone());
                    entries.push(LoopbackEntry { id, status });
                }
                Ok(Response::UwpLoopback(entries))
            }
            Request::SetUwpLoopbackExemption { id, exempt } => {
                let sid = self.0.get(&id).ok_or(Error::InvalidRequest)?;
                backend.exempt(sid.clone(), exempt).await
            }
            other => backend.request(other).await,
        }
    }
}

async fn connection<S: AsyncRead + AsyncWrite + Unpin>(
    mut io: S,
    backend: &impl Backend,
    limits: &Limits,
    mut authorize: impl FnMut(&S) -> bool,
) {
    let mut session = Session::default();
    let mut apps = Capabilities::default();
    loop {
        let request = match read_frame::<Request>(&mut io, FRAME_TIMEOUT).await {
            Ok(Some(frame)) => frame,
            Err(FrameError::VersionMismatch { id, .. }) => {
                let code = if authorize(&io) {
                    Error::VersionMismatch
                } else {
                    Error::AccessDenied
                };
                let _ = write_frame(&mut io, &Envelope::new(id, Response::Error(code))).await;
                return;
            }
            _ => return,
        };
        let allowed = authorize(&io);
        let id = request.id;
        if session.on_request(&request).is_err() {
            let _ = write_frame(
                &mut io,
                &Envelope::new(id, Response::Error(Error::InvalidRequest)),
            )
            .await;
            return;
        }
        let mut stream = None;
        let response = if !allowed {
            Response::Error(Error::AccessDenied)
        } else if mutates(&request.body)
            && !limits
                .mutations
                .lock()
                .is_ok_and(|mut l| l.take(Instant::now()))
        {
            Response::Error(Error::Busy)
        } else if let Request::Subscribe { topic } = request.body {
            match limits
                .streams
                .try_acquire()
                .map_err(|_| Error::Busy)
                .and_then(|permit| backend.subscribe(topic).map(|feed| (permit, feed)))
            {
                Ok(pair) => {
                    stream = Some(pair);
                    Response::Subscribed
                }
                Err(e) => Response::Error(e),
            }
        } else {
            let Ok(result) =
                timeout(request.body.timeout(), apps.dispatch(backend, request.body)).await
            else {
                return;
            };
            result.unwrap_or_else(Response::Error)
        };
        let frame = Envelope::new(id, response);
        if session.on_response(&frame).is_err() {
            return;
        }
        match write_frame(&mut io, &frame).await {
            Ok(()) => {}
            Err(FrameError::TooLarge { .. }) => {
                apps.0.clear();
                if write_frame(
                    &mut io,
                    &Envelope::new(id, Response::Error(Error::ResponseTooLarge)),
                )
                .await
                .is_err()
                {
                    return;
                }
            }
            Err(_) => return,
        }
        if session.is_closed() {
            return;
        }
        if let Some((_permit, mut feed)) = stream {
            feed.forward(&mut io, id, &mut session, authorize).await;
            return;
        }
    }
}

pub(crate) async fn serve(
    mut listener: Listener,
    ctx: Arc<Context>,
    handle: Handle,
) -> crate::Result<()> {
    let backend = Arc::new(Service {
        handle,
        ctx,
        uwp: uwp::Workers::default(),
    });
    // There is exactly one enrolled SID in this service. All its connections
    // share these counters, including across logon changes and reconnects.
    let limits = Arc::new(Limits::default());
    let mut clients = JoinSet::new();
    loop {
        let count = clients.len();
        tokio::select! {
            completed = clients.join_next(), if count > 0 => {
                // Even completed tasks retain their instance until joined.
                // Release one before replacing a saturated listener.
                drop(completed);
                listener.replenish()?;
            }
            server = listener.accept_with_capacity(count + 1 < CONNECTIONS), if count < CONNECTIONS => {
                let mut server = match server {
                    Err(mihomo_platform::Error::Io(e)) if pipe::disconnected(&e) => continue,
                    result => result?,
                };
                let backend = backend.clone();
                let limits = limits.clone();
                clients.spawn(async move {
                    let policy = &backend.ctx.policy;
                    let mut logon = None;
                    connection(&mut server, &*backend, &limits, |server| {
                        let Ok(identity) = pipe::authenticate(server) else { return false };
                        let Some(session) = policy.session_mode.resolve() else { return false };
                        if identity.authorize(&policy.owner_sid, session, logon.as_deref()).is_err() {
                            return false;
                        }
                        logon = Some(identity.logon_sid);
                        true
                    }).await;
                    server
                });
            }
        }
    }
}

#[cfg(test)]
mod tests;
