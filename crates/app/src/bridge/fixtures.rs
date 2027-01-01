use super::{
    Outcome, Snapshot, State,
    catalog::{Nodes, Profile, ProfileOp, Remote, link_error, slug},
    live::message,
};
use mihomo_backend::{
    SourceKind, SubscriptionImportOptions,
    controller::{GroupKind, Proxy, ProxyGroup},
};
use mihomo_subscription::SubscriptionUrl;
use std::{num::NonZeroU32, sync::Arc};

fn nodes() -> Nodes {
    let mut data = Nodes::default();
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

fn remote(masked_url: String, o: &SubscriptionImportOptions) -> Remote {
    Remote {
        masked_url,
        kind: Some(SourceKind::ClashYaml),
        usage: None,
        strategy: o.proxy_strategy,
        auto: o.auto_update,
        insecure: o.accept_invalid_certs,
        interval: o.update_interval_minutes,
        effective: o.update_interval_minutes.or(Some(360)),
        updated: Some(1_797_120_000_000),
        failed: false,
    }
}
pub(super) fn seed(s: &mut Snapshot) {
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
            "https://alpine.example/api/v1/client/subscribe?***",
        ),
        ("studio.yaml", "工作室 · Studio", ""),
        (
            "pacific.yaml",
            "太平洋 · Pacific",
            "https://pacific.example/sub/***",
        ),
    ] {
        let Ok(name) = id.parse::<mihomo_backend::ConfigName>() else {
            continue;
        };
        let mut sub =
            (!url.is_empty()).then(|| remote(url.into(), &SubscriptionImportOptions::default()));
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
                r.failed = true;
            }
        }
        s.library.push(Profile {
            name,
            display: title.into(),
            mode,
            remote: sub,
        });
    }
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

pub(super) fn apply(s: &mut Snapshot, op: ProfileOp) -> Outcome {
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
            let masked = SubscriptionUrl::parse(&url)
                .map_err(|_| "请输入有效的订阅链接")?
                .masked();
            s.library.push(Profile {
                name,
                display,
                mode: options.mode,
                remote: Some(remote(masked, &options)),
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
            if let Some(display) = display {
                p.display = display;
            }
            if let Some(mode) = mode {
                p.mode = mode;
            }
            if let (Some(r), Some(opts)) = (&mut p.remote, patch) {
                r.auto = opts.auto_update.unwrap_or(r.auto);
                r.strategy = opts.proxy_strategy.unwrap_or(r.strategy);
                r.interval = opts.update_interval_minutes.unwrap_or(r.interval);
                r.effective = r.interval.or(Some(360));
                r.insecure = opts.accept_invalid_certs.unwrap_or(r.insecure);
            }
        }
        ProfileOp::Refresh(name) => {
            let r = s
                .library
                .iter_mut()
                .find(|p| p.name == name)
                .and_then(|p| p.remote.as_mut())
                .ok_or("订阅不存在")?;
            r.failed = false;
            r.updated = Some(1_797_141_600_000);
        }
        ProfileOp::RefreshAll => return refresh_all(s),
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

fn refresh_all(s: &mut Snapshot) -> Outcome {
    let mut failed = false;
    for p in &mut s.library {
        if let Some(r) = &mut p.remote {
            r.failed = p.name.as_str() == "pacific.yaml";
            failed |= r.failed;
            if !r.failed {
                r.updated = Some(1_797_141_600_000);
            }
        }
    }
    if failed {
        return Err("部分订阅未完成刷新，请查看标记的配置");
    }

    Ok("预览配置已更新")
}
