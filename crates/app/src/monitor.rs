//! Cached row indexes keep searches off the animation and hover paths.
use crate::{
    bridge::{Metrics, Stream},
    model::{AppModel, Page},
    search::Search,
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
#[derive(Default)]
pub(crate) struct Monitor {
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
            _ => return None,
        };
        (!changes.is_empty()).then(|| crate::bridge::Command::SetRulesDisabled {
            source: source.clone(),
            changes,
        })
    }
    pub(crate) fn filter_connections(&mut self, data: &Metrics) {
        self.connections.clear();
        let mut query = Search::new(&self.connection_query);
        let address = query.address();
        if let Some(flows) = &data.flows {
            self.connections.extend(
                flows
                    .connections
                    .iter()
                    .enumerate()
                    .filter(|(_, flow)| matches_connection(flow, &mut query, address))
                    .map(|(i, _)| i),
            );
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
    pub(crate) fn samples(&mut self, data: Metrics) {
        if !Arc::ptr_eq(&data.logs, &self.metrics.logs) {
            self.desk.monitor.filter_logs(&data);
        }
        let flows_changed = match (&data.flows, &self.metrics.flows) {
            (Some(new), Some(old)) => !Arc::ptr_eq(new, old),
            (None, None) => false,
            _ => true,
        };
        if flows_changed {
            if data.flows.is_none() && self.desk.confirm == crate::workspace::Confirm::CloseAll {
                self.desk.confirm = crate::workspace::Confirm::None;
            }
            self.desk.monitor.filter_connections(&data);
        }
        self.metrics = data;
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
