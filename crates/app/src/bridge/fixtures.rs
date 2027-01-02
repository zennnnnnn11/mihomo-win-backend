use super::{
    Outcome, Snapshot, State,
    catalog::{NodeRead, Nodes, Profile, ProfileOp, Remote, URL_SAVED, link_error, slug},
    live::message,
};
use mihomo_backend::{
    ConfigName, SourceKind, SubscriptionError, SubscriptionImportOptions, SubscriptionOptionsPatch,
    SubscriptionRefreshIssue,
    controller::{GroupKind, Proxy, ProxyGroup},
    update::Sha256Digest,
};
use mihomo_subscription::{SubscriptionSchedule, SubscriptionUrl};
use std::{collections::HashMap, num::NonZeroU32, sync::Arc};

fn nodes() -> Nodes {
    let mut data = Nodes {
        read: NodeRead::Ready,
        ..Nodes::default()
    };
    let mut names = Vec::new();
    for (place, protocol, ms) in [
        ("东京 · Tokyo 01", "VLESS", 38),
        ("香港 · Victoria", "HY2", 24),
        ("新加坡 · Marina", "TUIC", 68),
        ("苏黎世 · Zürich", "Trojan", 160),
        ("首尔 · Seoul", "SS", 42),
        ("伦敦 · Thames", "AnyTLS", 208),
        ("洛杉矶 · Pacific", "HY2", 132),
        ("巴黎 · Seine", "VLESS", 0),
        ("台北 · Taipei", "SS", 56),
        ("法兰克福 · Main", "Trojan", 187),
        ("悉尼 · Harbour", "TUIC", 118),
        ("纽约 · Hudson", "VLESS", 229),
        ("大阪 · Osaka", "HY2", 51),
        ("阿姆斯特丹 · AMS", "SS", 183),
        ("多伦多 · Toronto", "Trojan", 202),
        ("米兰 · Milano", "AnyTLS", 0),
        ("东京 · Tokyo 02", "VLESS", 44),
        ("DIRECT", "DIRECT", 0),
    ] {
        names.push(place.to_owned());
        data.entries.insert(
            place.into(),
            Proxy {
                name: place.into(),
                protocol: protocol.into(),
                udp: true,
                alive: ms != 0 || protocol == "DIRECT",
                delay_ms: NonZeroU32::new(ms),
            },
        );
    }
    for (name, kind, selected, count) in [
        ("手动选择", GroupKind::Selector, 3, 18),
        ("流媒体", GroupKind::Fallback, 0, 9),
        ("自动选择", GroupKind::UrlTest, 1, 18),
        ("负载均衡", GroupKind::LoadBalance, 2, 12),
    ] {
        data.groups.push(ProxyGroup {
            name: name.into(),
            kind,
            members: names[..count].to_vec(),
            selected: Some(names[selected].clone()),
            fixed: (kind == GroupKind::UrlTest).then(|| names[selected].clone()),
        });
    }
    data
}

const PACIFIC: &str = "https://pacific.example/sub/fixture";
const PROVIDER_INTERVAL: u64 = 360;
const HTTP_FAILURE: SubscriptionRefreshIssue =
    SubscriptionRefreshIssue::Download(SubscriptionError::HttpStatus(403));

// Two different credentials can produce identical masks. Keep only a digest
// of the parsed source on the preview worker, never in a desktop snapshot.
struct Source {
    digest: Sha256Digest,
    server_interval: Option<u64>,
}

#[derive(Default)]
pub(super) struct Sources {
    remote: HashMap<ConfigName, Source>,
    overrides: HashMap<ConfigName, String>,
    imports: HashMap<ConfigName, String>,
    generation: u64,
}

impl Source {
    fn effective(&self, interval: Option<u64>) -> Option<u64> {
        interval
            .or(self.server_interval)
            .map(|m| m.max(SubscriptionSchedule::MIN_INTERVAL_MINUTES))
    }
}

impl Sources {
    pub(super) fn raw(&self, name: &ConfigName) -> String {
        self.imports
            .get(name)
            .cloned()
            .unwrap_or_else(|| super::inspect::fixture(name))
    }
    pub(super) fn local(&self, name: &ConfigName) -> Option<&str> {
        self.overrides.get(name).map(String::as_str)
    }

    pub(super) fn compile(
        &self,
        p: &Profile,
        settings: &mihomo_backend::Settings,
        local: Option<&str>,
    ) -> mihomo_config::Result<String> {
        mihomo_config::compile_profile_layered(
            self.raw(&p.name).as_bytes(),
            p.mode,
            false,
            &settings.runtime,
            mihomo_config::Overrides {
                global: settings.override_yaml.as_deref().map(str::as_bytes),
                profile: local.map(str::as_bytes),
            },
        )
    }

    pub(super) fn project(&mut self, s: &mut Snapshot) {
        for p in &mut s.library {
            if p.revision.is_some() {
                continue;
            }
            self.generation = self.generation.wrapping_add(1);
            p.has_override = self.overrides.contains_key(&p.name);
            p.revision = Some(Arc::new(mihomo_backend::ProfileRevision {
                metadata: mihomo_backend::ProfileMetadata {
                    config: p.name.clone(),
                    display_name: p.display.clone(),
                    mode: p.mode,
                    proxy_fragment: false,
                    modified_at_unix_ms: self.generation,
                    sha256: mihomo_config::digest(self.raw(&p.name).as_bytes()),
                },
                override_sha256: self
                    .local(&p.name)
                    .map(|text| mihomo_config::digest(text.as_bytes())),
            }));
        }
    }

    fn remote(
        &mut self,
        name: &ConfigName,
        url: &SubscriptionUrl,
        o: &SubscriptionImportOptions,
    ) -> Remote {
        let source = Source {
            digest: mihomo_config::digest(url.as_str().as_bytes()),
            server_interval: Some(PROVIDER_INTERVAL),
        };
        let effective = source.effective(o.update_interval_minutes);
        self.remote.insert(name.clone(), source);
        Remote {
            masked_url: url.masked(),
            kind: Some(SourceKind::ClashYaml),
            usage: None,
            strategy: o.proxy_strategy,
            auto: o.auto_update,
            insecure: o.accept_invalid_certs,
            interval: o.update_interval_minutes,
            effective,
            updated: Some(1_797_120_000_000),
            issue: None,
        }
    }

    fn edit(
        &mut self,
        p: &mut Profile,
        opts: &SubscriptionOptionsPatch,
    ) -> Result<bool, &'static str> {
        let r = p.remote.as_mut().ok_or("订阅不存在")?;
        let source = self.remote.get_mut(&p.name).ok_or("订阅不存在")?;
        if let Some(input) = &opts.url {
            let url =
                SubscriptionUrl::parse(input).map_err(|_| "请输入有效的 HTTP 或 HTTPS 订阅链接")?;
            let digest = mihomo_config::digest(url.as_str().as_bytes());
            if digest != source.digest {
                source.digest = digest;
                source.server_interval = None;
                r.masked_url = url.masked();
                r.usage = None;
                r.issue = None;
            }
        }
        r.auto = opts.auto_update.unwrap_or(r.auto);
        r.strategy = opts.proxy_strategy.unwrap_or(r.strategy);
        r.interval = opts.update_interval_minutes.unwrap_or(r.interval);
        r.effective = source.effective(r.interval);
        r.insecure = opts.accept_invalid_certs.unwrap_or(r.insecure);
        Ok(opts.url.is_some())
    }

    fn refresh_profile(
        &mut self,
        p: &mut Profile,
        settings: &mihomo_backend::Settings,
        batch: bool,
    ) -> Result<(), &'static str> {
        let compiled = self.compile(p, settings, self.local(&p.name));
        let remote = p.remote.as_mut().ok_or("订阅不存在")?;
        if let Err(error) = compiled {
            remote.issue = Some(SubscriptionRefreshIssue::Download(
                SubscriptionError::InvalidProfile,
            ));
            return Err(message(&error.into()));
        }
        self.refresh(&p.name, remote, batch)?;
        if remote.issue.is_none() {
            // Like the store, a successful replacement advances the revision
            // even if these deterministic fixture bytes did not change.
            p.revision = None;
        }
        Ok(())
    }

    fn refresh(
        &mut self,
        name: &ConfigName,
        r: &mut Remote,
        batch: bool,
    ) -> Result<(), &'static str> {
        let source = self.remote.get_mut(name).ok_or("订阅不存在")?;
        if batch && source.digest == mihomo_config::digest(PACIFIC.as_bytes()) {
            r.issue = Some(HTTP_FAILURE);
        } else {
            source.server_interval = Some(PROVIDER_INTERVAL);
            r.effective = source.effective(r.interval);
            r.issue = None;
            r.updated = Some(1_797_141_600_000);
        }
        Ok(())
    }
}
pub(super) fn seed(s: &mut Snapshot) -> Sources {
    let mut sources = Sources::default();
    s.nodes = Arc::new(nodes());
    s.settings.override_yaml = Some(
        "# Clearway · 全局覆写
# 界面设置优先，其他选项可在这里调整。

profile:
  store-selected: true

sniffer:
  force-domain:
    - '+.example.org'
"
        .into(),
    );
    for (id, title, url) in [
        (
            "alpine.yaml",
            "Zürich · Alpine",
            "https://alpine.example/api/v1/client/subscribe?fixture",
        ),
        ("studio.yaml", "工作室 · Studio", ""),
        ("pacific.yaml", "太平洋 · Pacific", PACIFIC),
    ] {
        let Ok(name) = id.parse::<mihomo_backend::ConfigName>() else {
            continue;
        };
        let mut sub = if url.is_empty() {
            None
        } else {
            let Ok(url) = SubscriptionUrl::parse(url) else {
                continue;
            };
            Some(sources.remote(&name, &url, &SubscriptionImportOptions::default()))
        };
        let mut mode = mihomo_backend::ProfileMode::Preserve;
        if let Some(r) = &mut sub {
            if s.library.is_empty() {
                s.settings.active_profile = Some(name.clone());
                r.usage = s.usage.map(|mut u| {
                    u.expire = 1_802_908_800;
                    u
                });
            } else {
                mode = mihomo_backend::ProfileMode::ExtractNodes;
                r.kind = Some(SourceKind::ShareLinks);
                r.issue = Some(HTTP_FAILURE);
            }
        }
        s.library.push(Profile {
            has_override: false,
            revision: None,
            name,
            display: title.into(),
            mode,
            remote: sub,
        });
    }
    sources
}
fn import_links(
    sources: &mut Sources,
    s: &mut Snapshot,
    name: mihomo_backend::ConfigName,
    display: Option<&str>,
    text: &str,
) -> Outcome {
    if s.library.iter().any(|p| p.name == name) {
        return Err(message(&mihomo_backend::Error::ProfileExists));
    }
    let links = mihomo_subscription::decode_share_links(text.as_bytes(), &s.settings.runtime)
        .map_err(link_error)?;
    let display = links.display_name(display, &name).map_err(link_error)?;
    sources.imports.insert(
        name.clone(),
        String::from_utf8(links.yaml).map_err(|_| "节点配置编码无效")?,
    );
    s.library.push(Profile {
        has_override: false,
        revision: None,
        name,
        display,
        mode: mihomo_backend::ProfileMode::ExtractNodes,
        remote: None,
    });
    Ok("节点已导入")
}

fn validate(s: &Snapshot, sources: &Sources, name: &ConfigName) -> Outcome {
    let p = s
        .library
        .iter()
        .find(|p| &p.name == name)
        .ok_or("配置不存在")?;
    sources
        .compile(p, &s.settings, sources.local(name))
        .map_err(|e| message(&e.into()))?;
    Ok("示例配置检查通过")
}

fn import_remote(
    s: &mut Snapshot,
    sources: &mut Sources,
    name: ConfigName,
    display: String,
    url: &str,
    options: &SubscriptionImportOptions,
) -> Outcome {
    if s.library.iter().any(|p| p.name == name) {
        return Err("配置标识已存在");
    }
    let url = SubscriptionUrl::parse(url).map_err(|_| "请输入有效的订阅链接")?;
    let remote = sources.remote(&name, &url, options);
    s.library.push(Profile {
        has_override: false,
        revision: None,
        name,
        display,
        mode: options.mode,
        remote: Some(remote),
    });

    Ok("预览配置已更新")
}

fn save_override(
    s: &mut Snapshot,
    sources: &mut Sources,
    expected: &mihomo_backend::ProfileRevision,
    yaml: Option<String>,
) -> Result<mihomo_backend::ProfileRevision, &'static str> {
    let name = &expected.metadata.config;
    let p = s
        .library
        .iter_mut()
        .find(|p| &p.name == name)
        .ok_or("配置不存在")?;
    if p.revision.as_deref() != Some(expected) {
        return Err("配置已更改，请刷新后重试");
    }
    sources
        .compile(p, &s.settings, yaml.as_deref())
        .map_err(|e| message(&e.into()))?;
    if sources.local(name) != yaml.as_deref() {
        if let Some(text) = yaml {
            sources.overrides.insert(name.clone(), text);
        } else {
            sources.overrides.remove(name);
        }
        p.revision = None;
    }
    sources.project(s);
    let saved = s
        .library
        .iter()
        .find(|p| &p.name == name)
        .and_then(|p| p.revision.as_deref())
        .ok_or("配置不存在")?;

    Ok(saved.clone())
}

fn global(s: &mut Snapshot, sources: &Sources, yaml: Option<String>) -> Outcome {
    let mut next = s.settings.clone();
    next.override_yaml = yaml;
    if let Some(p) = s.active_profile() {
        sources.compile(p, &next, sources.local(&p.name))
    } else {
        mihomo_config::compile(
            b"{}",
            &next.runtime,
            next.override_yaml.as_deref().map(str::as_bytes),
        )
    }
    .map_err(|e| message(&e.into()))?;
    s.settings = next;

    Ok("预览配置已更新")
}

fn import_local(s: &mut Snapshot) -> Outcome {
    let name = slug("", "Local", &s.library)?;
    s.library.push(Profile {
        has_override: false,
        revision: None,
        name,
        display: "本地示例 · Local".into(),
        mode: mihomo_backend::ProfileMode::ExtractNodes,
        remote: None,
    });
    Ok("预览配置已更新")
}

pub(super) fn apply(s: &mut Snapshot, sources: &mut Sources, op: ProfileOp) -> Outcome {
    match op {
        ProfileOp::Import {
            name,
            display,
            url,
            options,
        } => {
            return import_remote(s, sources, name, display, &url, &options);
        }
        ProfileOp::ShareLinks {
            name,
            display,
            text,
        } => return import_links(sources, s, name, display.as_deref(), &text),
        ProfileOp::Local(_) => {
            return import_local(s);
        }
        ProfileOp::Activate(name) => {
            validate(s, sources, &name)?;
            s.settings.active_profile = Some(name);
            s.state = State::Running;
        }
        ProfileOp::Validate(name) => return validate(s, sources, &name),
        ProfileOp::Delete(name) => {
            if s.settings.active_profile.as_ref() == Some(&name) {
                if s.state == State::Running {
                    return Err("请先停止内核或切换配置");
                }
                s.settings.active_profile = None;
            }
            s.library.retain(|p| p.name != name);
            sources.remote.remove(&name);
            sources.overrides.remove(&name);
            sources.imports.remove(&name);
        }
        ProfileOp::Edit {
            name,
            display,
            mode,
            patch,
        } => {
            let p = s
                .library
                .iter_mut()
                .find(|p| p.name == name)
                .ok_or("配置不存在")?;
            if let Some(proposed) = mode {
                let mut changed = p.clone();
                changed.mode = proposed;
                sources
                    .compile(&changed, &s.settings, sources.local(&name))
                    .map_err(|e| message(&e.into()))?;
            }
            let replacing = match patch {
                Some(opts) => sources.edit(p, &opts)?,
                None => false,
            };
            p.revision = None;
            if let Some(display) = display {
                p.display = display;
            }
            if let Some(mode) = mode {
                p.mode = mode;
            }
            if replacing {
                return Ok(URL_SAVED);
            }
        }
        ProfileOp::Refresh(name) => {
            let p = s
                .library
                .iter_mut()
                .find(|p| p.name == name)
                .ok_or("订阅不存在")?;
            sources.refresh_profile(p, &s.settings, false)?;
        }
        ProfileOp::RefreshAll => return refresh_all(s, sources),
        ProfileOp::Independent {
            expected,
            yaml,
            committed,
        } => {
            let saved = save_override(s, sources, &expected, yaml)?;
            super::catalog::acknowledge(committed, saved);
            return Ok("独立覆写已保存");
        }
        ProfileOp::Override(yaml) => {
            return global(s, sources, yaml);
        }
    }
    Ok("预览配置已更新")
}

fn refresh_all(s: &mut Snapshot, sources: &mut Sources) -> Outcome {
    let mut failed = false;
    for p in &mut s.library {
        if p.remote.is_some() {
            failed |= sources.refresh_profile(p, &s.settings, true).is_err()
                || p.remote.as_ref().is_some_and(|r| r.issue.is_some());
        }
    }
    if failed {
        return Err("部分订阅未完成刷新，请查看标记的配置");
    }

    Ok("预览配置已更新")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bridge::Inspection, diagnostics::Source};
    use tokio::sync::oneshot;

    #[test]
    fn pipeline_preview_validates_and_keeps_private_layers_by_name()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut s = Snapshot::empty(State::Running);
        let mut sources = seed(&mut s);
        sources.project(&mut s);
        let first = s.library[0].clone();
        let name = first.name.clone();
        let expected = first.revision.ok_or("missing revision")?;
        let text = "prepend-rules: ['DOMAIN,private.example,DIRECT']";
        let op = |yaml: &str| {
            let (committed, rx) = oneshot::channel();
            (
                ProfileOp::Independent {
                    expected: expected.clone(),
                    yaml: Some(yaml.to_owned()),
                    committed,
                },
                rx,
            )
        };
        for invalid in ["prepend-rules: 42", "dns: [", "tun: {file-descriptor: 7}"] {
            assert!(apply(&mut s, &mut sources, op(invalid).0).is_err());
            assert!(sources.local(&name).is_none());
            assert!(
                apply(
                    &mut s,
                    &mut sources,
                    ProfileOp::Override(Some(invalid.into()))
                )
                .is_err()
            );
        }
        apply(
            &mut s,
            &mut sources,
            ProfileOp::Override(Some(
                "prepend-rules: ['DOMAIN,shared.example,DIRECT']".into(),
            )),
        )?;
        let (save, mut rx) = op(text);
        apply(&mut s, &mut sources, save)?;
        let rev = rx.try_recv()?;
        assert_eq!(rev.metadata.sha256, expected.metadata.sha256);
        assert!(s.library[0].has_override && !s.library[1].has_override);
        assert!(apply(&mut s, &mut sources, op("rules: []").0).is_err());
        apply(&mut s, &mut sources, ProfileOp::Refresh(name.clone()))?;
        sources.project(&mut s);
        assert!(save_override(&mut s, &mut sources, &rev, None).is_err());
        assert_eq!(sources.local(&name), Some(text));
        let (tx, mut rx) = oneshot::channel();
        Inspection::Editor(name.clone(), tx).preview(&s, &sources);
        let data = rx.try_recv()??;
        assert_eq!(data.text.as_deref(), Some(text));
        assert_eq!(data.summary, "2 个节点");
        let (tx, mut rx) = oneshot::channel();
        Inspection::Config(name.clone(), Source::Effective, tx).preview(&s, &sources);
        let doc = rx.try_recv()??;
        assert!(
            doc.text.find("private.example").ok_or("missing private")?
                < doc.text.find("shared.example").ok_or("missing global")?
        );
        assert!(doc.text.contains("Zürich 01"));
        assert!(!doc.text.contains("prepend-rules"));
        let cleared = save_override(&mut s, &mut sources, &data.revision, None)?;
        assert!(!s.library[0].has_override);
        assert!(sources.local(&name).is_none());
        save_override(&mut s, &mut sources, &cleared, Some(text.into()))?;
        s.state = State::Stopped;
        apply(&mut s, &mut sources, ProfileOp::Delete(name.clone()))?;
        assert!(sources.local(&name).is_none());
        assert!(!s.library.iter().any(|p| p.name == name));
        Ok(())
    }
}
