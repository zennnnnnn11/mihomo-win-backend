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
pub(super) struct Sources(HashMap<ConfigName, Source>);

impl Source {
    fn effective(&self, interval: Option<u64>) -> Option<u64> {
        interval
            .or(self.server_interval)
            .map(|m| m.max(SubscriptionSchedule::MIN_INTERVAL_MINUTES))
    }
}

impl Sources {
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
        self.0.insert(name.clone(), source);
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
        let source = self.0.get_mut(&p.name).ok_or("订阅不存在")?;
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

    fn refresh(
        &mut self,
        name: &ConfigName,
        r: &mut Remote,
        batch: bool,
    ) -> Result<(), &'static str> {
        let source = self.0.get_mut(name).ok_or("订阅不存在")?;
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
        "# Meridian · 全局覆写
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
            name,
            display: title.into(),
            mode,
            remote: sub,
        });
    }
    sources
}
fn import_links(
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
    s.library.push(Profile {
        name,
        display,
        mode: mihomo_backend::ProfileMode::ExtractNodes,
        remote: None,
    });
    Ok("节点已导入")
}

pub(super) fn apply(s: &mut Snapshot, sources: &mut Sources, op: ProfileOp) -> Outcome {
    match op {
        ProfileOp::Import {
            name,
            display,
            url,
            options,
        } => {
            if s.library.iter().any(|p| p.name == name) {
                return Err("配置标识已存在");
            }
            let url = SubscriptionUrl::parse(&url).map_err(|_| "请输入有效的订阅链接")?;
            let remote = sources.remote(&name, &url, &options);
            s.library.push(Profile {
                name,
                display,
                mode: options.mode,
                remote: Some(remote),
            });
        }
        ProfileOp::ShareLinks {
            name,
            display,
            text,
        } => return import_links(s, name, display.as_deref(), &text),
        ProfileOp::Local(_) => {
            let name = slug("", "Local", &s.library)?;
            s.library.push(Profile {
                name,
                display: "本地示例 · Local".into(),
                mode: mihomo_backend::ProfileMode::ExtractNodes,
                remote: None,
            });
        }
        ProfileOp::Activate(name) | ProfileOp::Validate(name)
            if !s.library.iter().any(|p| p.name == name) =>
        {
            return Err("配置不存在");
        }
        ProfileOp::Activate(name) => {
            s.settings.active_profile = Some(name);
            s.state = State::Running;
        }
        ProfileOp::Validate(_) => return Ok("示例配置检查通过"),
        ProfileOp::Delete(name) => {
            if s.settings.active_profile.as_ref() == Some(&name) {
                if s.state == State::Running {
                    return Err("请先停止内核或切换配置");
                }
                s.settings.active_profile = None;
            }
            s.library.retain(|p| p.name != name);
            sources.0.remove(&name);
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
            let replacing = match patch {
                Some(opts) => sources.edit(p, &opts)?,
                None => false,
            };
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
            let r = s
                .library
                .iter_mut()
                .find(|p| p.name == name)
                .and_then(|p| p.remote.as_mut())
                .ok_or("订阅不存在")?;
            sources.refresh(&name, r, false)?;
        }
        ProfileOp::RefreshAll => return refresh_all(s, sources),
        ProfileOp::Override(yaml) => {
            if let Some(v) = &yaml {
                mihomo_config::compile(b"{}", &s.settings.runtime, Some(v.as_bytes()))
                    .map_err(|e| message(&e.into()))?;
            }
            s.settings.override_yaml = yaml;
        }
    }
    Ok("预览配置已更新")
}

fn refresh_all(s: &mut Snapshot, sources: &mut Sources) -> Outcome {
    let mut failed = false;
    for p in &mut s.library {
        if let Some(r) = &mut p.remote {
            sources.refresh(&p.name, r, true)?;
            failed |= r.issue.is_some();
        }
    }
    if failed {
        return Err("部分订阅未完成刷新，请查看标记的配置");
    }

    Ok("预览配置已更新")
}
