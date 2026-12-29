//! Immutable catalogues shared with the UI. Indices are only valid against
//! the exact catalogue that supplied the action.
use super::{Event, Outcome, Snapshot, live::message};
use mihomo_backend::{
    Backend,
    controller::{ProxyProvider, RuleProvider, SubscriptionUsage},
};
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Rules,
    Proxies,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Job {
    Refresh(Kind, Option<usize>),
    Health(usize),
}

impl Job {
    pub(crate) fn kind(self) -> Kind {
        match self {
            Self::Refresh(kind, _) => kind,
            Self::Health(_) => Kind::Proxies,
        }
    }
    pub(crate) fn index(self) -> Option<usize> {
        match self {
            Self::Refresh(_, index) => index,
            Self::Health(i) => Some(i),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) enum List<T> {
    #[default]
    Unloaded,
    Failed(&'static str),
    Ready(Arc<Vec<T>>),
}
impl<T> List<T> {
    pub(crate) fn items(&self) -> &[T] {
        match self {
            Self::Ready(v) => v,
            _ => &[],
        }
    }
    fn store(&mut self, result: mihomo_backend::Result<Vec<T>>) -> Outcome {
        match result {
            Ok(items) => {
                *self = Self::Ready(Arc::new(items));
                Ok("集合已读取")
            }
            Err(e) => {
                let error = message(&e);
                *self = Self::Failed(error);
                Err(error)
            }
        }
    }
}
#[derive(Clone, Default)]
pub(crate) struct Providers {
    pub(crate) rules: List<RuleProvider>,
    pub(crate) proxies: List<ProxyProvider>,
}
const STALE: &str = "集合已变化，请重新选择";

impl Providers {
    pub(crate) fn missing(&self, kind: Kind) -> bool {
        match kind {
            Kind::Rules => matches!(self.rules, List::Unloaded),
            Kind::Proxies => matches!(self.proxies, List::Unloaded),
        }
    }
    pub(super) async fn load(&mut self, b: &Backend, kind: Kind) -> Outcome {
        match kind {
            Kind::Rules => self.rules.store(b.rule_providers().await),
            Kind::Proxies => self.proxies.store(b.proxy_providers().await),
        }
    }
    fn plan(&self, source: &Self, job: Job) -> Result<Vec<(usize, String)>, &'static str> {
        let names = match job.kind() {
            Kind::Rules => plan(&self.rules, &source.rules, job, |p| &p.name),
            Kind::Proxies => plan(&self.proxies, &source.proxies, job, |p| &p.name),
        }?;
        if names.is_empty() {
            return Err(STALE);
        }
        Ok(names)
    }

    pub(super) async fn maintain(
        &self,
        b: &Backend,
        source: &Self,
        job: Job,
        events: &mpsc::UnboundedSender<Event>,
    ) -> Outcome {
        let mut failure = None;
        for (index, name) in self.plan(source, job)? {
            if job.index().is_none() {
                let _ = events.send(Event::ProviderRow(index));
            }
            let result = match job {
                Job::Health(_) => b.healthcheck_proxy_provider(name).await,
                Job::Refresh(Kind::Rules, _) => b.update_rule_provider(name).await,
                Job::Refresh(Kind::Proxies, _) => b.update_proxy_provider(name).await,
            };
            if let Err(e) = result {
                if job.index().is_some() {
                    return Err(message(&e));
                }
                failure = Some("部分集合未能更新，请检查来源后重试");
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(success(job))
    }

    pub(super) fn fixture(nodes: &super::catalog::Nodes) -> Self {
        let timestamp = || Some("2026-12-28T09:42:00+08:00".to_owned());
        let rules = [
            ("常用服务", "HTTP", "domain", "mrs", 18432),
            ("局域网地址", "File", "ipcidr", "yaml", 126),
            ("流媒体", "HTTP", "classical", "yaml", 874),
            ("国内网络", "HTTP", "ipcidr", "mrs", 6240),
        ]
        .map(
            |(name, vehicle, behavior, format, rule_count)| RuleProvider {
                name: name.into(),
                vehicle_type: vehicle.into(),
                behavior: behavior.into(),
                format: Some(format.into()),
                rule_count,
                updated_at: timestamp(),
            },
        );
        let names = nodes
            .groups
            .first()
            .map_or(&[][..], |g| g.members.as_slice());
        let proxies = [("亚洲优选", "HTTP", 0..9), ("全球线路", "File", 9..17)].map(
            |(name, vehicle, range)| ProxyProvider {
                name: name.into(),
                vehicle_type: vehicle.into(),
                proxies: names.get(range).unwrap_or_default().to_vec(),
                updated_at: timestamp(),
                usage: (vehicle == "HTTP").then_some(SubscriptionUsage {
                    upload: 2_400_000_000,
                    download: 36_000_000_000,
                    total: 120_000_000_000,
                    expire: 1_807_920_000,
                }),
            },
        );
        Self {
            rules: List::Ready(Arc::new(rules.into())),
            proxies: List::Ready(Arc::new(proxies.into())),
        }
    }
}

fn plan<T>(
    current: &List<T>,
    source: &List<T>,
    job: Job,
    name: impl Fn(&T) -> &String,
) -> Result<Vec<(usize, String)>, &'static str> {
    let (List::Ready(items), List::Ready(origin)) = (current, source) else {
        return Err(STALE);
    };
    if !Arc::ptr_eq(items, origin) {
        return Err(STALE);
    }
    Ok(items
        .iter()
        .enumerate()
        .filter(|(i, _)| job.index().is_none_or(|index| index == *i))
        .map(|(i, item)| (i, name(item).clone()))
        .collect())
}

fn success(job: Job) -> &'static str {
    match job {
        Job::Health(_) => "集合测速已完成",
        Job::Refresh(Kind::Rules, _) => "规则集已更新",
        Job::Refresh(Kind::Proxies, _) => "代理集合已更新",
    }
}

pub(super) fn preview(s: &mut Snapshot, source: &Providers, job: Job) -> Outcome {
    use super::catalog::Probe;
    let timestamp = || Some("2026-12-30T14:36:00+08:00".to_owned());
    for (i, _) in s.providers.plan(source, job)? {
        match job.kind() {
            Kind::Rules => {
                let List::Ready(rules) = &mut s.providers.rules else {
                    return Err(STALE);
                };
                let provider = Arc::make_mut(rules).get_mut(i).ok_or(STALE)?;
                provider.updated_at = timestamp();
                provider.rule_count += 1;
                s.rules = Arc::new(s.rules.as_ref().clone());
            }
            Kind::Proxies => {
                let List::Ready(proxies) = &mut s.providers.proxies else {
                    return Err(STALE);
                };
                let provider = Arc::make_mut(proxies).get_mut(i).ok_or(STALE)?;
                if matches!(job, Job::Refresh(..)) {
                    provider.updated_at = timestamp();
                }
                for name in &provider.proxies {
                    Arc::make_mut(&mut s.nodes).preview(Probe::Single(name.clone()))?;
                }
            }
        }
    }
    Ok(success(job))
}
