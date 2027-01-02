use super::{
    CommandResult, ConfigSync, Outcome, Snapshot, State,
    catalog::{Catalog, NodeRead, Nodes, Probe, Profile, ProfileOp, Remote, URL_SAVED, slug},
    live::message,
};
use mihomo_backend::{
    Backend, ConfigName, Error, MAX_CONFIG_BYTES, ProfileRevision, RuntimeSettings,
    SubscriptionRefreshIssue as Issue, SubscriptionRefreshOutcome, controller::Proxy,
    update::Sha256Digest,
};
use std::{collections::HashMap, io::Read, path::Path, sync::Arc};

// Do not parse a multi-megabyte profile for every full status refresh.
// The cache never contains raw YAML or subscription credentials.
#[derive(PartialEq, Eq)]
struct Recipe {
    profile: Arc<ProfileRevision>,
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
    fn record_refresh(&mut self, name: &ConfigName, issue: Option<Issue>) {
        // A download can fail after an edit retired its revision. Only the
        // current record knows whether that failure was actually published.
        match issue {
            None | Some(Issue::Download(_)) => {
                self.errors.remove(name);
            }
            Some(transient) => {
                self.errors.insert(name.clone(), transient);
            }
        }
    }

    pub(super) fn record_scheduled(&mut self, entry: &SubscriptionRefreshOutcome) {
        // Foreground edits can commit while scheduled I/O is pending. An
        // obsolete result must neither add nor erase the new source's marker.
        let issue = entry.issue();
        if issue == Some(Issue::Stale)
            || (matches!(issue, Some(Issue::Download(_)))
                && entry
                    .summary
                    .as_ref()
                    .and_then(mihomo_backend::SubscriptionSummary::last_issue)
                    != issue)
        {
            return;
        }
        self.record_refresh(&entry.config, issue);
    }

    pub(super) fn record_batch(&mut self, entries: &[SubscriptionRefreshOutcome]) -> bool {
        let mut failed = false;
        for entry in entries {
            failed |= entry.error.is_some();
            self.record_refresh(&entry.config, entry.issue());
        }
        failed
    }
    fn compare(
        &mut self,
        b: &Backend,
        s: &Snapshot,
        profile: &Arc<ProfileRevision>,
        applied: Sha256Digest,
    ) -> ConfigSync {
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
            let Ok(digest) = b.preview_digest(&profile.metadata, &s.settings) else {
                return ConfigSync::Unknown;
            };
            self.compiled = Some(PreviewDigest { recipe, digest });
            digest
        };
        if digest == applied {
            ConfigSync::Current
        } else {
            ConfigSync::Pending
        }
    }

    pub(super) fn project(&mut self, b: &Backend, s: &mut Snapshot, applied: Option<Sha256Digest>) {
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
        // Metadata and subscription summaries can race a separate CLI edit.
        // Never associate a digest with different source bytes or a stale recipe.
        let mut revisions = match b.list_profile_revisions() {
            Ok(items) => items
                .into_iter()
                .map(|r| (r.metadata.config.clone(), Arc::new(r)))
                .collect::<HashMap<_, _>>(),
            Err(_) => HashMap::new(),
        };
        for (p, subscription) in list {
            let revision = revisions.remove(&p.config).filter(|r| r.metadata == p);
            if let Some(digest) = applied
                && s.settings.active_profile.as_ref() == Some(&p.config)
            {
                s.sync = revision
                    .as_ref()
                    .map_or(ConfigSync::Unknown, |rev| self.compare(b, s, rev, digest));
            }
            let remote = subscription.map(|v| Remote {
                issue: v
                    .last_issue()
                    .or_else(|| self.errors.get(&p.config).copied()),
                masked_url: v.masked_url,
                kind: v.source_kind,
                usage: v.usage,
                strategy: v.proxy_strategy,
                auto: v.auto_update,
                insecure: v.accept_invalid_certs,
                interval: v.update_interval_minutes,
                effective: v.effective_interval_minutes,
                updated: v.last_updated_unix_ms,
            });
            s.library.push(Profile {
                has_override: revision
                    .as_ref()
                    .is_some_and(|r| r.override_sha256.is_some()),
                revision,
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
        self.nodes = Arc::new(Nodes {
            read: NodeRead::Ready,
            groups,
            entries,
        });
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
        if let Err(error) = self.load(b).await {
            Arc::make_mut(&mut self.nodes).read = NodeRead::Failed;
            return Err(message(&error));
        }
        Ok("线路已更新")
    }

    fn import_local(&mut self, b: &Backend, path: &Path) -> Outcome {
        let bytes = read_local(path)?;
        let display = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("本地配置");
        let mut s = Snapshot::empty(State::Offline);
        self.project(b, &mut s, None);
        let name = slug("", display, &s.library)?;
        available(b, &name)?;
        match b.import_profile_with_mode(
            &name,
            display,
            &bytes,
            mihomo_backend::ProfileMode::ExtractNodes,
        ) {
            Ok(_) => Ok("配置已更新"),
            Err(Error::Config(mihomo_backend::ConfigError::NoProxies)) => {
                b.import_profile_with_mode(
                    &name,
                    display,
                    &bytes,
                    mihomo_backend::ProfileMode::Preserve,
                )
                .map_err(|e| message(&e))?;
                Ok("配置已更新")
            }
            Err(e) => Err(message(&e)),
        }
    }

    pub(super) async fn profile(&mut self, b: &Backend, op: ProfileOp) -> CommandResult {
        match op {
            ProfileOp::Import {
                name,
                display,
                url,
                options,
            } => {
                available(b, &name)?;
                let result = b
                    .import_subscription(&name, &url, Some(&display), options)
                    .await;
                if matches!(result, Ok(_) | Err(Error::SubscriptionReload(_))) {
                    self.errors.remove(&name);
                }
                result?;
            }
            ProfileOp::ShareLinks {
                name,
                display,
                text,
            } => {
                available(b, &name)?;
                b.import_share_links(&name, display.as_deref(), text.as_bytes())
                    .map_err(|e| match e {
                        Error::Subscription(error) => super::catalog::link_error(error).into(),
                        other => super::CommandError::from(other),
                    })?;
                return Ok("节点已导入");
            }
            ProfileOp::Local(path) => return self.import_local(b, &path).map_err(Into::into),
            ProfileOp::Activate(name) => {
                b.activate_profile(&name).await?;
                return Ok("配置已启用");
            }
            ProfileOp::Validate(name) => {
                b.validate_profile(&name).await?;
                return Ok("配置检查通过");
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
                let replacing = patch.as_ref().is_some_and(|p| p.url.is_some());
                let result = b.edit_profile(&name, display.as_deref(), mode, patch).await;
                if replacing && matches!(result, Ok(_) | Err(Error::ProfileReload(_))) {
                    self.errors.remove(&name);
                }
                result?;
                return Ok(if replacing {
                    URL_SAVED
                } else {
                    "配置已保存"
                });
            }
            ProfileOp::Refresh(name) => {
                let result = b.refresh_subscription(&name).await;
                self.record_refresh(&name, result.as_ref().err().map(Issue::from));
                result?;
            }
            ProfileOp::RefreshAll => {
                let results = b.refresh_all_subscriptions().await?;
                if self.record_batch(&results) {
                    return Err("部分订阅未完成刷新，请查看标记的配置".into());
                }
            }
            ProfileOp::Independent {
                expected,
                yaml,
                committed,
            } => {
                let saved = b
                    .set_profile_override(
                        &expected.metadata.config,
                        yaml.as_deref(),
                        Some(&expected),
                    )
                    .await?;
                super::catalog::acknowledge(committed, saved);
                return Ok("独立覆写已保存");
            }
            ProfileOp::Override(yaml) => {
                b.set_override_yaml(yaml)?;
                return super::live::apply_saved(b).await;
            }
        }
        Ok("配置已更新")
    }
}
