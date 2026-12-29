use mihomo_backend::{Backend, lifecycle::BackendState};
use std::{collections::VecDeque, time::Duration};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TelemetryScope {
    pub(crate) overview: bool,
    pub(crate) visible: bool,
    pub(crate) animate: bool,
}
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Rate {
    pub(crate) down: u64,
    pub(crate) up: u64,
}
#[derive(Clone, Default)]
pub(crate) struct Metrics {
    pub(crate) rates: VecDeque<Rate>,
    pub(crate) memory: Option<u64>,
}
impl Metrics {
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
        self.memory = Some(47_200_000 + wave(32) * 104_000);
    }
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
    pub(super) async fn run(mut self, backend: Option<&Backend>) {
        // Observe the watchdog separately from snapshot generation. A lost
        // service must cancel reads even during a slow command or status RPC.
        let mut monitor = backend.map(Backend::backend_state);
        loop {
            let scope = *self.visible.borrow_and_update();
            let running = *self.active.borrow_and_update();
            let ready = monitor
                .as_mut()
                .is_none_or(|states| *states.borrow_and_update() == BackendState::Ready);
            let enabled = ready && running && scope.overview && scope.visible;
            if !enabled {
                self.samples.send_replace(Metrics::default());
            }
            tokio::select! {
                biased;
                changed = self.active.changed() => if changed.is_err() { break; },
                changed = self.visible.changed() => if changed.is_err() { break; },
                () = Self::lifecycle(&mut monitor) => {},
                () = Self::stream(backend, &self.samples, scope.animate), if enabled => break,
            }
        }
    }
    async fn lifecycle(monitor: &mut Option<watch::Receiver<BackendState>>) {
        if let Some(states) = monitor
            && states.changed().await.is_ok()
        {
            return;
        }
        std::future::pending::<()>().await;
    }
    // Cancelling this future drops both authenticated receivers, even mid-read.
    async fn stream(backend: Option<&Backend>, samples: &watch::Sender<Metrics>, animate: bool) {
        let Some(backend) = backend else {
            samples.send_replace(Metrics::preview());
            if !animate {
                std::future::pending::<()>().await;
            }
            let mut i = 48_u64;
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                samples.send_modify(|data| data.sample(i));
                i = i.wrapping_add(1);
            }
        };
        Self::receive(backend, samples).await;
        samples.send_replace(Metrics::default());
        std::future::pending::<()>().await;
    }

    async fn receive(backend: &Backend, samples: &watch::Sender<Metrics>) {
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
