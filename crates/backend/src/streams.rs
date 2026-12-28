use crate::{
    Backend, Error, ErrorCode, Result, WinInetBackend,
    config::LogLevel,
    controller::{ConnectionIntervalMs, Connections, LogEntry, Memory, Traffic},
    lifecycle::CoreState,
    rpc::Rpc,
};
use mihomo_contract::ipc::{StreamEvent, StreamTopic};
use std::{sync::Arc, time::Duration};
use tokio::{sync::broadcast, time::sleep};

#[derive(Clone)]
pub(crate) enum Signal<T> {
    Connected,
    Sample(T),
    Lost,
    Rejected(ErrorCode),
}

/// One authenticated connection per subscription. Dropping the receiver
/// cancels even a quiet log read, a pending hello, or a reconnect delay.
pub struct Subscription<T> {
    rx: broadcast::Receiver<Signal<T>>,
    ordered: bool,
}

impl<T: Clone> Subscription<T> {
    pub(crate) async fn signal(&mut self) -> Result<Signal<T>> {
        loop {
            match self.rx.recv().await {
                Ok(item) => return Ok(item),
                Err(broadcast::error::RecvError::Lagged(_)) if !self.ordered => (),
                Err(_) => return Err(Error::StreamClosed),
            }
        }
    }

    /// Wait through transient disconnections. Snapshot streams retain the newest value.
    /// # Errors
    /// Reports subscription rejection, shutdown or overflow of an ordered stream.
    pub async fn recv(&mut self) -> Result<T> {
        loop {
            match self.signal().await? {
                Signal::Sample(sample) => return Ok(sample),
                Signal::Rejected(code) => return Err(code.into()),
                Signal::Connected | Signal::Lost => (),
            }
        }
    }
}

async fn pump<T: Clone>(
    rpc: &Rpc,
    topic: StreamTopic,
    tx: &broadcast::Sender<Signal<T>>,
    decode: fn(StreamEvent) -> Option<T>,
) {
    let initial = Duration::from_millis(100);
    let mut delay = initial;
    loop {
        let run = async {
            let mut pipe = rpc.subscribe(topic).await?;
            if topic == StreamTopic::LifecycleEvents {
                let _ = tx.send(Signal::Connected);
            }
            loop {
                let sample = decode(pipe.next(topic).await?)
                    .ok_or(mihomo_contract::ipc::SessionError::WrongTopic)?;
                delay = initial;
                if tx.send(Signal::Sample(sample)).is_err() {
                    return Ok::<_, Error>(());
                }
            }
        };
        match run.await {
            Ok(()) => return,
            Err(Error::Service(
                code @ (ErrorCode::AccessDenied
                | ErrorCode::InvalidRequest
                | ErrorCode::VersionMismatch),
            )) => {
                let _ = tx.send(Signal::Rejected(code));
                return;
            }
            Err(e) => {
                tracing::warn!(?topic, error = %e, "stream disconnected");
                if topic == StreamTopic::LifecycleEvents {
                    let _ = tx.send(Signal::Lost);
                }
            }
        }
        sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(5));
    }
}

impl<B: WinInetBackend + Clone + Send + Sync + 'static> Backend<B> {
    fn stream<T: Clone + Send + 'static>(
        &self,
        topic: StreamTopic,
        decode: fn(StreamEvent) -> Option<T>,
    ) -> Subscription<T> {
        let ordered = matches!(
            topic,
            StreamTopic::Logs { .. } | StreamTopic::LifecycleEvents
        );
        let (tx, rx) = broadcast::channel(if ordered { 32 } else { 1 });
        let mut cancel = self.cancel.subscribe();
        let mut refresh = self.refresh.subscribe();
        let rpc = Arc::clone(&self.rpc);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.changed() => break,
                    () = tx.closed() => break,
                    // Keep lifecycle observation continuous during recovery.
                    result = refresh.changed(), if topic != StreamTopic::LifecycleEvents => {
                        if result.is_err() {break;}
                    }
                    () = pump(&rpc, topic, &tx, decode) => break,
                }
            }
        });
        Subscription { rx, ordered }
    }

    #[must_use]
    pub fn subscribe_traffic(&self) -> Subscription<Traffic> {
        self.stream(StreamTopic::Traffic, |e| {
            if let StreamEvent::Traffic(v) = e {
                Some(v)
            } else {
                None
            }
        })
    }
    #[must_use]
    pub fn subscribe_memory(&self) -> Subscription<Memory> {
        self.stream(StreamTopic::Memory, |e| {
            if let StreamEvent::Memory(v) = e {
                Some(v)
            } else {
                None
            }
        })
    }
    #[must_use]
    pub fn subscribe_connections(
        &self,
        interval: ConnectionIntervalMs,
    ) -> Subscription<Connections> {
        self.stream(StreamTopic::Connections { interval }, |e| {
            if let StreamEvent::Connections(v) = e {
                Some(v)
            } else {
                None
            }
        })
    }
    #[must_use]
    pub fn subscribe_logs(&self, level: LogLevel) -> Subscription<LogEntry> {
        self.stream(StreamTopic::Logs { level }, |e| {
            if let StreamEvent::Log(v) = e {
                Some(v)
            } else {
                None
            }
        })
    }
    #[must_use]
    pub fn subscribe_lifecycle(&self) -> Subscription<CoreState> {
        self.stream(StreamTopic::LifecycleEvents, |e| {
            if let StreamEvent::Lifecycle(v) = e {
                Some(v)
            } else {
                None
            }
        })
    }
}
