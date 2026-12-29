use crate::{
    Error, ErrorCode, Result,
    windows::{LoopbackStatus, ServiceStatus},
};
use mihomo_contract::ipc::{
    self, Envelope, FRAME_TIMEOUT, FrameError, REQUEST_TIMEOUT, Request, Response, Session,
    SessionError, StreamEvent, StreamTopic, read_frame, write_frame,
};
use mihomo_platform::pipe;
use serde::Serialize;
use std::{
    future::Future,
    num::NonZeroU64,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Mutex, watch},
    time::{Instant, sleep, timeout},
};

/// A connection must authenticate its peer before returning a byte stream.
pub trait ServiceTransport: Send + Sync + 'static {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    fn connect(&self) -> impl Future<Output = Result<Self::Stream>> + Send;
}

pub(crate) struct NamedPipe {
    pub(crate) service: String,
    pub(crate) name: String,
}

impl ServiceTransport for NamedPipe {
    type Stream = tokio::net::windows::named_pipe::NamedPipeClient;
    async fn connect(&self) -> Result<Self::Stream> {
        loop {
            match pipe::connect_service_at(&self.service, &self.name) {
                Err(e) if pipe::busy(&e) => {
                    sleep(Duration::from_millis(25)).await;
                }
                result => return result.map_err(Error::from),
            }
        }
    }
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type Connect = Pin<Box<dyn Future<Output = Result<Box<dyn Io>>> + Send>>;

/// Opaque, process-local capability. Only the latest list on the issuing pipe is valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AppContainerId {
    epoch: u64,
    wire: ipc::AppContainerId,
}

#[derive(Clone, Debug, Serialize)]
pub struct LoopbackEntry {
    #[serde(skip)]
    pub id: AppContainerId,
    pub status: LoopbackStatus,
}

pub(crate) struct Connection {
    io: Box<dyn Io>,
    session: Session,
    sequence: u64,
    last: Instant,
    epoch: u64,
}

impl Connection {
    async fn exchange(&mut self, request: Request) -> Result<Response> {
        let budget = if request == Request::Hello {
            FRAME_TIMEOUT
        } else if request.timeout() > REQUEST_TIMEOUT {
            request.timeout() + FRAME_TIMEOUT
        } else {
            REQUEST_TIMEOUT
        };
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(SessionError::RequestId)?;
        let id = NonZeroU64::new(self.sequence).ok_or(SessionError::RequestId)?;
        let frame = Envelope::new(id, request);
        self.session.on_request(&frame)?;
        write_frame(&mut self.io, &frame).await?;
        let reply = read_frame::<Response>(&mut self.io, budget)
            .await?
            .ok_or(Error::Disconnected)?;
        self.session.on_response(&reply)?;
        self.last = Instant::now();
        match reply.body {
            Response::Error(code) => Err(code.into()),
            body => Ok(body),
        }
    }

    pub(crate) async fn next(&mut self, topic: StreamTopic) -> Result<StreamEvent> {
        let budget = match topic {
            StreamTopic::LifecycleEvents | StreamTopic::Logs { .. } => Duration::MAX,
            StreamTopic::Connections { interval } => {
                Duration::from_millis(u64::from(interval.get())) + REQUEST_TIMEOUT
            }
            _ => REQUEST_TIMEOUT,
        };
        let event = read_frame::<StreamEvent>(&mut self.io, budget)
            .await?
            .ok_or(Error::Disconnected)?;
        self.session.on_event(&event)?;
        Ok(event.body)
    }
}

pub(crate) struct Rpc {
    connect: Box<dyn Fn() -> Connect + Send + Sync>,
    slot: Mutex<Option<Connection>>,
    pub(crate) lost: watch::Sender<()>,
}

fn read_only(request: &Request) -> bool {
    matches!(
        request,
        Request::Status
            | Request::GetCoreVersion
            | Request::GetProxies
            | Request::GetGroups
            | Request::GetRuleProviders
            | Request::GetProxyProviders
            | Request::GetRules
            | Request::GetConnections
            | Request::GetFirewallStatus
            | Request::ListUwpLoopback
            | Request::GetCapabilities
            | Request::GetUpdateStatus
    )
}

impl Error {
    fn transport_loss(&self) -> bool {
        matches!(
            self,
            Self::Disconnected
                | Self::Frame(
                    FrameError::Io(_)
                        | FrameError::TruncatedHeader
                        | FrameError::TruncatedPayload { .. }
                        | FrameError::Timeout
                )
        )
    }
}

impl Rpc {
    pub(crate) fn new(transport: impl ServiceTransport) -> Self {
        let transport = Arc::new(transport);
        Self {
            connect: Box::new(move || {
                let transport = transport.clone();
                Box::pin(async move { Ok(Box::new(transport.connect().await?) as Box<dyn Io>) })
            }),
            slot: Mutex::new(None),
            lost: watch::channel(()).0,
        }
    }

    async fn open(&self) -> Result<Connection> {
        let io = timeout(FRAME_TIMEOUT, (self.connect)())
            .await
            .map_err(|_| FrameError::Timeout)??;
        let mut c = Connection {
            io,
            session: Session::default(),
            sequence: 0,
            last: Instant::now(),
            epoch: 0,
        };
        c.exchange(Request::Hello).await?;
        Ok(c)
    }

    pub(crate) async fn subscribe(&self, topic: StreamTopic) -> Result<Connection> {
        let mut c = self.open().await?;
        c.exchange(Request::Subscribe { topic }).await?;
        Ok(c)
    }

    pub(crate) async fn call(&self, request: Request) -> Result<Response> {
        self.control(request, None).await.map(|(r, _)| r)
    }

    async fn control(&self, request: Request, required: Option<u64>) -> Result<(Response, u64)> {
        static EPOCH: AtomicU64 = AtomicU64::new(1);
        let mut slot = self.slot.lock().await;
        let read = read_only(&request);
        let mut retry = read;
        loop {
            if slot.as_ref().is_some_and(|c| {
                c.last.elapsed() >= FRAME_TIMEOUT.saturating_sub(Duration::from_millis(250))
            }) {
                *slot = None;
            }
            if required.is_some_and(|epoch| slot.as_ref().is_none_or(|c| c.epoch != epoch)) {
                return Err(Error::StaleAppContainer);
            }
            // Cancellation drops the in-flight transport. Only a verified, complete
            // response may return a connection to the shared slot.
            let mut c = match slot.take() {
                Some(c) => c,
                None => self.open().await.inspect_err(|_| {
                    self.lost.send_replace(());
                })?,
            };
            if request == Request::ListUwpLoopback {
                // New pipes start without capabilities. Never recycle an epoch,
                // even across different Backend objects or repeated wire IDs.
                c.epoch = EPOCH
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                    .map_err(|_| SessionError::RequestId)?;
            }
            let result = c.exchange(request.clone()).await;
            if matches!(result, Err(Error::Service(ErrorCode::ResponseTooLarge))) {
                c.epoch = 0;
            }
            let epoch = c.epoch;
            match result {
                Ok(_) | Err(Error::Service(_)) => {
                    if !c.session.is_closed() {
                        *slot = Some(c);
                    }
                    return result.map(|r| (r, epoch));
                }
                Err(e) => {
                    self.lost.send_replace(());
                    if retry && e.transport_loss() {
                        retry = false;
                        continue;
                    }
                    return Err(
                        if read
                            || matches!(
                                e,
                                Error::Frame(FrameError::TooLarge {
                                    limit: ipc::MAX_REQUEST_FRAME_SIZE
                                })
                            )
                        {
                            e
                        } else {
                            Error::Ambiguous(Box::new(e))
                        },
                    );
                }
            }
        }
    }

    pub(crate) async fn list(&self) -> Result<Vec<LoopbackEntry>> {
        let (Response::UwpLoopback(entries), epoch) =
            self.control(Request::ListUwpLoopback, None).await?
        else {
            return Err(SessionError::WrongResponse.into());
        };
        Ok(entries
            .into_iter()
            .map(|e| LoopbackEntry {
                id: AppContainerId { epoch, wire: e.id },
                status: e.status,
            })
            .collect())
    }

    pub(crate) async fn exempt(&self, id: AppContainerId, exempt: bool) -> Result<()> {
        self.control(
            Request::SetUwpLoopbackExemption {
                id: id.wire,
                exempt,
            },
            Some(id.epoch),
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn status(&self, request: Request) -> Result<ServiceStatus> {
        match self.call(request).await? {
            Response::Status(status) => Ok(status),
            _ => Err(SessionError::WrongResponse.into()),
        }
    }
}
