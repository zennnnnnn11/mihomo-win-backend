use super::samples;
use mihomo_backend::{
    Backend,
    config::LogLevel,
    controller::{ConnectionId, ConnectionIntervalMs, Connections, LogEntry},
    lifecycle::BackendState,
};
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Stream {
    #[default]
    Idle,
    Overview,
    Connections,
    Logs(LogLevel),
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TelemetryScope {
    pub(crate) stream: Stream,
    pub(crate) visible: bool,
    pub(crate) paused: bool,
    pub(crate) animate: bool,
}
impl TelemetryScope {
    fn enabled(self, running: bool) -> Stream {
        if !running || !self.visible || self.paused {
            Stream::Idle
        } else {
            self.stream
        }
    }
}
pub(crate) type Logs = VecDeque<Arc<LogEntry>>;
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Rate {
    pub(crate) down: u64,
    pub(crate) up: u64,
}
#[derive(Clone, Default)]
pub(crate) struct Metrics {
    pub(crate) stream: Stream,
    pub(crate) flows: Option<Arc<Connections>>,
    pub(crate) logs: Arc<Logs>,
    pub(crate) failed: bool,
    preview_log: u64,
    preview_base: Option<u64>,
    pub(crate) rates: VecDeque<Rate>,
    pub(crate) memory: Option<u64>,
}
impl Metrics {
    pub(crate) fn push_log(&mut self, entry: LogEntry) {
        let logs = Arc::make_mut(&mut self.logs);
        if logs.len() == 500 {
            logs.pop_front();
        }
        logs.push_back(Arc::new(entry));
    }
    pub(super) fn closed(&mut self, id: Option<ConnectionId>) {
        if let Some(flows) = self.flows.as_mut() {
            Arc::make_mut(flows)
                .connections
                .retain(|flow| id.is_some_and(|id| id != flow.id));
        }
    }
    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) fn fixture(stream: Stream) -> Self {
        let mut data = Self::default();
        data.enter(stream, true, true);
        data
    }
    pub(super) fn collected(&mut self) -> bool {
        let Some(base) = self.preview_base.as_mut() else {
            return false;
        };
        let next = base.saturating_sub(4_000_000).max(28_000_000);
        if let Some(memory) = self.memory.as_mut() {
            *memory = memory.saturating_sub(*base - next);
        }
        *base = next;
        self.memory.is_some()
    }
    fn enter(&mut self, stream: Stream, running: bool, preview: bool) {
        if !running {
            *self = Self::default();
            return;
        }
        self.stream = stream;
        self.failed = false;
        self.memory = None;
        self.rates.clear();
        if preview {
            self.preview_base.get_or_insert(47_200_000);
            match stream {
                Stream::Overview => {
                    for i in 0..48 {
                        self.sample(i);
                    }
                }
                Stream::Connections if self.flows.is_none() => {
                    self.flows = Some(Arc::new(samples::connections()));
                }
                Stream::Logs(_) if self.preview_log == 0 => {
                    for i in 0..24 {
                        self.push_log(samples::log(i));
                    }
                    self.preview_log = 24;
                }
                _ => {}
            }
        }
    }
    fn push(&mut self, rate: Rate) {
        if self.rates.len() == 48 {
            self.rates.pop_front();
        }
        self.rates.push_back(rate);
    }
    fn sample(&mut self, i: u64) {
        let wave = |period: u64| (i % period).abs_diff(period / 2);
        self.push(Rate {
            down: 2_100_000
                + wave(24) * 745_000
                + wave(10) * 431_000
                + i.wrapping_mul(962_353) % 1_700_000,
            up: 450_000 + wave(14) * 171_000 + i.wrapping_mul(93_023) % 320_000,
        });
        self.memory = Some(self.preview_base.unwrap_or(47_200_000) + wave(32) * 104_000);
    }
    #[cfg(test)]
    pub(crate) fn preview() -> Self {
        let mut data = Self::default();
        for i in 0..48 {
            data.sample(i);
        }
        data
    }
}

pub(super) struct Feed {
    pub(crate) visible: watch::Receiver<TelemetryScope>,
    pub(crate) active: watch::Receiver<bool>,
    pub(crate) samples: watch::Sender<Metrics>,
}
impl Feed {
    pub(super) async fn run(self, backend: Option<&Backend>) {
        let sender = self.samples.clone();
        self.drive(backend.map(Backend::backend_state), |stream, animate| {
            Self::stream(backend, &sender, stream, animate)
        })
        .await;
    }
    pub(super) async fn drive<F: Future<Output = ()>>(
        mut self,
        mut monitor: Option<watch::Receiver<BackendState>>,
        subscribe: impl Fn(Stream, bool) -> F,
    ) {
        // Observe the watchdog separately from snapshot generation. A lost
        // service must cancel reads even during a slow command or status RPC.
        loop {
            let scope = *self.visible.borrow_and_update();
            let running = *self.active.borrow_and_update();
            let ready = monitor
                .as_mut()
                .is_none_or(|states| *states.borrow_and_update() == BackendState::Ready);
            let stream = scope.enabled(ready && running);
            self.samples
                .send_modify(|data| data.enter(stream, ready && running, monitor.is_none()));
            tokio::select! {
                biased;
                changed = self.active.changed() => if changed.is_err() { break; },
                changed = self.visible.changed() => if changed.is_err() { break; },
                connected = Self::lifecycle(&mut monitor) => if !connected {
                    self.samples.send_replace(Metrics::default());
                    break;
                },
                () = subscribe(stream, scope.animate), if stream != Stream::Idle => break,
            }
        }
    }
    async fn lifecycle(monitor: &mut Option<watch::Receiver<BackendState>>) -> bool {
        match monitor {
            Some(states) => states.changed().await.is_ok(),
            None => std::future::pending().await,
        }
    }

    // The selected future owns every receiver. Losing the outer select drops
    // even a quiet read, without waiting for another sample.
    async fn stream(
        backend: Option<&Backend>,
        samples: &watch::Sender<Metrics>,
        stream: Stream,
        animate: bool,
    ) {
        if let Some(backend) = backend {
            Self::receive(backend, samples, stream).await;
            samples.send_modify(|data| {
                data.failed = true;
                data.stream = Stream::Idle;
            });
        } else if animate {
            let mut tick = 0_u64;
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                samples.send_modify(|data| match stream {
                    Stream::Overview => data.sample(48 + tick),
                    Stream::Connections => {
                        if let Some(flows) = data.flows.as_mut() {
                            samples::tick(Arc::make_mut(flows));
                        }
                    }
                    Stream::Logs(level) => {
                        let entry = samples::log(data.preview_log);
                        data.preview_log += 1;
                        if crate::monitor::includes(level, entry.severity) {
                            data.push_log(entry);
                        }
                    }
                    Stream::Idle => {}
                });
                tick += 1;
            }
        }
        std::future::pending::<()>().await;
    }
    async fn receive(backend: &Backend, samples: &watch::Sender<Metrics>, stream: Stream) {
        match stream {
            Stream::Idle => {}
            Stream::Overview => Self::overview(backend, samples).await,
            Stream::Connections => {
                let Ok(interval) = ConnectionIntervalMs::try_from(1000) else {
                    return;
                };
                let mut connections = backend.subscribe_connections(interval);
                while let Ok(snapshot) = connections.recv().await {
                    samples.send_modify(|data| data.flows = Some(Arc::new(snapshot)));
                }
            }
            Stream::Logs(level) => {
                let mut logs = backend.subscribe_logs(level);
                while let Ok(entry) = logs.recv().await {
                    samples.send_modify(|data| data.push_log(entry));
                }
            }
        }
    }
    async fn overview(backend: &Backend, samples: &watch::Sender<Metrics>) {
        let mut traffic = backend.subscribe_traffic();
        let mut memory = backend.subscribe_memory();
        loop {
            tokio::select! {
                rate = traffic.recv() => {
                    let Ok(v) = rate else { break };
                    samples.send_modify(|data| data.push(Rate {
                        down: v.download_bytes_per_second,
                        up: v.upload_bytes_per_second,
                    }));
                }
                mem = memory.recv() => {
                    let Ok(v) = mem else { break };
                    samples.send_modify(|data| data.memory = Some(v.in_use_bytes));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_is_bounded_and_advances_one_sample_at_a_time() {
        let mut m = Metrics::preview();
        let second = m.rates[1].down;
        m.sample(48);
        assert_eq!(m.rates.len(), 48);
        assert_eq!(m.rates[0].down, second);
        for i in 49..500 {
            m.sample(i);
        }
        assert_eq!(m.rates.len(), 48);
    }
}
