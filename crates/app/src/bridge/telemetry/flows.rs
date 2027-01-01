//! Reconcile every received frame before watch coalesces notifications to the view.
use super::Metrics;
use mihomo_backend::controller::{Connection, ConnectionId, Connections};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

const HISTORY: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FlowRate {
    pub(crate) upload_rate: u64,
    pub(crate) download_rate: u64,
}

impl FlowRate {
    pub(crate) fn total(self) -> u64 {
        self.upload_rate.saturating_add(self.download_rate)
    }

    fn between(old: &Connection, new: &Connection, elapsed: Duration) -> Option<Self> {
        if elapsed.is_zero()
            || elapsed > Duration::from_secs(3)
            || old.started_at_unix_ms != new.started_at_unix_ms
        {
            return None;
        }
        let per_second = |delta: u64| {
            let rate = u128::from(delta) * 1_000_000_000 / elapsed.as_nanos();
            u64::try_from(rate).unwrap_or(u64::MAX)
        };
        Some(Self {
            upload_rate: per_second(new.upload_bytes.checked_sub(old.upload_bytes)?),
            download_rate: per_second(new.download_bytes.checked_sub(old.download_bytes)?),
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ClosedConnection {
    pub(crate) flow: Connection,
    pub(crate) closed_at_unix_ms: u64,
    pub(crate) last_rate: Option<FlowRate>,
}

impl Metrics {
    pub(crate) fn active(&self) -> &[Connection] {
        self.flows
            .as_ref()
            .map_or(&[], |v| v.connections.as_slice())
    }

    pub(super) fn interrupt(&mut self) {
        self.baseline = None;
        if !self.flow_rates.is_empty() {
            self.previous_rates = std::mem::take(&mut self.flow_rates);
        }
    }

    fn archive(&mut self, flows: impl Iterator<Item = Connection>, at: u64) {
        // Sort a simultaneous group by UUID so eviction never depends on map order.
        let mut batch: Vec<_> = flows.collect();
        if batch.is_empty() {
            return;
        }
        batch.sort_unstable_by_key(|flow| flow.id);
        let history = Arc::make_mut(&mut self.closed);
        for flow in batch.into_iter().take(HISTORY).rev() {
            if history.len() == HISTORY {
                history.pop_back();
            }
            history.push_front(Arc::new(ClosedConnection {
                last_rate: self
                    .flow_rates
                    .get(&flow.id)
                    .or_else(|| self.previous_rates.get(&flow.id))
                    .copied(),
                flow,
                closed_at_unix_ms: at,
            }));
        }
    }

    pub(crate) fn observe(&mut self, mut next: Connections, at: u64, now: Instant) {
        // A DELETE can overtake a frame already queued on the separate stream.
        // Forget each suppressed ID on the first frame confirming its absence.
        if !self.suppressed.is_empty() {
            let mut pending = HashSet::new();
            next.connections.retain(|flow| {
                if self.suppressed.contains(&flow.id) {
                    pending.insert(flow.id);
                    false
                } else {
                    true
                }
            });
            self.suppressed = Arc::new(pending);
        }
        let elapsed = self
            .baseline
            .replace(now)
            .and_then(|prev| now.checked_duration_since(prev));
        let mut rates = HashMap::new();
        if let Some(old) = self.flows.take() {
            let mut prior: HashMap<_, _> =
                old.connections.iter().map(|flow| (flow.id, flow)).collect();
            for flow in &next.connections {
                if let Some(old) = prior.remove(&flow.id)
                    && let Some(rate) = elapsed.and_then(|dt| FlowRate::between(old, flow, dt))
                {
                    rates.insert(flow.id, rate);
                }
            }
            self.archive(prior.into_values().cloned(), at);
        }
        if !self.previous_rates.is_empty() {
            self.previous_rates = Arc::default();
        }
        self.flow_rates = Arc::new(rates);
        self.observed_at = at;
        self.flows = Some(Arc::new(next));
    }

    // Command completion neither advances a survivor's baseline nor changes core totals.
    pub(in crate::bridge) fn retire(&mut self, ids: &HashSet<ConnectionId>, at: u64) -> bool {
        if !self.active().iter().any(|f| ids.contains(&f.id)) {
            return false;
        }
        let Some(data) = self.flows.as_mut() else {
            return false;
        };
        let removed: Vec<_> = Arc::make_mut(data)
            .connections
            .extract_if(.., |f| ids.contains(&f.id))
            .collect();
        Arc::make_mut(&mut self.suppressed).extend(removed.iter().map(|f| f.id));
        self.archive(removed.into_iter(), self.preview_time.unwrap_or(at));
        Arc::make_mut(&mut self.flow_rates).retain(|id, _| !ids.contains(id));
        true
    }
}
