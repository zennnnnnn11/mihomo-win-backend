//! Projection shared by the authenticated service and isolated preview.
use super::{Outcome, Snapshot};
use mihomo_backend::{
    ConfigName, ProxyStrategy, SourceKind, SubscriptionImportOptions, SubscriptionOptionsPatch,
    SubscriptionRefreshIssue, SubscriptionUsage,
    controller::{GroupKind, Proxy, ProxyGroup},
};
use std::{collections::HashMap, num::NonZeroU32, path::PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum NodeRead {
    #[default]
    Waiting,
    Ready,
    Failed,
}

#[derive(Clone, Default)]
pub(crate) struct Nodes {
    pub(crate) read: NodeRead,
    pub(crate) groups: Vec<ProxyGroup>,
    pub(crate) entries: HashMap<String, Proxy>,
}
pub(crate) enum Probe {
    Load,
    Select(String, String),
    Unfix(String),
    Single(String),
    Group { group: String, keep_fixed: bool },
}
impl Nodes {
    pub(crate) fn delay(&mut self, name: &str, value: Option<NonZeroU32>) {
        if let Some(v) = self.entries.get_mut(name) {
            v.alive = value.is_some();
            v.delay_ms = value;
        }
    }
    pub(crate) fn preview(&mut self, op: Probe) -> Outcome {
        match op {
            Probe::Load => self.read = NodeRead::Ready,
            Probe::Select(name, node) => {
                let g = self
                    .groups
                    .iter_mut()
                    .find(|v| v.name == name && v.members.contains(&node))
                    .ok_or("线路已变化，请刷新")?;
                if g.kind != GroupKind::Selector {
                    g.fixed = Some(node.clone());
                }
                g.selected = Some(node);
            }
            Probe::Unfix(name) => {
                let g = self
                    .groups
                    .iter_mut()
                    .find(|v| v.name == name)
                    .ok_or("策略组已变化")?;
                g.fixed = None;
                g.selected = g.members.first().cloned();
            }
            Probe::Single(name) => {
                let p = self.entries.get(&name).ok_or("线路不存在")?;
                self.delay(
                    &name,
                    NonZeroU32::new(p.delay_ms.map_or(54, |n| n.get() % 300 + 7)),
                );
            }
            Probe::Group { group, keep_fixed } => {
                let g = self
                    .groups
                    .iter_mut()
                    .find(|v| v.name == group)
                    .ok_or("策略组已变化")?;
                if !keep_fixed {
                    g.fixed = None;
                }
                for (i, name) in g.members.clone().iter().enumerate() {
                    let n = u32::try_from(i).unwrap_or_default();
                    self.delay(
                        name,
                        if i % 8 == 7 {
                            None
                        } else {
                            NonZeroU32::new(24 + n * 19)
                        },
                    );
                }
            }
        }
        Ok("线路已更新")
    }
}
#[derive(Clone)]
pub(crate) struct Remote {
    pub(crate) masked_url: String,
    pub(crate) kind: Option<SourceKind>,
    pub(crate) usage: Option<SubscriptionUsage>,
    pub(crate) strategy: ProxyStrategy,
    pub(crate) auto: bool,
    pub(crate) insecure: bool,
    pub(crate) interval: Option<u64>,
    pub(crate) effective: Option<u64>,
    pub(crate) updated: Option<u64>,
    pub(crate) issue: Option<SubscriptionRefreshIssue>,
}
#[derive(Clone)]
pub(crate) struct Profile {
    pub(crate) has_override: bool,
    pub(crate) revision: Option<std::sync::Arc<mihomo_backend::ProfileRevision>>,
    pub(crate) name: ConfigName,
    pub(crate) display: String,
    pub(crate) mode: mihomo_backend::ProfileMode,
    pub(crate) remote: Option<Remote>,
}
// No Debug implementation: URLs, pasted nodes and overrides may contain credentials.
pub(crate) enum ProfileOp {
    Import {
        name: ConfigName,
        display: String,
        url: String,
        options: SubscriptionImportOptions,
    },
    ShareLinks {
        name: ConfigName,
        display: Option<String>,
        text: String,
    },
    Local(PathBuf),
    Refresh(ConfigName),
    RefreshAll,
    Activate(ConfigName),
    Validate(ConfigName),
    Edit {
        name: ConfigName,
        display: Option<String>,
        mode: Option<mihomo_backend::ProfileMode>,
        patch: Option<SubscriptionOptionsPatch>,
    },
    Delete(ConfigName),
    Override(Option<String>),
    Independent {
        expected: std::sync::Arc<mihomo_backend::ProfileRevision>,
        committed: tokio::sync::oneshot::Sender<mihomo_backend::ProfileRevision>,
        yaml: Option<String>,
    },
}

pub(super) const URL_SAVED: &str = "订阅链接已保存，点「刷新」即可下载新配置";

pub(super) fn link_error(error: mihomo_backend::SubscriptionError) -> &'static str {
    use mihomo_backend::SubscriptionError as Error;
    match error {
        Error::SubscriptionUrl => "这看起来是远程订阅链接，请切换到「远程订阅」导入",
        Error::YamlInput => "请使用「导入本地 YAML」导入配置文件",
        Error::HtmlResponse => "内容为网页，请粘贴节点链接",
        Error::TooLarge => "节点内容或生成的配置超过 8 MiB，请减少节点数量",
        Error::InvalidDisplayName => "请使用名称，不要在此输入链接",
        Error::InvalidProfile => "节点配置未通过检查，请检查链接内容",
        Error::InvalidUrl
        | Error::InvalidHeader
        | Error::InvalidTimeout
        | Error::InvalidProxy
        | Error::Transport
        | Error::HttpStatus(_)
        | Error::InvalidRedirect
        | Error::RedirectLimit
        | Error::InvalidEncoding
        | Error::EmptyNodes => "未识别到有效节点，请检查链接或 Base64 内容",
    }
}

pub(crate) fn slug(
    input: &str,
    display: &str,
    existing: &[Profile],
) -> Result<ConfigName, &'static str> {
    let used = |n: &ConfigName| existing.iter().any(|p| p.name == *n);
    let input = input.trim();
    if !input.is_empty() {
        let n = format!("{}.yaml", input.strip_suffix(".yaml").unwrap_or(input))
            .parse()
            .map_err(|_| "标识限 1–64 个小写字母、数字、短横线或下划线，首位须为字母或数字")?;
        if used(&n) {
            return Err("该标识已存在，请更换标识");
        }
        return Ok(n);
    }
    let base = display
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let base = if base.is_empty() {
        "profile"
    } else {
        &base[..base.len().min(48)]
    };
    for i in 0..=existing.len() + 1 {
        let candidate = if i == 0 {
            format!("{base}.yaml")
        } else {
            format!("{base}-{i}.yaml")
        };
        if let Ok(n) = candidate.parse()
            && !used(&n)
        {
            return Ok(n);
        }
    }
    Err("无法生成可用的配置标识")
}

impl Snapshot {
    pub(crate) fn active_profile(&self) -> Option<&Profile> {
        let name = self.settings.active_profile.as_ref()?;
        self.library.iter().find(|p| &p.name == name)
    }

    pub(super) fn sync_profile(&mut self) {
        self.profiles = Some(self.library.len());
        let current = self.active_profile();
        let usage = current.and_then(|p| p.remote.as_ref()?.usage);
        self.profile = current.map(|p| p.display.clone());
        self.usage = usage;
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) compiled: Option<super::library::PreviewDigest>,
    pub(super) schedule: super::worker::Schedule,
    pub(super) nodes: std::sync::Arc<Nodes>,
    pub(super) errors: HashMap<ConfigName, SubscriptionRefreshIssue>,
}

// A dropped editor cancels its private receipt. The shared snapshot is still
// published, so a new window always observes the committed revision.
pub(super) fn acknowledge<T>(sender: tokio::sync::oneshot::Sender<T>, value: T) {
    if let Err(cancelled) = sender.send(value) {
        drop(cancelled);
    }
}
