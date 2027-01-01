use crate::monitor::{ConnectionSort, ConnectionView, LEVELS, Monitor, RuleStatus, Tab};
use crate::{
    bridge::catalog::Nodes,
    model::{AppModel, Key, index},
    motion::Pace,
};
use mihomo_backend::{ConfigName, ProfileMode, ProxyStrategy, controller::Proxy};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Strip {
    RuleView,
    Rules,
    Activity,
    ConnectionView,
    ConnectionSort,
    Level,
    Sort,
    Tab,
    Strategy,
    Compilation,
    ImportSource,
}
impl Strip {
    pub(crate) fn options(self) -> (&'static [&'static str], f32) {
        match self {
            Self::RuleView => (&["规则明细", "规则集"], 84.),
            Self::Rules => (&["全部", "已启用", "已禁用"], 60.),
            Self::Activity => (&["实时连接", "内核日志"], 92.),
            Self::ConnectionView => (&["活跃", "已关闭"], 64.),
            Self::ConnectionSort => (&["最新", "速率", "流量"], 48.),
            Self::Level => (&["信息", "警告", "错误", "调试"], 48.),
            Self::Sort => (&["默认", "延迟"], 48.),
            Self::Tab => (&["配置文件", "全局覆写"], 92.),
            Self::Compilation => (&["保留原配置", "仅提取节点"], 104.),
            Self::ImportSource => (&["远程订阅", "节点链接"], 92.),
            Self::Strategy => (&["Auto", "Direct", "Local", "System"], 68.),
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Task {
    Group(usize),
    Pick(usize),
    Single(usize),
    Unfix,
    Test,
    Load,
    Strip(Strip, usize),
    Import,
    Local,
    RefreshAll,
    Activate(usize),
    Validate(usize),
    Refresh(usize),
    Edit(usize),
    Remove(usize),
    ConfirmDelete,
    Cancel,
    Submit,
    Auto,
    Insecure,
    SaveYaml,
    Clear,
    ConfirmClear,
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum ImportSource {
    #[default]
    Remote,
    Links,
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Sort {
    #[default]
    Default,
    Latency,
}
#[derive(Default, PartialEq, Eq)]
pub(crate) enum Confirm {
    #[default]
    None,
    Delete(ConfigName),
    ClearYaml,
    CloseAll,
    CloseFiltered(Vec<mihomo_backend::controller::ConnectionId>),
}
impl Confirm {
    pub(crate) fn cancel_close(&mut self) {
        if matches!(self, Self::CloseAll | Self::CloseFiltered(_)) {
            *self = Self::None;
        }
    }
}
pub(crate) struct EditTarget {
    pub(crate) name: ConfigName,
    pub(crate) remote: bool,
}

#[derive(Default)]
pub(crate) struct Desk {
    pub(crate) monitor: Monitor,
    pub(crate) app_query: String,
    pub(crate) apps: Vec<usize>,
    pub(crate) exempt: usize,
    pub(crate) group: usize,
    pub(crate) sort: Sort,
    pub(crate) order: Arc<Vec<usize>>,
    pub(crate) filter: String,
    pub(crate) rule_view: usize,
    pub(crate) tab: usize,
    pub(crate) import_source: ImportSource,
    pub(crate) strategy: usize,
    pub(crate) mode: ProfileMode,
    pub(crate) automatic: bool,
    pub(crate) insecure: bool,
    pub(crate) edit: Option<EditTarget>,
    pub(crate) confirm: Confirm,
    pub(crate) error: Option<&'static str>,
}
impl Desk {
    pub(crate) fn creation_source(&self) -> Option<ImportSource> {
        self.edit.is_none().then_some(self.import_source)
    }

    pub(crate) fn filter_apps(&mut self, snapshot: &crate::bridge::Snapshot) {
        let mut query = crate::search::Search::new(&self.app_query);
        self.apps.clear();
        self.exempt = 0;
        if let Some(apps) = &snapshot.apps {
            for (i, app) in apps.iter().enumerate() {
                self.exempt += usize::from(app.exempt);
                if query.matches(&app.name) {
                    self.apps.push(i);
                }
            }
        }
    }

    pub(crate) fn selected(&self, s: Strip) -> usize {
        match s {
            Strip::RuleView => self.rule_view,
            Strip::Rules => self.monitor.status as usize,
            Strip::Activity => self.monitor.tab as usize,
            Strip::ConnectionView => self.monitor.view as usize,
            Strip::ConnectionSort => self.monitor.sort as usize,
            Strip::Level => LEVELS
                .iter()
                .position(|level| *level == self.monitor.level)
                .unwrap_or_default(),
            Strip::Tab => self.tab,
            Strip::ImportSource => usize::from(self.import_source == ImportSource::Links),
            Strip::Sort => usize::from(self.sort == Sort::Latency),
            Strip::Compilation => usize::from(self.mode == ProfileMode::ExtractNodes),
            Strip::Strategy => self.strategy,
        }
    }
    pub(crate) const STRATEGIES: [ProxyStrategy; 4] = [
        ProxyStrategy::Auto,
        ProxyStrategy::Direct,
        ProxyStrategy::LocalCore,
        ProxyStrategy::System,
    ];
}
impl AppModel {
    pub(crate) fn strip(&mut self, s: Strip, i: usize) {
        let old = self.desk.selected(s);
        match s {
            Strip::RuleView => self.desk.rule_view = i,
            Strip::Rules => {
                self.desk.monitor.status = match i {
                    1 => RuleStatus::Enabled,
                    2 => RuleStatus::Disabled,
                    _ => RuleStatus::All,
                };
                self.desk.monitor.filter_rules(&self.snapshot.rules);
            }
            Strip::Activity => {
                self.desk.confirm = Confirm::None;
                self.desk.monitor.tab = if i == 1 { Tab::Logs } else { Tab::Connections };
            }
            Strip::ConnectionView => {
                self.desk.confirm.cancel_close();
                self.desk.monitor.view = if i == 1 {
                    ConnectionView::Closed
                } else {
                    ConnectionView::Active
                };
                self.desk.monitor.filter_connections(&self.metrics);
            }
            Strip::ConnectionSort => {
                let Some(&sort) = [
                    ConnectionSort::Latest,
                    ConnectionSort::Speed,
                    ConnectionSort::Traffic,
                ]
                .get(i) else {
                    return;
                };
                self.desk.monitor.sort = sort;
                self.desk.monitor.filter_connections(&self.metrics);
            }
            Strip::Level => {
                if let Some(level) = LEVELS.get(i) {
                    self.desk.monitor.level = *level;
                }
                self.desk.monitor.filter_logs(&self.metrics);
            }
            Strip::Tab => {
                self.desk.tab = i;
                self.desk.confirm = Confirm::None;
                self.desk.error = None;
            }
            Strip::Sort => {
                self.desk.sort = if i == 1 { Sort::Latency } else { Sort::Default };
                self.reorder();
            }
            Strip::Compilation => {
                self.desk.mode = if i == 1 {
                    ProfileMode::ExtractNodes
                } else {
                    ProfileMode::Preserve
                }
            }
            Strip::ImportSource => {
                self.desk.import_source = if i == 1 {
                    ImportSource::Links
                } else {
                    ImportSource::Remote
                };
                self.desk.error = None;
            }
            Strip::Strategy => self.desk.strategy = i,
        }
        self.glide(Key::Strip(s), Pace::Control, index(old), index(i));
    }
    pub(crate) fn reorder(&mut self) {
        let d = &mut self.desk;
        if d.group >= self.snapshot.nodes.groups.len() {
            d.group = 0;
        }
        d.order = Arc::new(filtered(
            &self.snapshot.nodes,
            d.group,
            &d.filter,
            d.sort == Sort::Latency,
        ));
    }
}
pub(crate) fn delay(p: &Proxy) -> String {
    if p.alive {
        p.delay_ms.map_or_else(|| "—".into(), |v| format!("{v} ms"))
    } else {
        "超时".into()
    }
}
pub(crate) fn filtered(data: &Nodes, group: usize, query: &str, sort: bool) -> Vec<usize> {
    let Some(g) = data.groups.get(group) else {
        return Vec::new();
    };
    let mut q = crate::search::Search::new(query);
    let mut order: Vec<_> = g
        .members
        .iter()
        .enumerate()
        .filter(|(_, n)| {
            q.matches(n) || data.entries.get(*n).is_some_and(|p| q.matches(&p.protocol))
        })
        .map(|(i, _)| i)
        .collect();
    if sort {
        order.sort_by_cached_key(|i| {
            data.entries
                .get(&g.members[*i])
                .and_then(|p| p.delay_ms.filter(|_| p.alive))
                .map_or(u32::MAX, std::num::NonZeroU32::get)
        });
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use mihomo_backend::controller::{GroupKind, ProxyGroup};
    use std::{collections::HashMap, num::NonZeroU32};

    fn sample_nodes() -> Nodes {
        let mut entries = HashMap::new();
        for (name, protocol, alive, ms) in [
            ("Tokyo 01", "VLESS", true, Some(48)),
            ("Paris", "VLESS", false, None),
            ("HK 01", "HY2", true, Some(22)),
            ("DIRECT", "DIRECT", true, None),
        ] {
            entries.insert(
                name.into(),
                Proxy {
                    name: name.into(),
                    protocol: protocol.into(),
                    udp: true,
                    alive,
                    delay_ms: ms.and_then(NonZeroU32::new),
                },
            );
        }
        Nodes {
            read: crate::bridge::catalog::NodeRead::Ready,
            groups: vec![ProxyGroup {
                name: "Auto".into(),
                kind: GroupKind::UrlTest,
                members: vec![
                    "Tokyo 01".into(),
                    "Paris".into(),
                    "HK 01".into(),
                    "DIRECT".into(),
                ],
                selected: Some("HK 01".into()),
                fixed: None,
            }],
            entries,
        }
    }

    #[test]
    fn filtered_matches_name_and_protocol_and_sorts_live_delays_first() {
        let nodes = sample_nodes();
        assert_eq!(filtered(&nodes, 0, "", false), vec![0, 1, 2, 3]);
        assert_eq!(filtered(&nodes, 0, "", true), vec![2, 0, 1, 3]);
        assert_eq!(filtered(&nodes, 0, "hy2", false), vec![2]);
        assert_eq!(filtered(&nodes, 0, "vless", true), vec![0, 1]);
        assert_eq!(filtered(&nodes, 99, "", false), Vec::<usize>::new());
    }

    #[test]
    fn delay_formats_live_unmeasured_and_dead_proxies() {
        let nodes = sample_nodes();
        assert_eq!(delay(&nodes.entries["HK 01"]), "22 ms");
        assert_eq!(delay(&nodes.entries["DIRECT"]), "—");
        assert_eq!(delay(&nodes.entries["Paris"]), "超时");
    }
}
