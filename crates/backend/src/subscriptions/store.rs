//! Subscription index, optimistic snapshots and crash recovery. Always lock
//! subscriptions before profiles. A snapshot owns no locks during download.

use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use mihomo_config::{ProfileStore, write_atomic};
use mihomo_subscription::{FetchedSubscription, SubscriptionUrl};
use serde::{Deserialize, Serialize};

use super::{SubscriptionOptionsPatch, SubscriptionRecord, SubscriptionSummary};
use crate::{
    ConfigError, ConfigName, Error, MAX_CONFIG_BYTES, ProfileMetadata, ProfileMode, Result,
    SubscriptionError, WinInetBackend,
    state::{Data, lock_file},
    update::Sha256Digest,
};

// A deletion watermark prevents an old in-flight request from matching a
// deleted and recreated record even with identical URL and profile bytes.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    deleted_revision: u64,
    records: BTreeMap<String, SubscriptionRecord>,
}

impl Index {
    fn validate(&self) -> Result<()> {
        for (key, record) in &self.records {
            if key != record.config.as_str() || record.revision == 0 || record.validate().is_err() {
                return Err(ConfigError::CorruptStore.into());
            }
        }
        Ok(())
    }

    fn get(&self, name: &ConfigName) -> Result<&SubscriptionRecord> {
        self.records.get(name.as_str()).ok_or(Error::NoSubscription)
    }
}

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

// The profile index is the commit point. A crash after replacing it but
// before publishing subscriptions.json must not leave an obsolete URL in use.
// The intent contains only the next index and the expected profile identity.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    config: ConfigName,
    expected: Option<(Sha256Digest, String)>,
    #[serde(default)]
    mode: ProfileMode,
    #[serde(default)]
    proxy_fragment: bool,
    next: Index,
}

impl Pending {
    fn matches(&self, meta: Option<&ProfileMetadata>) -> bool {
        match (&self.expected, meta) {
            (Some((sha, display)), Some(meta)) => {
                *sha == meta.sha256
                    && *display == meta.display_name
                    && self.mode == meta.mode
                    && self.proxy_fragment == meta.proxy_fragment
            }
            (None, None) => true,
            _ => false,
        }
    }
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
        if let Some(pending) = read_json::<Pending>(&path, MAX_CONFIG_BYTES * 3)? {
            pending.next.validate()?;
            if pending.matches(self.profiles.metadata(&pending.config)?.as_ref()) {
                self.publish_index(&pending, &bounded_json(&pending.next, MAX_CONFIG_BYTES)?)?;
            }
            std::fs::remove_file(path)?;
        }
        Ok(file)
    }

    fn publish_index(&self, pending: &Pending, bytes: &[u8]) -> Result<()> {
        write_atomic(&self.config.data_dir.join("subscriptions.json"), bytes)?;
        if pending.expected.is_none() {
            self.forget_profile(&pending.config)?;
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
        store.detach(name);
        store.commit(name, None, |profiles| profiles.delete(name))
    }

    pub(crate) fn import_local(
        &self,
        name: &ConfigName,
        display: &str,
        raw: &[u8],
        mode: ProfileMode,
    ) -> Result<ProfileMetadata> {
        let mut store = self.subscriptions()?;
        if !store.detach(name) {
            return Ok(self
                .profiles
                .import_with_mode(name, display, raw, mode, false)?);
        }
        store.import(name, display, raw, mode, false)
    }
}

struct Target<'a> {
    display: &'a str,
    digest: Sha256Digest,
    mode: ProfileMode,
    proxy_fragment: bool,
}

impl<B: WinInetBackend + Clone> Store<'_, B> {
    // A local replacement and a deletion both retire the old subscription.
    fn detach(&mut self, name: &ConfigName) -> bool {
        let Some(old) = self.index.records.remove(name.as_str()) else {
            return false;
        };
        self.index.deleted_revision = self.index.deleted_revision.max(old.revision);
        true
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

    fn save(&self) -> Result<()> {
        Ok(write_atomic(
            &self.path,
            &bounded_json(&self.index, MAX_CONFIG_BYTES)?,
        )?)
    }

    fn import(
        self,
        name: &ConfigName,
        display: &str,
        raw: &[u8],
        mode: ProfileMode,
        proxy_fragment: bool,
    ) -> Result<ProfileMetadata> {
        let target = Target {
            display,
            digest: mihomo_config::digest(raw),
            mode,
            proxy_fragment,
        };
        self.commit(name, Some(target), |profiles| {
            profiles.import_with_mode(name, display, raw, mode, proxy_fragment)
        })
    }

    pub(crate) fn edit(
        mut self,
        meta: ProfileMetadata,
        display: Option<&str>,
        mode: Option<ProfileMode>,
        patch: Option<SubscriptionOptionsPatch>,
    ) -> Result<ProfileMetadata> {
        let name = &meta.config;
        let display = display.unwrap_or(&meta.display_name);
        let mode = mode.unwrap_or(meta.mode);
        let changed = display != meta.display_name || mode != meta.mode;
        let write = |profiles: &ProfileStore| profiles.update_details(name, display, mode);
        if let Some(patch) = patch {
            self.patch_record(name, patch)?;
            if changed {
                let target = Target {
                    display,
                    digest: meta.sha256,
                    mode,
                    proxy_fragment: meta.proxy_fragment,
                };
                return self.commit(name, Some(target), write);
            }
            self.save()?;
        } else if changed {
            return Ok(write(&self.data.profiles)?);
        }
        Ok(meta)
    }

    fn commit<T>(
        self,
        name: &ConfigName,
        target: Option<Target<'_>>,
        write: impl FnOnce(&ProfileStore) -> mihomo_config::Result<T>,
    ) -> Result<T> {
        let bytes = bounded_json(&self.index, MAX_CONFIG_BYTES)?;
        let intent = Pending {
            config: name.clone(),
            mode: target.as_ref().map_or_default(|p| p.mode),
            proxy_fragment: target.as_ref().is_some_and(|p| p.proxy_fragment),
            expected: target.map(|p| (p.digest, p.display.to_owned())),
            next: self.index,
        };
        write_atomic(&self.pending, &bounded_json(&intent, MAX_CONFIG_BYTES * 3)?)?;
        let committed = match write(&self.data.profiles) {
            Ok(value) => value,
            Err(error) => {
                std::fs::remove_file(self.pending)?;
                return Err(error.into());
            }
        };
        self.data
            .publish_index(&intent, &bytes)
            .and_then(|()| Ok(std::fs::remove_file(self.pending)?))
            .map_err(|error| Error::PublicationPending(Box::new(error)))?;
        Ok(committed)
    }

    pub(super) fn selected(self, due_at: Option<u64>) -> Vec<ConfigName> {
        self.index
            .records
            .into_values()
            .filter(|r| due_at.is_none_or(|now| r.schedule().is_some_and(|s| s.is_due(now))))
            .map(|r| r.config)
            .collect()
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

    fn patch_record(&mut self, name: &ConfigName, patch: SubscriptionOptionsPatch) -> Result<()> {
        self.index
            .records
            .get_mut(name.as_str())
            .ok_or(Error::NoSubscription)?
            .patch(patch)
    }

    pub(super) fn patch(
        mut self,
        name: &ConfigName,
        patch: SubscriptionOptionsPatch,
    ) -> Result<SubscriptionSummary> {
        self.patch_record(name, patch)?;
        let summary = self.summary(name)?;
        self.save()?;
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
        mut record: SubscriptionRecord,
        fetched: &FetchedSubscription,
        mode: ProfileMode,
        import_display: Option<&str>,
    ) -> Result<SubscriptionSummary> {
        let name = record.config.clone();
        let current = self.index.records.get(name.as_str());
        let profile = self.data.profiles.metadata(&name)?;
        if snap.previous.as_ref().map(identity) != current.map(identity)
            || snap
                .profile
                .as_ref()
                .map(|p| (p.sha256, p.mode, p.proxy_fragment))
                != profile
                    .as_ref()
                    .map(|p| (p.sha256, p.mode, p.proxy_fragment))
        {
            return Err(Error::StaleSubscription);
        }

        let display = import_display
            .or_else(|| profile.as_ref().map(|m| m.display_name.as_str()))
            .ok_or(Error::StaleSubscription)?;
        record.revision = current.map_or(self.index.deleted_revision, |r| r.revision);
        record.success(fetched)?;
        let summary = record.summary(Some(display.to_owned()));
        self.index.records.insert(name.to_string(), record);
        self.import(
            &name,
            display,
            &fetched.yaml,
            mode,
            fetched.kind == crate::SourceKind::ClashProxiesFragment,
        )?;
        Ok(summary)
    }

    pub(super) fn failed(
        &mut self,
        snap: &SubscriptionRecord,
        error: SubscriptionError,
    ) -> Result<()> {
        if let Some(record) = self.index.records.get_mut(snap.config.as_str())
            && identity(record) == identity(snap)
        {
            record.last_error = Some(error.to_string());
            self.save()?;
        }
        Ok(())
    }
}

pub(super) struct Snapshot {
    pub(super) previous: Option<SubscriptionRecord>,
    pub(super) profile: Option<ProfileMetadata>,
}

fn identity(record: &SubscriptionRecord) -> (u64, &SubscriptionUrl) {
    (record.revision, &record.url)
}
