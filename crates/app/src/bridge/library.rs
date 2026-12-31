use super::{
    ConfigSync, Outcome, Snapshot, State,
    catalog::{Catalog, Nodes, Probe, Profile, ProfileOp, Remote, slug},
    live::message,
};
use mihomo_backend::{
    Backend, ConfigName, Error, MAX_CONFIG_BYTES, ProfileMetadata, RuntimeSettings,
    controller::Proxy, lifecycle::CoreState, update::Sha256Digest,
};
use std::{collections::HashMap, io::Read, path::Path, sync::Arc};

// Do not parse a multi-megabyte profile for every full status refresh.
// The cache never contains raw YAML or subscription credentials.
#[derive(PartialEq, Eq)]
struct Recipe {
    profile: ProfileMetadata,
    runtime: RuntimeSettings,
    overrides: Option<Sha256Digest>,
}
pub(super) struct PreviewDigest {
    recipe: Recipe,
    digest: Sha256Digest,
}

fn available(b: &Backend, n: &ConfigName) -> Result<(), &'static str> {
    if b.list_profiles()
        .map_err(|e| message(&e))?
        .iter()
        .any(|p| p.config == *n)
    {
        return Err("配置标识已存在，请更换标识");
    }
    Ok(())
}
fn read_local(path: &Path) -> Result<Vec<u8>, &'static str> {
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("yaml") || s.eq_ignore_ascii_case("yml"))
    {
        return Err("请选择 .yaml 或 .yml 文件");
    }
    let file = std::fs::File::open(path).map_err(|_| "无法打开所选文件")?;
    let meta = file.metadata().map_err(|_| "无法读取文件信息")?;
    if !meta.is_file() || meta.len() > MAX_CONFIG_BYTES as u64 {
        return Err("请选择不超过 8 MiB 的 YAML 文件");
    }
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "读取配置失败")?;
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err("配置超过 8 MiB");
    }
    Ok(bytes)
}
impl Catalog {
    pub(super) fn record_batch(
        &mut self,
        entries: &[mihomo_backend::SubscriptionRefreshOutcome],
    ) -> bool {
        let mut failed = false;
        for entry in entries {
            if entry.error.is_some() {
                failed = true;
                self.errors.insert(entry.config.clone());
            } else {
                self.errors.remove(&entry.config);
            }
        }
        failed
    }
    fn compare(&mut self, b: &Backend, s: &Snapshot, profile: &ProfileMetadata) -> ConfigSync {
        let Some(applied) = s.applied else {
            return ConfigSync::Current;
        };
        let recipe = Recipe {
            profile: profile.clone(),
            runtime: s.settings.runtime.clone(),
            overrides: s
                .settings
                .override_yaml
                .as_ref()
                .map(|v| mihomo_config::digest(v.as_bytes())),
        };
        let digest = if let Some(cached) = &self.compiled
            && cached.recipe == recipe
        {
            cached.digest
        } else {
            let Ok(digest) = b.preview_digest(profile, &s.settings) else {
                return ConfigSync::Unknown;
            };
            self.compiled = Some(PreviewDigest { recipe, digest });
            digest
        };
        if digest == applied.digest {
            ConfigSync::Current
        } else {
            ConfigSync::Pending
        }
    }

    pub(super) fn project(&mut self, b: &Backend, s: &mut Snapshot) {
        s.nodes = self.nodes.clone();
        let list = if let Ok(entries) = b.profile_library() {
            self.schedule.plan(
                entries
                    .iter()
                    .filter_map(|(_, v)| v.as_ref()?.next_update_unix_ms),
            );
            entries
        } else {
            self.schedule.unavailable();
            let Ok(entries) = b.list_profiles() else {
                return;
            };
            entries.into_iter().map(|p| (p, None)).collect()
        };
        for (p, subscription) in list {
            if s.settings.active_profile.as_ref() == Some(&p.config) {
                s.sync = self.compare(b, s, &p);
            }
            let remote = subscription.map(|v| Remote {
                masked_url: v.masked_url,
                kind: v.source_kind,
                usage: v.usage,
                strategy: v.proxy_strategy,
                auto: v.auto_update,
                insecure: v.accept_invalid_certs,
                interval: v.update_interval_minutes,
                effective: v.effective_interval_minutes,
                updated: v.last_updated_unix_ms,
                failed: v.last_error.is_some() || self.errors.contains(&p.config),
            });
            s.library.push(Profile {
                name: p.config,
                display: p.display_name,
                mode: p.mode,
                remote,
            });
        }
        s.sync_profile();
    }
    async fn load(&mut self, b: &Backend) -> mihomo_backend::Result<()> {
        let mut entries: HashMap<_, _> = b
            .proxies()
            .await?
            .into_iter()
            .map(|p| (p.name.clone(), p))
            .collect();
        let groups = b.groups().await?;
        for g in &groups {
            for n in &g.members {
                entries.entry(n.clone()).or_insert_with(|| Proxy {
                    name: n.clone(),
                    protocol: "GROUP".into(),
                    udp: false,
                    alive: true,
                    delay_ms: None,
                });
            }
        }
        self.nodes = Arc::new(Nodes { groups, entries });
        Ok(())
    }
    pub(super) async fn probe(&mut self, b: &Backend, op: Probe) -> Outcome {
        match op {
            Probe::Load => {}
            Probe::Select(group, name) => {
                b.select_proxy(group, name).await.map_err(|e| message(&e))?;
            }
            Probe::Unfix(group) => b.unfix_proxy(group).await.map_err(|e| message(&e))?,
            Probe::Single(name) => {
                let result = b.test_proxy_delay(name.clone()).await;
                Arc::make_mut(&mut self.nodes).delay(&name, result.as_ref().ok().copied());
                return result
                    .map(|_| "延迟已更新")
                    .map_err(|_| "测速未完成，请检查线路");
            }
            Probe::Group { group, keep_fixed } => {
                let delays = b
                    .test_group_delay(group, keep_fixed)
                    .await
                    .map_err(|e| message(&e))?;
                let data = Arc::make_mut(&mut self.nodes);
                for (n, v) in delays {
                    data.delay(&n, v);
                }
                return Ok("策略组延迟已更新");
            }
        }
        self.load(b).await.map_err(|e| message(&e))?;
        Ok("线路已更新")
    }

    fn import_local(&mut self, b: &Backend, path: &Path) -> Outcome {
        let bytes = read_local(path)?;
        let display = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("本地配置");
        let mut s = Snapshot::empty(State::Offline);
        self.project(b, &mut s);
        let name = slug("", display, &s.library)?;
        available(b, &name)?;
        b.import_profile(&name, display, &bytes)
            .map_err(|e| message(&e))?;
        Ok("配置已更新")
    }

    pub(super) async fn profile(&mut self, b: &Backend, op: ProfileOp) -> Outcome {
        match op {
            ProfileOp::Import {
                name,
                display,
                url,
                options,
            } => {
                available(b, &name)?;
                b.import_subscription(&name, &url, Some(&display), options)
                    .await
                    .map_err(|e| message(&e))?;
            }
            ProfileOp::Local(path) => return self.import_local(b, &path),
            ProfileOp::Activate(name) => {
                match b.service_status().await.map_err(|e| message(&e))?.core {
                    Some(CoreState::Running { .. }) => b.reload_profile(&name).await,
                    Some(CoreState::Stopped | CoreState::Failed { .. }) => {
                        b.start_profile(&name).await
                    }
                    _ => return Err("请等待服务就绪后再启用配置"),
                }
                .map_err(|e| message(&e))?;
                return Ok("已切换配置");
            }
            ProfileOp::Validate(name) => {
                b.validate_profile(&name)
                    .await
                    .map_err(|_| "预检未通过，请检查配置与服务状态")?;
                return Ok("内核预检通过");
            }
            ProfileOp::Delete(name) => {
                b.delete_profile(&name).await.map_err(|e| {
                    if matches!(e, Error::Busy) {
                        "请先停止内核或切换配置"
                    } else {
                        message(&e)
                    }
                })?;
                self.errors.remove(&name);
            }
            ProfileOp::Edit {
                name,
                display,
                mode,
                patch,
            } => {
                b.edit_profile(&name, display.as_deref(), mode, patch)
                    .await
                    .map_err(|e| message(&e))?;
            }
            ProfileOp::Refresh(name) => {
                if let Err(e) = b.refresh_subscription(&name).await {
                    self.errors.insert(name);
                    return Err(message(&e));
                }
                self.errors.remove(&name);
            }
            ProfileOp::RefreshAll => {
                let results = b
                    .refresh_all_subscriptions()
                    .await
                    .map_err(|e| message(&e))?;
                self.errors.clear();
                if self.record_batch(&results) {
                    return Err("部分订阅未完成刷新，请查看标记的配置");
                }
            }
            ProfileOp::Override(yaml) => {
                b.set_override_yaml(yaml).map_err(|e| message(&e))?;
                return super::live::apply_saved(b).await;
            }
        }
        Ok("配置已更新")
    }
}
