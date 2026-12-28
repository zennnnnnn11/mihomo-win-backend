//! Snapshot receivers retain only the newest event. Logs retain a short window.
//! `RecvError::Lagged` reports loss. Dropping the last receiver cancels even a
//! pending handshake, interrupting the socket without waiting on a Close reply.

use std::time::Duration;

use async_tungstenite::{
    tokio::client_async_with_config,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use futures_util::StreamExt;
use mihomo_contract::{config::LogLevel, ipc::MAX_RESPONSE_FRAME_SIZE};
use tokio::{
    sync::broadcast::{self, Receiver, Sender},
    time::{Instant, sleep, timeout},
};

use crate::{
    Client, Connector, Result,
    model::{ConnectionIntervalMs, Connections, LogEntry, Memory, Traffic},
    wire,
};

const MIN_BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(8);

type Decoder<T> = fn(&[u8], bool) -> Result<Option<T>>;

impl<C: Connector> Client<C> {
    #[must_use]
    pub fn stream_traffic(&self) -> Receiver<Traffic> {
        self.subscribe("/traffic".into(), 1, Some(self.timeouts.idle), |data, _| {
            wire::traffic(data).map(Some)
        })
    }

    #[must_use]
    pub fn stream_memory(&self) -> Receiver<Memory> {
        self.subscribe(
            "/memory".into(),
            1,
            Some(self.timeouts.idle),
            |data, first| {
                let sample = wire::memory(data)?;
                Ok((!first || sample.in_use_bytes != 0).then_some(sample))
            },
        )
    }

    #[must_use]
    pub fn stream_connections(&self, interval: ConnectionIntervalMs) -> Receiver<Connections> {
        let ms = interval.get();
        self.subscribe(
            format!("/connections?interval={ms}"),
            1,
            Some(
                self.timeouts
                    .idle
                    .saturating_add(Duration::from_millis(ms.into())),
            ),
            |data, _| wire::connections(data).map(Some),
        )
    }

    #[must_use]
    pub fn stream_logs(&self, level: LogLevel) -> Receiver<LogEntry> {
        let level = match level {
            LogLevel::Silent => "silent",
            LogLevel::Error => "error",
            LogLevel::Warning => "warning",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
        };
        self.subscribe(
            format!("/logs?level={level}"),
            32,
            self.timeouts.log_idle,
            |data, _| wire::log(data).map(Some),
        )
    }

    fn subscribe<T: Clone + Send + 'static>(
        &self,
        path: String,
        capacity: usize,
        idle: Option<Duration>,
        decode: Decoder<T>,
    ) -> Receiver<T> {
        let client = self.clone();
        let (tx, rx) = broadcast::channel(capacity);
        tokio::spawn(async move {
            let mut backoff = MIN_BACKOFF;
            loop {
                let started = Instant::now();
                tokio::select! {
                    biased;
                    () = tx.closed() => break,
                    () = client.session(&path, &tx, idle, decode) => {}
                }
                if started.elapsed() >= Duration::from_secs(30) {
                    backoff = MIN_BACKOFF;
                }
                tracing::debug!(%path, ?backoff, "reconnecting controller stream");
                tokio::select! {
                    () = tx.closed() => break,
                    () = sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        });
        rx
    }

    async fn session<T: Clone>(
        &self,
        path: &str,
        tx: &Sender<T>,
        idle: Option<Duration>,
        decode: Decoder<T>,
    ) {
        let Ok(mut request) = format!("ws://{}{path}", self.shared.host).into_client_request()
        else {
            return;
        };
        self.authorize(&mut request);
        let config = WebSocketConfig::default()
            .max_frame_size(Some(MAX_RESPONSE_FRAME_SIZE))
            .max_message_size(Some(MAX_RESPONSE_FRAME_SIZE));
        let handshake = async {
            let io = self.shared.connector.connect().await.ok()?;
            client_async_with_config(request, io, Some(config))
                .await
                .ok()
        };
        let Ok(Some((mut ws, _))) = timeout(self.timeouts.request, handshake).await else {
            return;
        };
        let mut first = true;
        loop {
            let next = match idle {
                Some(limit) => timeout(limit, ws.next()).await.ok().flatten(),
                None => ws.next().await,
            };
            let Some(Ok(message)) = next else { break };
            match message {
                Message::Text(_) | Message::Binary(_) => {
                    let Ok(sample) = decode(&message.into_data(), first) else {
                        break;
                    };
                    first = false;
                    if let Some(item) = sample
                        && tx.send(item).is_err()
                    {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    }
}
