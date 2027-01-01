//! Cached row indexes keep searches off the animation and hover paths.
use crate::{
    bridge::{ClosedConnection, FlowRate, Metrics, Stream},
    model::{AppModel, Overlay, Page},
    search::Search,
    workspace::Confirm,
};
use mihomo_backend::{
    config::LogLevel,
    controller::{Connection, ConnectionId, LogSeverity, Rule, RuleChange},
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    RefreshRules,
    Filtered { disabled: bool },
    Rule { index: u32, disabled: bool },
    Pause,
    Close(ConnectionId),
    OpenConnection(ConnectionId),
    CopyDetails,
    CopyLogs,
    ClearClosed,
    CloseFiltered,
    AskClose,
    Cancel,
    CloseAll,
    Clear,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RuleStatus {
    #[default]
    All,
    Enabled,
    Disabled,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Connections,
    Logs,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ConnectionView {
    #[default]
    Active,
    Closed,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ConnectionSort {
    #[default]
    Latest,
    Speed,
    Traffic,
}

pub(crate) struct ConnectionDetail {
    pub(crate) flow: Connection,
    pub(crate) rate: Option<FlowRate>,
    pub(crate) closed_at: Option<u64>,
    pub(crate) observed_at: u64,
}
impl ConnectionDetail {
    fn closed(entry: &ClosedConnection) -> Self {
        Self {
            flow: entry.flow.clone(),
            rate: entry.last_rate,
            closed_at: Some(entry.closed_at_unix_ms),
            observed_at: entry.closed_at_unix_ms,
        }
    }
    pub(crate) fn find(data: &Metrics, id: ConnectionId) -> Option<Self> {
        if let Some(flow) = data.active().iter().find(|f| f.id == id) {
            return Some(Self {
                flow: flow.clone(),
                rate: data.flow_rates.get(&id).copied(),
                closed_at: None,
                observed_at: data.observed_at,
            });
        }
        data.closed
            .iter()
            .find(|f| f.flow.id == id)
            .map(|f| Self::closed(f))
    }
    fn refresh(&mut self, data: &Metrics) {
        if self.closed_at.is_some() {
            return;
        }
        if let Some(next) = Self::find(data, self.flow.id) {
            *self = next;
        } else {
            // A coalesced burst may already have evicted the selected flow.
            self.closed_at = Some(data.observed_at.max(self.observed_at));
        }
    }
}

#[derive(Default)]
pub(crate) struct Monitor {
    pub(crate) view: ConnectionView,
    pub(crate) sort: ConnectionSort,
    pub(crate) status: RuleStatus,
    pub(crate) tab: Tab,
    pub(crate) level: LogLevel,
    pub(crate) paused: [bool; 2],
    pub(crate) query: String,
    pub(crate) connection_query: String,
    pub(crate) log_query: String,
    pub(crate) rules: Vec<usize>,
    pub(crate) disabled: usize,
    pub(crate) matched_disabled: usize,
    pub(crate) connections: Vec<usize>,
    pub(crate) logs: Vec<usize>,
    pub(crate) transition: Option<u32>,
}
pub(crate) const LEVELS: [LogLevel; 4] = [
    LogLevel::Info,
    LogLevel::Warning,
    LogLevel::Error,
    LogLevel::Debug,
];
pub(crate) fn includes(level: LogLevel, severity: LogSeverity) -> bool {
    match level {
        LogLevel::Debug => true,
        LogLevel::Info => severity != LogSeverity::Debug,
        LogLevel::Warning => matches!(
            severity,
            LogSeverity::Warning | LogSeverity::Error | LogSeverity::Fatal
        ),
        LogLevel::Error => matches!(severity, LogSeverity::Error | LogSeverity::Fatal),
        LogLevel::Silent => false,
    }
}
fn matches_connection(flow: &Connection, query: &mut Search, address: bool) -> bool {
    query.empty()
        || flow.host.as_deref().is_some_and(|s| query.matches(s))
        || flow.process.as_deref().is_some_and(|s| query.matches(s))
        || query.matches(&flow.rule)
        || query.matches(&flow.rule_payload)
        || flow.chains.iter().any(|name| query.matches(name))
        || address
            && (flow
                .destination_ip
                .is_some_and(|ip| query.formatted(format_args!("{ip}")))
                || flow
                    .source
                    .is_some_and(|addr| query.formatted(format_args!("{addr}"))))
}
impl Monitor {
    pub(crate) fn paused(&self) -> bool {
        self.paused[self.tab as usize]
    }
    pub(crate) fn stream(&self, page: Page) -> Stream {
        match page {
            Page::Overview => Stream::Overview,
            Page::Activity => match self.tab {
                Tab::Connections => Stream::Connections,
                Tab::Logs => Stream::Logs(self.level),
            },
            _ => Stream::Idle,
        }
    }
    pub(crate) fn filter_rules(&mut self, rules: &[Rule]) {
        let mut query = Search::new(&self.query);
        let numeric = query.numeric();
        self.rules.clear();
        self.disabled = 0;
        self.matched_disabled = 0;
        for (position, rule) in rules.iter().enumerate() {
            self.disabled += usize::from(rule.disabled);
            if matches!(
                (self.status, rule.disabled),
                (RuleStatus::Enabled, true) | (RuleStatus::Disabled, false)
            ) {
                continue;
            }
            if query.empty()
                || query.matches(&rule.payload)
                || query.matches(&rule.kind)
                || query.matches(&rule.target)
                || numeric && query.formatted(format_args!("#{:04}", rule.index))
            {
                self.matched_disabled += usize::from(rule.disabled);
                self.rules.push(position);
            }
        }
    }
    pub(crate) fn rule_command(
        &self,
        source: &Arc<Vec<Rule>>,
        control: Control,
    ) -> Option<crate::bridge::Command> {
        let changes: Vec<_> = match control {
            Control::Filtered { disabled } => self
                .rules
                .iter()
                .filter_map(|&position| source.get(position))
                .filter(|rule| rule.disabled != disabled)
                .map(|rule| RuleChange {
                    index: rule.index,
                    disabled,
                })
                .collect(),
            Control::Rule { index, disabled } => vec![RuleChange { index, disabled }],
            Control::RefreshRules
            | Control::Pause
            | Control::Close(_)
            | Control::OpenConnection(_)
            | Control::CopyDetails
            | Control::CopyLogs
            | Control::ClearClosed
            | Control::CloseFiltered
            | Control::AskClose
            | Control::Cancel
            | Control::CloseAll
            | Control::Clear => return None,
        };
        (!changes.is_empty()).then(|| crate::bridge::Command::SetRulesDisabled {
            source: source.clone(),
            changes,
        })
    }
    pub(crate) fn filter_connections(&mut self, data: &Metrics) {
        use std::cmp::Reverse;
        self.connections.clear();
        let mut query = Search::new(&self.connection_query);
        let address = query.address();
        let count = match self.view {
            ConnectionView::Active => data.active().len(),
            ConnectionView::Closed => data.closed.len(),
        };
        let item = |i: usize| match self.view {
            ConnectionView::Active => {
                let f = &data.active()[i];
                (f, f.started_at_unix_ms, data.flow_rates.get(&f.id).copied())
            }
            ConnectionView::Closed => {
                let entry = &data.closed[i];
                (&entry.flow, entry.closed_at_unix_ms, entry.last_rate)
            }
        };
        self.connections
            .extend((0..count).filter(|&i| matches_connection(item(i).0, &mut query, address)));
        self.connections.sort_by_cached_key(|&i| {
            let (flow, time, rate) = item(i);
            let value = match self.sort {
                ConnectionSort::Latest => None,
                ConnectionSort::Speed => rate.map(FlowRate::total),
                ConnectionSort::Traffic => {
                    Some(flow.upload_bytes.saturating_add(flow.download_bytes))
                }
            };
            (Reverse(value), Reverse(time), flow.id)
        });
    }

    pub(crate) fn connection_action(
        &self,
        data: &Metrics,
        busy: bool,
        running: bool,
    ) -> (&'static str, Control, bool) {
        let available = running && self.tab == Tab::Connections;
        match self.view {
            ConnectionView::Closed => (
                "清空",
                Control::ClearClosed,
                available && !data.closed.is_empty(),
            ),
            ConnectionView::Active => {
                let label = if self.connection_query.trim().is_empty() {
                    "全部断开"
                } else {
                    "断开匹配"
                };
                (
                    label,
                    Control::AskClose,
                    available && !busy && !self.connections.is_empty(),
                )
            }
        }
    }

    pub(crate) fn ask_close(&self, data: &Metrics) -> Confirm {
        if self.tab != Tab::Connections
            || self.view != ConnectionView::Active
            || self.connections.is_empty()
        {
            return Confirm::None;
        }
        if self.connection_query.trim().is_empty() {
            return Confirm::CloseAll;
        }
        let ids: Vec<_> = self
            .connections
            .iter()
            .filter_map(|&i| data.active().get(i).map(|f| f.id))
            .collect();
        if ids.is_empty() {
            Confirm::None
        } else {
            Confirm::CloseFiltered(ids)
        }
    }

    pub(crate) fn confirm_close(
        &self,
        control: Control,
        confirm: &mut Confirm,
    ) -> Option<crate::bridge::Command> {
        use crate::bridge::Command;
        if self.view != ConnectionView::Active || self.tab != Tab::Connections {
            return None;
        }
        match std::mem::take(confirm) {
            Confirm::CloseAll
                if control == Control::CloseAll && self.connection_query.trim().is_empty() =>
            {
                Some(Command::CloseAllConnections)
            }
            Confirm::CloseFiltered(ids)
                if control == Control::CloseFiltered
                    && !ids.is_empty()
                    && !self.connection_query.trim().is_empty() =>
            {
                Some(Command::CloseConnections(ids))
            }
            Confirm::None
            | Confirm::Delete(_)
            | Confirm::ClearYaml
            | Confirm::CloseAll
            | Confirm::CloseFiltered(_) => None,
        }
    }

    pub(crate) fn filter_logs(&mut self, data: &Metrics) {
        self.logs.clear();
        let mut query = Search::new(&self.log_query);
        self.logs.extend(
            data.logs
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, entry)| {
                    includes(self.level, entry.severity)
                        && (query.empty() || query.matches(&entry.payload))
                })
                .map(|(i, _)| i),
        );
    }
}
impl AppModel {
    pub(crate) fn samples(&mut self, data: Metrics) -> bool {
        if !Arc::ptr_eq(&data.logs, &self.metrics.logs) {
            self.desk.monitor.filter_logs(&data);
        }
        let flows_changed = match (&data.flows, &self.metrics.flows) {
            (Some(new), Some(old)) => !Arc::ptr_eq(new, old),
            (None, None) => false,
            _ => true,
        };
        let reset = !Arc::ptr_eq(&data.session, &self.metrics.session);
        let dismissed = reset && matches!(self.overlay, Overlay::Connection(_));
        if reset {
            self.clear_feedback();
            self.desk.confirm.cancel_close();
            if dismissed {
                self.reset_overlay();
            }
        }
        if flows_changed
            || !Arc::ptr_eq(&data.flow_rates, &self.metrics.flow_rates)
            || !Arc::ptr_eq(&data.closed, &self.metrics.closed)
        {
            if let Overlay::Connection(detail) = &mut self.overlay {
                detail.refresh(&data);
            }
            self.desk.monitor.filter_connections(&data);
            if data.active().is_empty() {
                self.desk.confirm.cancel_close();
            } else if let Confirm::CloseFiltered(ids) = &mut self.desk.confirm {
                let active: std::collections::HashSet<_> =
                    data.active().iter().map(|flow| flow.id).collect();
                ids.retain(|id| active.contains(id));
                if ids.is_empty() {
                    self.desk.confirm = Confirm::None;
                }
            }
        }
        self.metrics = data;
        dismissed
    }
    pub(crate) fn rules_changed(&mut self, rules: &Arc<Vec<Rule>>) {
        if Arc::ptr_eq(rules, &self.snapshot.rules) {
            return;
        }
        self.desk.monitor.filter_rules(rules);
        self.desk.monitor.transition = None;
        if let Some(crate::model::Action::Monitor(Control::Rule { index, disabled })) = self.pending
            && rules
                .iter()
                .any(|rule| rule.index == index && rule.disabled == disabled)
        {
            self.desk.monitor.transition = Some(index);
            self.rule_transition(disabled);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::samples;

    #[test]
    fn activity_projection_truth_table() {
        let mut rows = 0;
        for view in [ConnectionView::Active, ConnectionView::Closed] {
            for sort in [
                ConnectionSort::Latest,
                ConnectionSort::Speed,
                ConnectionSort::Traffic,
            ] {
                for query in ["  ", "chrome.exe", "NO-MATCH", "GOOGLE"] {
                    for flags in 0..32 {
                        let (paused, busy, running, empty, logs) = (
                            flags & 1 != 0,
                            flags & 2 != 0,
                            flags & 4 != 0,
                            flags & 8 != 0,
                            flags & 16 != 0,
                        );
                        let data = if empty {
                            Metrics::default()
                        } else {
                            Metrics::fixture(Stream::Connections)
                        };
                        let mut m = Monitor {
                            view,
                            sort,
                            connection_query: query.into(),
                            paused: [paused, false],
                            tab: if logs { Tab::Logs } else { Tab::Connections },
                            ..Monitor::default()
                        };
                        m.filter_connections(&data);
                        let (label, control, enabled) = m.connection_action(&data, busy, running);
                        let expected = if empty || query == "NO-MATCH" {
                            0
                        } else if query == "GOOGLE" {
                            1
                        } else if view == ConnectionView::Closed {
                            usize::from(query.trim().is_empty()) * 3
                        } else if query.trim().is_empty() {
                            12
                        } else {
                            2
                        };
                        assert_eq!(m.connections.len(), expected);
                        assert_eq!(m.paused(), paused && !logs);
                        let confirmation = m.ask_close(&data);
                        match view {
                            ConnectionView::Closed => {
                                assert_eq!(
                                    (label, control, enabled),
                                    ("清空", Control::ClearClosed, !logs && running && !empty)
                                );
                                assert!(confirmation == Confirm::None);
                            }
                            ConnectionView::Active => {
                                assert_eq!(
                                    label,
                                    if query.trim().is_empty() {
                                        "全部断开"
                                    } else {
                                        "断开匹配"
                                    }
                                );
                                assert_eq!(control, Control::AskClose);
                                assert_eq!(enabled, !logs && running && !busy && expected > 0);
                                if logs || expected == 0 {
                                    assert!(confirmation == Confirm::None);
                                } else if query.trim().is_empty() {
                                    assert!(confirmation == Confirm::CloseAll);
                                } else {
                                    assert!(
                                        matches!(confirmation,Confirm::CloseFiltered(ids) if ids.len()==expected)
                                    );
                                }
                            }
                        }
                        rows += 1;
                    }
                }
            }
        }
        assert_eq!(rows, 768);
    }

    #[test]
    fn both_views_sort_by_totals_timestamp_and_then_uuid() {
        let mut data = Metrics::default();
        let mut frame = samples::connections();
        frame.connections.truncate(3);
        for (i, f) in frame.connections.iter_mut().enumerate() {
            f.started_at_unix_ms = [1, 3, 2][i];
            f.upload_bytes = [500, 1, 0][i];
            f.download_bytes = [0, 0, 100][i];
        }
        let now = std::time::Instant::now();
        data.observe(frame.clone(), 100, now);
        frame.connections[1].upload_bytes += 30;
        frame.connections[2].download_bytes += 10;
        data.observe(frame.clone(), 1100, now + std::time::Duration::from_secs(1));
        let mut monitor = Monitor::default();
        for view in [ConnectionView::Active, ConnectionView::Closed] {
            monitor.view = view;
            if view == ConnectionView::Closed {
                frame.connections.clear();
                data.observe(frame.clone(), 2100, now + std::time::Duration::from_secs(2));
            }
            for (sort, expected) in [
                (
                    ConnectionSort::Latest,
                    if view == ConnectionView::Active {
                        [1, 2, 0]
                    } else {
                        [0, 1, 2]
                    },
                ),
                (ConnectionSort::Speed, [1, 2, 0]),
                (ConnectionSort::Traffic, [0, 2, 1]),
            ] {
                monitor.sort = sort;
                monitor.filter_connections(&data);
                assert_eq!(monitor.connections, expected);
            }
        }
    }

    #[test]
    fn confirmation_only_shrinks_and_a_drawer_survives_history_eviction() -> Result<(), &'static str>
    {
        let mut model = AppModel::new(true, false);
        let mut data = Metrics::default();
        let mut frame = samples::connections();
        let now = std::time::Instant::now();
        data.observe(frame.clone(), 1000, now);
        model.desk.monitor.connection_query = "chrome".into();
        model.samples(data.clone());
        model.desk.confirm = model.desk.monitor.ask_close(&data);
        let id = frame.connections[0].id;
        let detail = ConnectionDetail::find(&data, id).ok_or("missing detail")?;
        model.overlay = Overlay::Connection(Box::new(detail));
        frame.connections.remove(0);
        frame.connections[0].process = Some("chrome.exe".into());
        data.observe(frame, 2000, now + std::time::Duration::from_secs(1));
        model.samples(data.clone());
        assert!(
            matches!(&model.desk.confirm,Confirm::CloseFiltered(ids) if ids==&[ConnectionId::from_u128(10)])
        );
        data.closed = Arc::default();
        model.samples(data);
        assert!(
            matches!(&model.overlay,Overlay::Connection(d) if d.closed_at==Some(2000) && d.flow.id==id)
        );
        model.samples(Metrics::default());
        assert!(!model.drawer());
        assert!(model.desk.confirm == Confirm::None);
        Ok(())
    }

    #[test]
    fn only_overview_and_the_selected_activity_tab_have_a_feed() {
        let mut monitor = Monitor::default();
        for page in Page::ALL {
            let expected = match page {
                Page::Overview => Stream::Overview,
                Page::Activity => Stream::Connections,
                _ => Stream::Idle,
            };
            assert_eq!(monitor.stream(page), expected);
        }
        monitor.paused[Tab::Connections as usize] = true;
        assert!(monitor.paused());
        monitor.tab = Tab::Logs;
        monitor.level = LogLevel::Warning;
        assert!(!monitor.paused());
        assert_eq!(
            monitor.stream(Page::Activity),
            Stream::Logs(LogLevel::Warning)
        );
        assert_eq!(monitor.stream(Page::Rules), Stream::Idle);
    }

    #[test]
    fn search_matches_rule_identity_type_payload_and_target() {
        let rules = samples::rules();
        let mut monitor = Monitor::default();
        for (term, index) in [
            ("gIThub", 1),
            ("domain-keyword", 2),
            ("流媒体", 3),
            ("#0004", 4),
            ("0048", 48),
        ] {
            monitor.query = term.into();
            monitor.filter_rules(&rules);
            assert!(monitor.rules.iter().any(|i| rules[*i].index == index));
        }
        monitor.query.clear();
        for (status, count) in [
            (RuleStatus::All, 48),
            (RuleStatus::Enabled, 42),
            (RuleStatus::Disabled, 6),
        ] {
            monitor.status = status;
            monitor.filter_rules(&rules);
            assert_eq!(monitor.rules.len(), count);
            assert_eq!(monitor.disabled, 6);
        }
    }
    #[test]
    fn large_rule_table_retains_controller_indexes() {
        let template = &samples::rules()[0];
        let rules = (0..12_000)
            .map(|index| Rule {
                index,
                disabled: index % 2 == 0,
                ..template.clone()
            })
            .collect::<Vec<_>>();
        let mut monitor = Monitor {
            status: RuleStatus::Disabled,
            ..Default::default()
        };
        monitor.filter_rules(&rules);
        assert_eq!(monitor.rules.len(), 6000);
        monitor.query = "#11998".into();
        monitor.filter_rules(&rules);
        assert_eq!(monitor.rules, [11_998]);
    }
    #[test]
    fn flow_search_matches_both_route_and_application() {
        let mut data = Metrics::default();
        data.flows = Some(Arc::new(samples::connections()));
        let mut monitor = Monitor::default();
        for term in [
            "GITHUB",
            "chrome.EXE",
            "192.0.2.1",
            "suffix",
            "Victoria",
            "自动选择",
        ] {
            monitor.connection_query = term.into();
            monitor.filter_connections(&data);
            assert!(monitor.connections.contains(&0));
        }
        monitor.connection_query = "SPOTIFY-media".into();
        monitor.filter_connections(&data);
        assert_eq!(monitor.connections, [1]);
        monitor.connection_query = "not-a-host".into();
        monitor.filter_connections(&data);
        assert_eq!(monitor.connections.len(), 0);
    }
    #[test]
    fn log_history_evicts_oldest_before_insert_and_filters_by_threshold() {
        let mut data = Metrics::default();
        for i in 0..2000 {
            data.push_log(samples::log(i));
            assert!(data.logs.len() <= 500);
        }
        assert_eq!(data.logs.len(), 500);
        assert_eq!(data.logs[0].as_ref(), &samples::log(1500));
        let mut monitor = Monitor::default();
        for (level, expected) in [
            (LogLevel::Debug, 500),
            (LogLevel::Info, 416),
            (LogLevel::Warning, 166),
            (LogLevel::Error, 83),
        ] {
            monitor.level = level;
            monitor.filter_logs(&data);
            assert_eq!(monitor.logs.len(), expected);
        }
        monitor.log_query = "TIMEOUT".into();
        monitor.filter_logs(&data);
        assert_eq!(monitor.logs.len(), 83);
        assert!(includes(LogLevel::Error, LogSeverity::Fatal));
    }
}
