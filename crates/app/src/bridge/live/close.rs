use super::{BackendState, CommandResult, Error, ErrorCode, Live, Phase, message, watch};
use crate::bridge::{Metrics, worker::unix_ms};
use mihomo_backend::controller::{ConnectionId, Connections};
use std::{collections::HashSet, sync::Arc, time::Duration};

const BURST: usize = 20;
const WINDOW: Duration = Duration::from_secs(10);
const INTERRUPTED: &str = "断开操作已中断，请检查当前连接";
const PARTIAL: &str = "部分连接未能断开，请刷新后重试";

// A missing UUID already returns success. Only an observed absence can
// resolve a lost mutation reply. A paused view keeps all unrelated rows.
async fn reconcile(
    samples: &watch::Sender<Metrics>,
    ids: &HashSet<ConnectionId>,
    read: impl Future<Output = mihomo_backend::Result<Connections>>,
) -> bool {
    let Ok(data) = read.await else {
        return false;
    };
    let mut absent = ids.clone();
    for flow in data.connections {
        absent.remove(&flow.id);
    }
    samples.send_if_modified(|data| data.retire(&absent, unix_ms()));
    !ids.is_empty() && absent.len() == ids.len()
}

struct Batch<'a> {
    samples: &'a watch::Sender<Metrics>,
    shutdown: watch::Receiver<Phase>,
    states: watch::Receiver<BackendState>,
}

impl Batch<'_> {
    async fn wait(&mut self) -> Result<(), &'static str> {
        tokio::select! {
            biased;
            _ = self.shutdown.changed() => Err(INTERRUPTED),
            _ = self.states.changed() => Err(INTERRUPTED),
            () = tokio::time::sleep(WINDOW) => Ok(()),
        }
    }

    async fn run<
        F: Future<Output = mihomo_backend::Result<()>>,
        R: Future<Output = mihomo_backend::Result<Connections>>,
    >(
        mut self,
        ids: Vec<ConnectionId>,
        close: impl Fn(ConnectionId) -> F,
        read: impl Fn() -> R,
    ) -> CommandResult {
        if ids.is_empty() {
            return Err("暂无匹配的连接".into());
        }
        if !self.shutdown.borrow_and_update().accepts_commands()
            || *self.states.borrow_and_update() != BackendState::Ready
        {
            return Err(INTERRUPTED.into());
        }
        let session = self.samples.borrow().session.clone();
        let mut remaining = BURST;
        let mut busy = false;
        let mut queue = ids.into_iter().peekable();
        while let Some(&id) = queue.peek() {
            if !self.shutdown.borrow().accepts_commands()
                || *self.states.borrow() != BackendState::Ready
                || !matches!(self.states.has_changed(), Ok(false))
                || !Arc::ptr_eq(&session, &self.samples.borrow().session)
            {
                return Err(INTERRUPTED.into());
            }
            if !self
                .samples
                .borrow()
                .active()
                .iter()
                .any(|flow| flow.id == id)
            {
                queue.next();
                continue;
            }
            if remaining == 0 {
                self.wait().await?;
                remaining = BURST;
                continue;
            }
            match close(id).await {
                Ok(()) => {
                    self.samples
                        .send_if_modified(|data| data.retire(&[id].into(), unix_ms()));
                }
                // Busy is an explicit refusal. Do not replay uncertain writes.
                Err(Error::Service(ErrorCode::Busy)) if !busy => {
                    busy = true;
                    remaining = 0;
                    continue;
                }
                Err(_) => {
                    if !reconcile(self.samples, &[id].into(), read()).await {
                        return Err(PARTIAL.into());
                    }
                }
            }
            queue.next();
            busy = false;
            remaining -= 1;
        }
        Ok("已断开匹配连接")
    }
}

impl Live<'_> {
    pub(super) async fn close_matching(&mut self, ids: Vec<ConnectionId>) -> CommandResult {
        let backend = self.backend;
        Batch {
            samples: &self.samples,
            shutdown: self.shutdown.clone(),
            states: self.states.clone(),
        }
        .run(
            ids,
            |id| backend.close_connection(id),
            || backend.connections(),
        )
        .await
    }

    pub(super) async fn disconnect(&mut self, id: Option<ConnectionId>) -> CommandResult {
        let ids = match id {
            Some(id) => HashSet::from([id]),
            None => self
                .samples
                .borrow()
                .active()
                .iter()
                .map(|f| f.id)
                .collect(),
        };
        let result = match id {
            Some(id) => self.backend.close_connection(id).await,
            None => self.backend.close_all_connections().await,
        };
        if let Err(error) = result
            && !reconcile(&self.samples, &ids, self.backend.connections()).await
        {
            return Err(message(&error).into());
        }
        Ok("已断开连接")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::samples;
    use std::{cell::Cell, future::ready};
    use tokio::time::Instant;

    struct Fixture {
        samples: watch::Sender<Metrics>,
        open: watch::Sender<Phase>,
        state: watch::Sender<BackendState>,
        ids: Vec<ConnectionId>,
    }

    impl Fixture {
        fn new() -> Self {
            let mut frame = samples::connections();
            let ids: Vec<_> = (1..=21).map(ConnectionId::from_u128).collect();
            let flow = frame.connections[0].clone();
            frame.connections = ids
                .iter()
                .map(|&id| mihomo_backend::controller::Connection { id, ..flow.clone() })
                .collect();
            let mut data = Metrics::default();
            data.observe(frame, 1000, std::time::Instant::now());
            Self {
                samples: watch::channel(data).0,
                open: watch::channel(Phase::Open).0,
                state: watch::channel(BackendState::Ready).0,
                ids,
            }
        }
        fn batch(&self) -> Batch<'_> {
            Batch {
                samples: &self.samples,
                shutdown: self.open.subscribe(),
                states: self.state.subscribe(),
            }
        }
    }
    #[tokio::test(start_paused = true)]
    async fn twenty_are_immediate_and_the_next_waits_for_a_new_window() {
        let f = Fixture::new();
        let start = Instant::now();
        let result = f
            .batch()
            .run(
                f.ids.clone(),
                |id| {
                    let elapsed = if id == f.ids[20] {
                        WINDOW
                    } else {
                        Duration::ZERO
                    };
                    assert_eq!(start.elapsed(), elapsed);
                    ready(Ok(()))
                },
                || ready(Err(Error::Disconnected)),
            )
            .await;
        assert!(result.is_ok());
        assert_eq!(f.samples.borrow().closed.len(), 21);
        assert_eq!(f.samples.borrow().active(), []);
    }

    #[tokio::test(start_paused = true)]
    async fn unseen_ready_transition_before_start_does_not_abort_batch() {
        let f = Fixture::new();
        // Simulate a Ready update published before Batch::run borrows the receiver.
        let batch = f.batch();
        f.state.send_replace(BackendState::Ready);
        assert!(matches!(batch.states.has_changed(), Ok(true)));
        let result = batch
            .run(
                f.ids[..2].to_vec(),
                |_| ready(Ok(())),
                || ready(Err(Error::Disconnected)),
            )
            .await;
        assert!(result.is_ok());
        assert_eq!(f.samples.borrow().closed.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn explicit_busy_retries_once_but_lost_replies_only_read_back() {
        let f = Fixture::new();
        let start = Instant::now();
        let calls = Cell::new(0);
        let result = f
            .batch()
            .run(
                f.ids[..3].to_vec(),
                |_| {
                    calls.set(calls.get() + 1);
                    ready(match calls.get() {
                        1 => Err(Error::Service(ErrorCode::Busy)),
                        2 => Ok(()),
                        _ => Err(Error::Ambiguous(Box::new(Error::Disconnected))),
                    })
                },
                || {
                    let mut observed = samples::connections();
                    observed.connections.retain(|v| v.id != f.ids[1]);
                    ready(Ok(observed))
                },
            )
            .await;
        assert_eq!(start.elapsed(), WINDOW);
        assert!(result.is_err());
        assert_eq!(calls.get(), 4);
        assert_eq!(f.samples.borrow().closed.len(), 2);
        assert_eq!(f.samples.borrow().active()[0].id, f.ids[2]);
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_interrupts_pacing_and_never_expands_a_batch() {
        for shutdown in [true, false] {
            let f = Fixture::new();
            let start = Instant::now();
            let result = f
                .batch()
                .run(
                    Vec::new(),
                    |_| ready(Ok(())),
                    || ready(Err(Error::Disconnected)),
                )
                .await;
            assert!(result.is_err());
            assert_eq!(f.samples.borrow().active().len(), 21);
            let batch = f.batch().run(
                f.ids.clone(),
                |_| ready(Ok(())),
                || ready(Err(Error::Disconnected)),
            );
            let interrupt = async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if shutdown {
                    f.open.send_replace(Phase::Closed);
                } else {
                    f.state.send_replace(BackendState::Offline);
                }
            };
            let (result, ()) = tokio::join!(batch, interrupt);
            assert!(result.is_err());
            assert_eq!(start.elapsed(), Duration::from_secs(1));
            assert_eq!(f.samples.borrow().active().len(), 1);
        }
    }
}
