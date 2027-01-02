//! Imperative storage shell executing `machine` plans over `profiles/index.json`,
//! `subscriptions.json`, `subscriptions.pending`, and `backend-state.json`.
//! Always lock subscriptions before profiles. A snapshot owns no locks during download.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use mihomo_config::write_atomic;
use mihomo_subscription::FetchedSubscription;
use serde::Serialize;

use super::{
    SubscriptionOptionsPatch, SubscriptionRecord, SubscriptionSummary,
    machine::{
        self, FetchedMeta, FinishInput, Index, Pending, ProfileWrite, RecoveryAction, Snapshot,
        StorePlan,
    },
    now_ms,
};
use crate::{
    ConfigError, ConfigName, Error, MAX_CONFIG_BYTES, ProfileMetadata, ProfileMode, Result,
    SubscriptionError, WinInetBackend,
    state::{Data, lock_file},
};

fn read_json<T: serde::de::DeserializeOwned>(path: &Path, cap: usize) -> Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(cap as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > cap {
        return Err(ConfigError::TooLarge.into());
    }
    // A serde error can echo an untrusted field or value into diagnostics.
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| ConfigError::CorruptStore.into())
}

fn bounded_json(value: &impl Serialize, cap: usize) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(|_| ConfigError::Encoding)?;
    if bytes.len() > cap {
        return Err(ConfigError::TooLarge.into());
    }
    Ok(bytes)
}

pub(crate) struct Store<'a, B> {
    _lock: File,
    data: &'a Data<B>,
    path: PathBuf,
    pending: PathBuf,
    index: Index,
}

impl<B: WinInetBackend + Clone> Data<B> {
    pub(crate) fn recover_profile_change(&self) -> Result<()> {
        if self
            .config
            .data_dir
            .join("subscriptions.pending")
            .try_exists()?
        {
            // Recheck under the writer lock. A concurrent publisher may have finished.
            drop(self.subscription_lock()?);
        }
        Ok(())
    }

    pub(crate) fn subscription_lock(&self) -> Result<File> {
        let dir = &self.config.data_dir;
        let file = lock_file(&dir.join("subscriptions.lock"))?;
        file.lock()?;
        let path = dir.join("subscriptions.pending");
        let pending = read_json::<Pending>(&path, MAX_CONFIG_BYTES * 3)?;
        let profile = match &pending {
            Some(intent) => self.profiles.metadata(&intent.config)?,
            None => None,
        };
        match machine::plan_recovery(pending, profile.as_ref())? {
            RecoveryAction::Nothing => {}
            RecoveryAction::DiscardPending => std::fs::remove_file(path)?,
            RecoveryAction::PublishAndRemove {
                next,
                forget_profile,
            } => {
                self.publish_index(
                    &bounded_json(&next, MAX_CONFIG_BYTES)?,
                    forget_profile.as_ref(),
                )?;
                std::fs::remove_file(path)?;
            }
        }
        Ok(file)
    }

    fn publish_index(&self, bytes: &[u8], forget_profile: Option<&ConfigName>) -> Result<()> {
        write_atomic(&self.config.data_dir.join("subscriptions.json"), bytes)?;
        if let Some(config) = forget_profile {
            self.forget_profile(config)?;
        }
        Ok(())
    }

    pub(crate) fn subscriptions(&self) -> Result<Store<'_, B>> {
        let lock = self.subscription_lock()?;
        let path = self.config.data_dir.join("subscriptions.json");
        let index: Index = read_json(&path, MAX_CONFIG_BYTES)?.unwrap_or_default();
        index.validate()?;
        Ok(Store {
            _lock: lock,
            data: self,
            path,
            pending: self.config.data_dir.join("subscriptions.pending"),
            index,
        })
    }

    pub(crate) fn delete_with_subscription(&self, name: &ConfigName) -> Result<()> {
        let mut store = self.subscriptions()?;
        // Read preferences before deleting anything. A failed final write
        // leaves the intent in place until both indexes and selection agree.
        self.settings()?;
        let plan = machine::plan_delete(std::mem::take(&mut store.index), name);
        store.execute_void(plan)
    }
}

impl<B: WinInetBackend + Clone> Store<'_, B> {
    pub(crate) fn create_local(
        self,
        name: &ConfigName,
        display: &str,
        raw: &[u8],
        mode: ProfileMode,
    ) -> Result<ProfileMetadata> {
        // Keep the subscription writer lock from this check through commit.
        // A concurrent creator must never turn a paste into a replacement.
        if self.index.records.contains_key(name.as_str())
            || self.data.profiles.metadata(name)?.is_some()
        {
            return Err(Error::ProfileExists);
        }
        self.import_local(name, display, raw, mode)
    }

    pub(crate) fn import_local(
        mut self,
        name: &ConfigName,
        display: &str,
        raw: &[u8],
        mode: ProfileMode,
    ) -> Result<ProfileMetadata> {
        let plan = machine::plan_import_local(
            std::mem::take(&mut self.index),
            name,
            display,
            mihomo_config::digest(raw),
            mode,
        );
        self.execute_profile(plan, Some(raw))
    }

    pub(super) fn library(mut self) -> Result<Vec<(ProfileMetadata, Option<SubscriptionSummary>)>> {
        Ok(self
            .data
            .profiles
            .list()?
            .into_iter()
            .map(|meta| {
                let summary = self
                    .index
                    .records
                    .remove(meta.config.as_str())
                    .map(|record| record.summary(Some(meta.display_name.clone())));
                (meta, summary)
            })
            .collect())
    }

    fn save_index(&self, index: &Index) -> Result<()> {
        Ok(write_atomic(
            &self.path,
            &bounded_json(index, MAX_CONFIG_BYTES)?,
        )?)
    }

    fn run_profile_write(
        &self,
        write: &ProfileWrite,
        raw: Option<&[u8]>,
    ) -> Result<Option<ProfileMetadata>> {
        match write {
            ProfileWrite::Import {
                name,
                display,
                mode,
                proxy_fragment,
            } => {
                let bytes = raw.ok_or(ConfigError::CorruptStore)?;
                Ok(Some(self.data.profiles.import_with_mode(
                    name,
                    display,
                    bytes,
                    *mode,
                    *proxy_fragment,
                )?))
            }
            ProfileWrite::UpdateDetails {
                name,
                display,
                mode,
            } => Ok(Some(
                self.data.profiles.update_details(name, display, *mode)?,
            )),
            ProfileWrite::Delete { name } => {
                self.data.profiles.delete(name)?;
                Ok(None)
            }
        }
    }

    fn execute_two_phase(
        &self,
        pending: &Pending,
        profile: &ProfileWrite,
        forget_profile: Option<&ConfigName>,
        raw: Option<&[u8]>,
    ) -> Result<Option<ProfileMetadata>> {
        let index_bytes = bounded_json(&pending.next, MAX_CONFIG_BYTES)?;
        write_atomic(&self.pending, &bounded_json(pending, MAX_CONFIG_BYTES * 3)?)?;
        let committed = match self.run_profile_write(profile, raw) {
            Ok(value) => value,
            Err(error) => {
                std::fs::remove_file(&self.pending)?;
                return Err(error);
            }
        };
        self.data
            .publish_index(&index_bytes, forget_profile)
            .and_then(|()| Ok(std::fs::remove_file(&self.pending)?))
            .map_err(|error| Error::PublicationPending(Box::new(error)))?;
        Ok(committed)
    }

    fn execute_void(self, plan: StorePlan) -> Result<()> {
        match plan {
            StorePlan::Noop => Ok(()),
            StorePlan::SaveIndex(index) => self.save_index(&index),
            StorePlan::DirectProfile(profile) => {
                self.run_profile_write(&profile, None)?;
                Ok(())
            }
            StorePlan::TwoPhase {
                pending,
                profile,
                forget_profile,
            } => {
                self.execute_two_phase(&pending, &profile, forget_profile.as_ref(), None)?;
                Ok(())
            }
        }
    }

    fn execute_profile(self, plan: StorePlan, raw: Option<&[u8]>) -> Result<ProfileMetadata> {
        match plan {
            StorePlan::DirectProfile(profile) => self
                .run_profile_write(&profile, raw)?
                .ok_or_else(|| ConfigError::CorruptStore.into()),
            StorePlan::TwoPhase {
                pending,
                profile,
                forget_profile,
            } => self
                .execute_two_phase(&pending, &profile, forget_profile.as_ref(), raw)?
                .ok_or_else(|| ConfigError::CorruptStore.into()),
            StorePlan::Noop | StorePlan::SaveIndex(_) => Err(ConfigError::CorruptStore.into()),
        }
    }

    pub(crate) fn edit(
        mut self,
        meta: ProfileMetadata,
        display: Option<&str>,
        mode: Option<ProfileMode>,
        patch: Option<SubscriptionOptionsPatch>,
    ) -> Result<ProfileMetadata> {
        let plan =
            machine::plan_edit(std::mem::take(&mut self.index), &meta, display, mode, patch)?;
        match plan {
            StorePlan::Noop => Ok(meta),
            StorePlan::SaveIndex(index) => {
                self.save_index(&index)?;
                Ok(meta)
            }
            StorePlan::DirectProfile(_) | StorePlan::TwoPhase { .. } => {
                self.execute_profile(plan, None)
            }
        }
    }

    pub(super) fn selected(self, due_at: Option<u64>) -> Vec<ConfigName> {
        self.index.selected(due_at)
    }

    pub(super) fn summaries(&self) -> Result<Vec<SubscriptionSummary>> {
        let mut names: HashMap<_, _> = self
            .data
            .profiles
            .list()?
            .into_iter()
            .map(|m| (m.config, m.display_name))
            .collect();
        Ok(self
            .index
            .records
            .values()
            .map(|record| record.summary(names.remove(&record.config)))
            .collect())
    }

    pub(super) fn patch(
        mut self,
        name: &ConfigName,
        patch: SubscriptionOptionsPatch,
    ) -> Result<SubscriptionSummary> {
        let display_name = self.data.profiles.metadata(name)?.map(|m| m.display_name);
        let (summary, plan) =
            machine::plan_patch(std::mem::take(&mut self.index), name, display_name, patch)?;
        self.execute_void(plan)?;
        Ok(summary)
    }

    pub(super) fn summary(&self, name: &ConfigName) -> Result<SubscriptionSummary> {
        let record = self.index.get(name)?;
        Ok(record.summary(self.data.profiles.metadata(name)?.map(|m| m.display_name)))
    }

    pub(super) fn snapshot(mut self, name: &ConfigName) -> Result<Snapshot> {
        Ok(Snapshot {
            previous: self.index.records.remove(name.as_str()),
            profile: self.data.profiles.metadata(name)?,
        })
    }

    pub(super) fn finish(
        mut self,
        snap: &Snapshot,
        record: SubscriptionRecord,
        fetched: &FetchedSubscription,
        mode: ProfileMode,
        import_display: Option<&str>,
    ) -> Result<SubscriptionSummary> {
        let (current_profile, local) = match self.data.profiles.profile_override(&record.config) {
            Ok((revision, text)) => (Some(revision.metadata), text),
            Err(ConfigError::NotFound) => (None, None),
            Err(error) => return Err(error.into()),
        };
        let fetched_meta = FetchedMeta::from_fetched(fetched);
        let (summary, plan) = machine::plan_finish(
            std::mem::take(&mut self.index),
            current_profile.as_ref(),
            FinishInput {
                snap,
                record,
                fetched: &fetched_meta,
                mode,
                import_display,
                now_ms: now_ms()?,
            },
        )?;
        // Downloading holds no locks. After the stale-source check, validate
        // the new source with the latest user layers under the writer lock.
        // Never put those layers into the recovery intent or subscription index.
        self.data.settings()?.profile_digest(
            &fetched.yaml,
            mode,
            fetched.kind == crate::SourceKind::ClashProxiesFragment,
            local.as_deref(),
        )?;
        self.execute_profile(plan, Some(&fetched.yaml))?;
        Ok(summary)
    }

    pub(super) fn failed(
        mut self,
        snap: &SubscriptionRecord,
        error: SubscriptionError,
    ) -> Result<()> {
        let plan = machine::plan_failed(std::mem::take(&mut self.index), snap, error);
        self.execute_void(plan)
    }
}
