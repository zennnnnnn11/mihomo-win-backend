mod flows;
use super::samples;
pub(crate) use flows::{ClosedConnection, FlowRate};
use mihomo_backend::{
    Backend,
    config::LogLevel,
    controller::{ConnectionId, ConnectionIntervalMs, Connections, LogEntry},
    lifecycle::BackendState,
};
use std::{collections::VecDeque, sync::Arc, time::Duration};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};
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
    pub(crate) elapsed: Duration,
    pub(crate) down: u64,
    pub(crate) up: u64,
}
#[derive(Clone, Default)]
pub(crate) struct Metrics {
    pub(crate) stream: Stream,
    pub(crate) flows: Option<Arc<Connections>>,
    pub(crate) closed: Arc<VecDeque<Arc<ClosedConnection>>>,
    pub(crate) flow_rates: Arc<HashMap<ConnectionId, FlowRate>>,
    pub(crate) observed_at: u64,
    pub(crate) session: Arc<()>,
    suppressed: Arc<HashSet<ConnectionId>>,
    previous_rates: Arc<HashMap<ConnectionId, FlowRate>>,
    baseline: Option<Instant>,
    preview_time: Option<u64>,
    pub(crate) logs: Arc<Logs>,
    pub(crate) log_sequence: u64,
    pub(crate) failed: bool,
    preview_log: u64,
    preview_base: Option<u64>,
    pub(crate) rates: VecDeque<Rate>,
    pub(crate) memory: Option<u64>,
}
impl Metrics {
    pub(crate) const RATE_SECONDS: u16 = 60;

    pub(crate) fn push_log(&mut self, entry: LogEntry) {
        self.log_sequence = self.log_sequence.wrapping_add(1);
        let logs = Arc::make_mut(&mut self.logs);
        if logs.len() == 500 {
            logs.pop_front();
        }
        logs.push_back(Arc::new(entry));
    }
    fn preview_tick(&mut self) {
        let Some(flows) = &self.flows else {
            return;
        };
        let at = self.observed_at + 1000;
        let mut next = flows.as_ref().clone();
        samples::tick(&mut next, at);
        self.preview_time = Some(at);
        let now = self.baseline.unwrap_or_else(Instant::now) + Duration::from_secs(1);
        self.observe(next, at, now);
    }
    #[cfg(test)]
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
        self.interrupt();
        self.stream = stream;
        self.failed = false;
        self.memory = None;
        self.rates.clear();
        if preview {
            self.preview_base.get_or_insert(47_200_000);
            match stream {
                Stream::Overview => {
                    for i in 0..=u64::from(Self::RATE_SECONDS) {
                        self.sample(i);
                    }
                }
                Stream::Connections if self.flows.is_none() => {
                    let now = Instant::now();
                    self.preview_time = Some(samples::START);
                    self.observe(samples::initial(), samples::START - 2000, now);
                    self.preview_tick();
                    self.preview_tick();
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
        // /traffic normally ticks every second. Bound both elapsed time and
        // sample count, including both endpoints of the visible minute.
        let window = Duration::from_secs(u64::from(Self::RATE_SECONDS));
        while self
            .rates
            .front()
            .is_some_and(|first| rate.elapsed.saturating_sub(first.elapsed) > window)
        {
            self.rates.pop_front();
        }
        if self.rates.len() > usize::from(Self::RATE_SECONDS) {
            self.rates.pop_front();
        }
        self.rates.push_back(rate);
    }
    fn sample(&mut self, i: u64) {
        let wave = |period: u64| (i % period).abs_diff(period / 2);
        self.push(Rate {
            elapsed: Duration::from_secs(i),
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
        Self::fixture(Stream::Overview)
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
                data.interrupt();
                data.failed = true;
                data.stream = Stream::Idle;
            });
        } else if animate {
            let mut tick = 0_u64;
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                samples.send_modify(|data| match stream {
                    Stream::Overview => data.sample(u64::from(Metrics::RATE_SECONDS) + 1 + tick),
                    Stream::Connections => data.preview_tick(),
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
                    samples.send_modify(|data| {
                        data.observe(snapshot, super::worker::unix_ms(), Instant::now());
                    });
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
        let start = Instant::now();
        let mut traffic = backend.subscribe_traffic();
        let mut memory = backend.subscribe_memory();
        loop {
            tokio::select! {
                rate = traffic.recv() => {
                    let Ok(v) = rate else { break };
                    samples.send_modify(|data| data.push(Rate {
                        elapsed: start.elapsed(),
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
    fn rate_intervals_resets_and_snapshot_disappearance() {
        let mut data = Metrics::default();
        let mut frame = samples::connections();
        let id = frame.connections[0].id;
        let now = Instant::now();
        data.observe(frame.clone(), 1000, now);
        assert!(data.flow_rates.is_empty());
        frame.connections[0].upload_bytes += 25;
        frame.connections[0].download_bytes += 500;
        frame.connections.reverse();
        data.observe(frame.clone(), 1500, now + Duration::from_millis(500));
        let expected = FlowRate {
            upload_rate: 50,
            download_rate: 1000,
        };
        assert_eq!(data.flow_rates[&id], expected);
        let removed = frame.connections.pop();
        let survivor = frame.connections[0].id;
        frame.connections[0].upload_bytes = 0;
        data.observe(frame.clone(), 2500, now + Duration::from_millis(1500));
        assert_eq!(data.closed.len(), 1);
        assert_eq!(Some(&data.closed[0].flow), removed.as_ref());
        assert_eq!(data.closed[0].last_rate, Some(expected));
        assert_eq!(data.closed[0].closed_at_unix_ms, 2500);
        assert!(!data.flow_rates.contains_key(&survivor));
        assert!(!data.retire(&[id].into(), 2600));
        data.observe(frame.clone(), 3000, now + Duration::from_millis(1500));
        assert!(data.flow_rates.is_empty());
        data.observe(frame.clone(), 8000, now + Duration::from_secs(8));
        assert!(data.flow_rates.is_empty());
        frame.connections[0].download_bytes = u64::MAX;
        data.observe(frame, 8100, now + Duration::from_millis(8100));
        assert_eq!(data.flow_rates[&survivor].total(), u64::MAX);
    }

    #[test]
    fn history_is_bounded_and_clear_cannot_be_undone_by_a_stale_frame() {
        let mut data = Metrics::default();
        let mut frame = samples::connections();
        let template = frame.connections[0].clone();
        frame.connections = (0..250)
            .map(|i| mihomo_backend::controller::Connection {
                id: ConnectionId::from_u128(i),
                ..template.clone()
            })
            .collect();
        let now = Instant::now();
        data.observe(frame.clone(), 1000, now);
        let ids = frame.connections.iter().map(|f| f.id).collect();
        assert!(data.retire(&ids, 1200));
        assert_eq!(data.active(), []);
        assert_eq!(data.closed.len(), 200);
        assert_eq!(data.closed[0].flow.id, ConnectionId::from_u128(0));
        data.closed = Arc::default();
        data.observe(frame.clone(), 2000, now + Duration::from_secs(1));
        assert_eq!(data.active(), []);
        frame.connections.clear();
        data.observe(frame, 3000, now + Duration::from_secs(2));
        assert!(data.closed.is_empty() && data.suppressed.is_empty());
        for i in 0..205 {
            let mut next = samples::connections();
            next.connections.truncate(1);
            next.connections[0].id = ConnectionId::from_u128(u128::from(i));
            data.observe(next, 4000 + i, now + Duration::from_millis(3000 + i));
        }
        assert_eq!(data.closed.len(), 200);
        assert_eq!(data.closed[0].closed_at_unix_ms, 4204);
        assert_eq!(data.closed[199].closed_at_unix_ms, 4005);
    }

    #[test]
    fn reentry_breaks_speed_continuity_without_losing_history() {
        let mut data = Metrics::fixture(Stream::Connections);
        assert_eq!((data.active().len(), data.closed.len()), (12, 3));
        let session = data.session.clone();
        for stream in [Stream::Idle, Stream::Logs(LogLevel::Info), Stream::Overview] {
            let count = data.closed.len();
            let id = data.active()[0].id;
            let last = data.flow_rates[&id];
            data.enter(stream, true, true);
            assert!(data.flow_rates.is_empty());
            assert!(data.retire(&[id].into(), samples::START));
            assert_eq!(data.closed[0].last_rate, Some(last));
            data.enter(Stream::Connections, true, true);
            assert_eq!(data.closed.len(), count + 1);
            assert!(!data.active().iter().any(|f| f.id == id));
            data.preview_tick();
            assert!(data.flow_rates.is_empty());
            data.preview_tick();
            assert!(!data.flow_rates.is_empty());
        }
        assert_eq!(data.closed.len(), 7);
        assert!(Arc::ptr_eq(&session, &data.session));
        data.enter(Stream::Idle, false, true);
        assert!(!Arc::ptr_eq(&session, &data.session));
        assert!(data.active().is_empty() && data.closed.is_empty() && data.logs.is_empty());
    }

    #[test]
    fn history_is_bounded_and_advances_one_sample_at_a_time() {
        let mut m = Metrics::preview();
        let second = m.rates[1].down;
        m.sample(61);
        assert_eq!(m.rates.len(), 61);
        assert_eq!(m.rates[0].down, second);
        for i in 62..500 {
            m.sample(i);
        }
        assert_eq!(m.rates.len(), 61);
        m.sample(560);
        assert_eq!(m.rates.len(), 1);
        for elapsed in 1..100 {
            m.push(Rate {
                elapsed: Duration::from_secs(560) + Duration::from_millis(elapsed),
                ..Rate::default()
            });
        }
        assert_eq!(m.rates.len(), 61);
    }
}
