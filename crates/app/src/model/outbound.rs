//! The displayed group and the click target come from the same catalog revision.
use super::AppModel;
use crate::bridge::{
    State,
    catalog::{NodeRead, Nodes},
};
use mihomo_backend::{
    config::RoutingMode,
    controller::{GroupKind, Proxy, ProxyGroup},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GroupTarget {
    catalogue: u64,
    pub(crate) index: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outbound<'a> {
    Direct,
    Unavailable(&'static str),
    Group {
        target: GroupTarget,
        name: &'a str,
        member: &'a str,
        proxy: Option<&'a Proxy>,
    },
}

fn selection(group: &ProxyGroup) -> Option<&str> {
    group
        .fixed
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| group.selected.as_deref().filter(|s| !s.is_empty()))
}

// Rules and nested selectors can route a lookup through another group.
// Compare the selected names, never catalogue identity or delay samples.
pub(super) fn same_selections(before: &Nodes, after: &Nodes) -> bool {
    fn key(group: &ProxyGroup) -> (&str, Option<&str>) {
        (&group.name, selection(group))
    }
    before.read == after.read
        && before
            .groups
            .iter()
            .map(key)
            .eq(after.groups.iter().map(key))
}

fn primary(groups: &[ProxyGroup], current: usize, mode: RoutingMode) -> Option<usize> {
    let usable = |g: &ProxyGroup| !g.name.trim().is_empty() && g.name != "GLOBAL";
    match mode {
        RoutingMode::Direct => None,
        RoutingMode::Global => groups.iter().position(|g| g.name == "GLOBAL"),
        RoutingMode::Rule => {
            if groups.get(current).is_some_and(usable) {
                return Some(current);
            }
            let first = |kind| groups.iter().position(|g| usable(g) && g.kind == kind);
            groups
                .iter()
                .position(|g| g.name == "节点选择")
                .or_else(|| first(GroupKind::Selector))
                .or_else(|| first(GroupKind::UrlTest))
                .or_else(|| groups.iter().position(usable))
        }
    }
}

impl AppModel {
    pub(crate) fn outbound(&self) -> Outbound<'_> {
        let s = &self.snapshot;
        match s.state {
            State::Running => {}
            State::Connecting
            | State::Offline
            | State::Stopped
            | State::Starting
            | State::Reloading
            | State::Stopping
            | State::Retrying
            | State::Failed(_) => {
                return Outbound::Unavailable(s.state.title());
            }
        }
        let mode = s.mode();
        if mode == RoutingMode::Direct {
            return Outbound::Direct;
        }
        match s.nodes.read {
            NodeRead::Waiting => return Outbound::Unavailable("正在读取策略组…"),
            NodeRead::Failed => return Outbound::Unavailable("策略组读取失败"),
            NodeRead::Ready => {}
        }
        let groups = &s.nodes.groups;
        let Some(index) = primary(groups, self.desk.group, mode) else {
            return Outbound::Unavailable(if mode == RoutingMode::Global {
                "未找到 GLOBAL 策略组"
            } else {
                "暂无可用策略组"
            });
        };
        let group = &groups[index];
        let selected = selection(group);
        Outbound::Group {
            target: GroupTarget {
                catalogue: self.catalogue_generation,
                index,
            },
            name: &group.name,
            member: selected.map_or("自动分配", |name| name),
            proxy: selected.and_then(|name| s.nodes.entries.get(name)),
        }
    }

    pub(crate) fn current_group_target(&self, target: GroupTarget) -> bool {
        matches!(self.outbound(), Outbound::Group { target: current, .. } if current == target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::Snapshot;
    use mihomo_backend::lifecycle::{AppliedConfig, CoreFailure, LiveRuntime};
    use std::sync::Arc;

    fn group(name: &str, kind: GroupKind) -> ProxyGroup {
        ProxyGroup {
            name: name.into(),
            kind,
            members: vec!["Tokyo".into(), "Auto".into()],
            selected: Some("Tokyo".into()),
            fixed: None,
        }
    }

    #[test]
    fn rule_priority_excludes_global_and_preserves_a_valid_group() {
        use GroupKind::{Fallback, Selector, UrlTest};
        let mut groups = vec![
            group("GLOBAL", Selector),
            group("视频", Fallback),
            group("自动", UrlTest),
            group("手动", Selector),
            group("节点选择", Selector),
        ];
        assert_eq!(primary(&groups, 1, RoutingMode::Rule), Some(1));
        assert_eq!(primary(&groups, 99, RoutingMode::Global), Some(0));
        assert_eq!(primary(&groups, 4, RoutingMode::Direct), None);
        for index in (1..=4).rev() {
            assert_eq!(primary(&groups, 0, RoutingMode::Rule), Some(index));
            assert_eq!(primary(&groups, 99, RoutingMode::Rule), Some(index));
            groups.truncate(index);
        }
        assert_eq!(primary(&groups, 0, RoutingMode::Rule), None);
    }

    #[test]
    fn outbound_uses_live_mode_and_rejects_replaced_catalogs() -> Result<(), &'static str> {
        let mut model = AppModel::new(true, false);
        let mut s = Snapshot::empty(State::Running);
        s.settings.runtime.mode = RoutingMode::Direct;
        s.applied = Some(AppliedConfig {
            digest: mihomo_backend::update::Sha256Digest([1; 32]),
            runtime: LiveRuntime {
                mixed_port: s.settings.runtime.mixed_port,
                mode: RoutingMode::Global,
                tun_enabled: false,
            },
        });
        let nodes = Arc::make_mut(&mut s.nodes);
        nodes.read = NodeRead::Ready;
        let mut global = group("GLOBAL", GroupKind::Selector);
        global.fixed = Some("Auto".into());
        nodes.groups = vec![group("Auto", GroupKind::UrlTest), global];
        model.receive(s.clone());
        let Outbound::Group {
            target,
            name: "GLOBAL",
            member: "Auto",
            proxy: None,
        } = model.outbound()
        else {
            return Err("expected the fixed nested member");
        };
        assert!(model.current_group_target(target));
        Arc::make_mut(&mut s.nodes).groups[1].fixed = None;
        model.receive(s.clone());
        assert!(!model.current_group_target(target));
        assert!(matches!(
            model.outbound(),
            Outbound::Group {
                member: "Tokyo",
                ..
            }
        ));
        Arc::make_mut(&mut s.nodes).groups[1].selected = None;
        model.receive(s);
        assert!(matches!(
            model.outbound(),
            Outbound::Group {
                member: "自动分配",
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn outbound_distinguishes_read_results_and_inactive_states() {
        let mut model = AppModel::new(true, false);
        for state in [
            State::Connecting,
            State::Offline,
            State::Stopped,
            State::Starting,
            State::Reloading,
            State::Stopping,
            State::Retrying,
            State::Failed(CoreFailure::Spawn),
        ] {
            model.snapshot.state = state;
            model.snapshot.settings.runtime.mode = RoutingMode::Direct;
            assert_eq!(model.outbound(), Outbound::Unavailable(state.title()));
        }
        model.snapshot.state = State::Running;
        assert_eq!(model.outbound(), Outbound::Direct);
        model.snapshot.settings.runtime.mode = RoutingMode::Rule;
        for (read, reason) in [
            (NodeRead::Waiting, "正在读取策略组…"),
            (NodeRead::Failed, "策略组读取失败"),
            (NodeRead::Ready, "暂无可用策略组"),
        ] {
            Arc::make_mut(&mut model.snapshot.nodes).read = read;
            assert_eq!(model.outbound(), Outbound::Unavailable(reason));
        }
        model.snapshot.settings.runtime.mode = RoutingMode::Global;
        assert_eq!(
            model.outbound(),
            Outbound::Unavailable("未找到 GLOBAL 策略组")
        );
    }
}
