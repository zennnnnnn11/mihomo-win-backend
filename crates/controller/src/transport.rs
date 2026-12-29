use std::{future::Future, io, net::Ipv4Addr, num::NonZeroU16, sync::Arc, time::Duration};

use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request,
    body::{Body, Bytes},
    client::conn::http1,
    header::{AUTHORIZATION, CONTENT_TYPE, HOST, HeaderValue},
};
use hyper_util::rt::TokioIo;
use mihomo_contract::ipc::{MAX_RESPONSE_FRAME_SIZE, REQUEST_TIMEOUT};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::Mutex,
    time::timeout,
};

use crate::{ControllerError as Error, Result};

/// Open a new, authenticated transport for one HTTP exchange or WS session.
/// Pipe implementations must verify the server against the held child handle.
pub trait Connector: Send + Sync + 'static {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    fn connect(&self) -> impl Future<Output = io::Result<Self::Stream>> + Send;
}

pub struct Loopback(NonZeroU16);

impl Connector for Loopback {
    type Stream = TcpStream;

    async fn connect(&self) -> io::Result<Self::Stream> {
        TcpStream::connect((Ipv4Addr::LOCALHOST, self.0.get())).await
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// Covers connect, handshake, headers and the complete body.
    pub request: Duration,
    /// Maximum silence for periodic streams, plus the interval for connections.
    pub idle: Duration,
    /// Logs are event-driven. By default wait for a message, EOF or cancellation.
    pub log_idle: Option<Duration>,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            request: REQUEST_TIMEOUT,
            idle: Duration::from_secs(10),
            log_idle: None,
        }
    }
}

pub(crate) struct Shared<C> {
    pub(crate) connector: C,
    pub(crate) host: String,
    pub(crate) authorization: Option<HeaderValue>,
    pub(crate) reload: Mutex<()>,
}

/// Create one per child. Clones share the reload gate across tasks.
pub struct Client<C> {
    pub(crate) shared: Arc<Shared<C>>,
    pub(crate) timeouts: Timeouts,
}

impl<C> Clone for Client<C> {
    fn clone(&self) -> Self {
        Self {
            shared: self.shared.clone(),
            timeouts: self.timeouts,
        }
    }
}

impl Client<Loopback> {
    /// # Errors
    /// Rejects invalid bearer credentials.
    pub fn loopback(port: NonZeroU16, secret: &str) -> Result<Self> {
        Self::authenticated(Loopback(port), port, secret)
    }
}

impl<C: Connector> Client<C> {
    /// Use an injected named pipe without any authorization header.
    #[must_use]
    pub fn named_pipe(connector: C) -> Self {
        Self::new(connector, "localhost".into(), None)
    }

    /// Use an injected transport with the loopback host and a bearer secret.
    ///
    /// # Errors
    /// Rejects empty secrets, whitespace and invalid header characters.
    pub fn authenticated(connector: C, port: NonZeroU16, secret: &str) -> Result<Self> {
        if secret.is_empty() || !secret.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::InvalidRequest);
        }
        let mut bearer = HeaderValue::from_str(&format!("Bearer {secret}"))
            .map_err(|_| Error::InvalidRequest)?;
        bearer.set_sensitive(true);
        Ok(Self::new(
            connector,
            format!("127.0.0.1:{port}"),
            Some(bearer),
        ))
    }

    fn new(connector: C, host: String, authorization: Option<HeaderValue>) -> Self {
        Self {
            shared: Arc::new(Shared {
                connector,
                host,
                authorization,
                reload: Mutex::new(()),
            }),
            timeouts: Timeouts::default(),
        }
    }

    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    pub(crate) fn authorize<T>(&self, request: &mut Request<T>) {
        if let Some(bearer) = &self.shared.authorization {
            request.headers_mut().insert(AUTHORIZATION, bearer.clone());
        }
    }

    pub(crate) async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<Vec<u8>> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, &self.shared.host);
        let payload = if let Some(data) = body {
            builder = builder.header(CONTENT_TYPE, "application/json");
            serde_json::to_vec(&data).map_err(|_| Error::InvalidRequest)?
        } else {
            Vec::new()
        };
        let mut request = builder
            .body(Full::new(Bytes::from(payload)))
            .map_err(|_| Error::InvalidRequest)?;
        self.authorize(&mut request);
        timeout(self.timeouts.request, self.exchange(request))
            .await
            .map_err(|_| Error::Timeout)?
    }

    async fn exchange(&self, request: Request<Full<Bytes>>) -> Result<Vec<u8>> {
        let io = TokioIo::new(self.shared.connector.connect().await?);
        let (mut sender, connection) = http1::handshake(io).await?;
        let response = async {
            let response = sender.send_request(request).await?;
            let status = response.status();
            let mut body = response.into_body();
            let length = usize::try_from(body.size_hint().lower()).map_err(|_| Error::TooLarge)?;
            if length > MAX_RESPONSE_FRAME_SIZE {
                return Err(Error::TooLarge);
            }
            let mut data = Vec::with_capacity(length);
            while let Some(frame) = body.frame().await {
                if let Ok(chunk) = frame?.into_data() {
                    if chunk.len() > MAX_RESPONSE_FRAME_SIZE - data.len() {
                        return Err(Error::TooLarge);
                    }
                    data.extend_from_slice(&chunk);
                }
            }
            if !status.is_success() {
                return Err(Error::Status(status));
            }
            Ok(data)
        };
        // Drive Hyper in the request future. A timeout or cancellation drops the
        // stream even while waiting for headers. No detached driver survives.
        tokio::pin!(response);
        tokio::select! {
            result = &mut response => result,
            result = connection => {
                result?;
                response.await
            }
        }
    }
}
