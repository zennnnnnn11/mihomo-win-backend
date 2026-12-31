//! Pure, synchronous 3-file persistence, crash-recovery, and optimistic
//! snapshot state machine for subscriptions and profiles.
//!
//! `store.rs` and `subscriptions.rs` execute every planned step directly
//! against `profiles/index.json`, `subscriptions.json`, `subscriptions.pending`,
//! and `backend-state.json`. `model.rs` exhaustively explores the exact same
//! transitions across crash points and overlapping async downloads.

use std::collections::BTreeMap;

use mihomo_subscription::{FetchedSubscription, SubscriptionUrl};
use serde::{Deserialize, Serialize};

use super::{SubscriptionOptionsPatch, SubscriptionRecord, SubscriptionSummary};
use crate::{
    ConfigError, ConfigName, Error, ProfileMetadata, ProfileMode, Result, SourceKind,
    SubscriptionError, SubscriptionUsage, TransportRoute, update::Sha256Digest,
};

// A deletion watermark prevents an old in-flight request from matching a
// deleted and recreated record even with identical URL and profile bytes.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Index {
    pub(super) deleted_revision: u64,
    pub(super) records: BTreeMap<String, SubscriptionRecord>,
}

impl Index {
    pub(super) fn validate(&self) -> Result<()> {
        for (key, record) in &self.records {
            if key != record.config.as_str() || record.revision == 0 || record.validate().is_err() {
                return Err(ConfigError::CorruptStore.into());
            }
        }
        Ok(())
    }

    pub(super) fn get(&self, name: &ConfigName) -> Result<&SubscriptionRecord> {
        self.records.get(name.as_str()).ok_or(Error::NoSubscription)
    }

    // A local replacement and a deletion both retire the old subscription.
    pub(super) fn detach(&mut self, name: &ConfigName) -> bool {
        let Some(old) = self.records.remove(name.as_str()) else {
            return false;
        };
        self.deleted_revision = self.deleted_revision.max(old.revision);
        true
    }

    pub(super) fn selected(&self, due_at: Option<u64>) -> Vec<ConfigName> {
        self.records
            .values()
            .filter(|r| due_at.is_none_or(|now| r.schedule().is_some_and(|s| s.is_due(now))))
            .map(|r| r.config.clone())
            .collect()
    }
}

// The profile index is the commit point. A crash after replacing it but
// before publishing subscriptions.json must not leave an obsolete URL in use.
// The intent contains only the next index and the expected profile identity.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pending {
    pub(super) config: ConfigName,
    pub(super) expected: Option<(Sha256Digest, String)>,
    #[serde(default)]
    pub(super) mode: ProfileMode,
    #[serde(default)]
    pub(super) proxy_fragment: bool,
    pub(super) next: Index,
}

impl Pending {
    pub(super) fn matches(&self, meta: Option<&ProfileMetadata>) -> bool {
        match (&self.expected, meta) {
            (Some((sha, display)), Some(meta)) => {
                *sha == meta.sha256
                    && *display == meta.display_name
                    && self.mode == meta.mode
                    && self.proxy_fragment == meta.proxy_fragment
            }
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        }
    }
}

#[derive(Clone)]
pub(super) struct Snapshot {
    pub(super) previous: Option<SubscriptionRecord>,
    pub(super) profile: Option<ProfileMetadata>,
}

#[derive(Clone, Copy)]
pub(super) struct Target<'a> {
    pub(super) display: &'a str,
    pub(super) digest: Sha256Digest,
    pub(super) mode: ProfileMode,
    pub(super) proxy_fragment: bool,
}

pub(super) struct FetchedMeta {
    pub(super) usage: Option<SubscriptionUsage>,
    pub(super) home_url: Option<String>,
    pub(super) server_interval_minutes: Option<u64>,
    pub(super) kind: SourceKind,
    pub(super) route: TransportRoute,
    pub(super) digest: Sha256Digest,
}

impl FetchedMeta {
    pub(super) fn from_fetched(fetched: &FetchedSubscription) -> Self {
        Self {
            usage: fetched.metadata.usage,
            home_url: fetched
                .metadata
                .web_page_url
                .as_ref()
                .map(ToString::to_string),
            server_interval_minutes: fetched.metadata.update_interval_minutes,
            kind: fetched.kind,
            route: fetched.route,
            digest: mihomo_config::digest(&fetched.yaml),
        }
    }
}

pub(super) enum RecoveryAction {
    Nothing,
    DiscardPending,
    PublishAndRemove {
        next: Index,
        forget_profile: Option<ConfigName>,
    },
}

pub(super) enum ProfileWrite {
    Import {
        name: ConfigName,
        display: String,
        mode: ProfileMode,
        proxy_fragment: bool,
    },
    UpdateDetails {
        name: ConfigName,
        display: String,
        mode: ProfileMode,
    },
    Delete {
        name: ConfigName,
    },
}

pub(super) enum StorePlan {
    Noop,
    SaveIndex(Index),
    DirectProfile(ProfileWrite),
    TwoPhase {
        pending: Pending,
        profile: ProfileWrite,
        forget_profile: Option<ConfigName>,
    },
}

pub(super) fn identity(record: &SubscriptionRecord) -> (u64, &SubscriptionUrl) {
    (record.revision, &record.url)
}

const fn profile_identity(meta: &ProfileMetadata) -> (Sha256Digest, ProfileMode, bool) {
    (meta.sha256, meta.mode, meta.proxy_fragment)
}

pub(crate) fn should_forget_active(active: Option<&ConfigName>, deleted: &ConfigName) -> bool {
    active == Some(deleted)
}

pub(super) fn plan_recovery(
    pending: Option<Pending>,
    current_profile: Option<&ProfileMetadata>,
) -> Result<RecoveryAction> {
    let Some(pending) = pending else {
        return Ok(RecoveryAction::Nothing);
    };
    pending.next.validate()?;
    if pending.matches(current_profile) {
        let forget_profile = pending.expected.is_none().then_some(pending.config);
        Ok(RecoveryAction::PublishAndRemove {
            next: pending.next,
            forget_profile,
        })
    } else {
        Ok(RecoveryAction::DiscardPending)
    }
}

pub(super) fn check_fetch_eligibility(
    snap: &Snapshot,
    due_at: Option<u64>,
) -> Result<Option<ProfileMode>> {
    let record = snap.previous.as_ref().ok_or(Error::NoSubscription)?;
    // An earlier batch item may have blocked while this one was disabled,
    // rescheduled, or refreshed by a different caller.
    if due_at.is_some_and(|now| !record.schedule().is_some_and(|s| s.is_due(now))) {
        return Ok(None);
    }
    let profile = snap.profile.as_ref().ok_or(ConfigError::NotFound)?;
    Ok(Some(profile.mode))
}

fn two_phase_import(next: Index, name: &ConfigName, target: Target<'_>) -> StorePlan {
    let pending = Pending {
        config: name.clone(),
        expected: Some((target.digest, target.display.to_owned())),
        mode: target.mode,
        proxy_fragment: target.proxy_fragment,
        next,
    };
    StorePlan::TwoPhase {
        pending,
        profile: ProfileWrite::Import {
            name: name.clone(),
            display: target.display.to_owned(),
            mode: target.mode,
            proxy_fragment: target.proxy_fragment,
        },
        forget_profile: None,
    }
}

pub(super) fn plan_delete(mut index: Index, name: &ConfigName) -> StorePlan {
    index.detach(name);
    let pending = Pending {
        config: name.clone(),
        expected: None,
        mode: ProfileMode::default(),
        proxy_fragment: false,
        next: index,
    };
    StorePlan::TwoPhase {
        pending,
        profile: ProfileWrite::Delete { name: name.clone() },
        forget_profile: Some(name.clone()),
    }
}

pub(super) fn plan_import_local(
    mut index: Index,
    name: &ConfigName,
    display: &str,
    digest: Sha256Digest,
    mode: ProfileMode,
) -> StorePlan {
    if !index.detach(name) {
        return StorePlan::DirectProfile(ProfileWrite::Import {
            name: name.clone(),
            display: display.to_owned(),
            mode,
            proxy_fragment: false,
        });
    }
    two_phase_import(
        index,
        name,
        Target {
            display,
            digest,
            mode,
            proxy_fragment: false,
        },
    )
}

pub(super) fn plan_patch(
    mut index: Index,
    name: &ConfigName,
    display_name: Option<String>,
    patch: SubscriptionOptionsPatch,
) -> Result<(SubscriptionSummary, StorePlan)> {
    let record = index
        .records
        .get_mut(name.as_str())
        .ok_or(Error::NoSubscription)?;
    record.patch(patch)?;
    let summary = record.summary(display_name);
    Ok((summary, StorePlan::SaveIndex(index)))
}

pub(super) fn plan_edit(
    mut index: Index,
    meta: &ProfileMetadata,
    display: Option<&str>,
    mode: Option<ProfileMode>,
    patch: Option<SubscriptionOptionsPatch>,
) -> Result<StorePlan> {
    let name = &meta.config;
    let display = display.unwrap_or(&meta.display_name);
    let mode = mode.unwrap_or(meta.mode);
    let changed = display != meta.display_name || mode != meta.mode;
    let Some(patch) = patch else {
        return Ok(if changed {
            StorePlan::DirectProfile(ProfileWrite::UpdateDetails {
                name: name.clone(),
                display: display.to_owned(),
                mode,
            })
        } else {
            StorePlan::Noop
        });
    };
    index
        .records
        .get_mut(name.as_str())
        .ok_or(Error::NoSubscription)?
        .patch(patch)?;
    if !changed {
        return Ok(StorePlan::SaveIndex(index));
    }
    let pending = Pending {
        config: name.clone(),
        expected: Some((meta.sha256, display.to_owned())),
        mode,
        proxy_fragment: meta.proxy_fragment,
        next: index,
    };
    Ok(StorePlan::TwoPhase {
        pending,
        profile: ProfileWrite::UpdateDetails {
            name: name.clone(),
            display: display.to_owned(),
            mode,
        },
        forget_profile: None,
    })
}

pub(super) struct FinishInput<'a> {
    pub(super) snap: &'a Snapshot,
    pub(super) record: SubscriptionRecord,
    pub(super) fetched: &'a FetchedMeta,
    pub(super) mode: ProfileMode,
    pub(super) import_display: Option<&'a str>,
    pub(super) now_ms: u64,
}

pub(super) fn plan_finish(
    mut index: Index,
    current_profile: Option<&ProfileMetadata>,
    input: FinishInput<'_>,
) -> Result<(SubscriptionSummary, StorePlan)> {
    let FinishInput {
        snap,
        mut record,
        fetched,
        mode,
        import_display,
        now_ms,
    } = input;
    let name = record.config.clone();
    let current = index.records.get(name.as_str());
    if snap.previous.as_ref().map(identity) != current.map(identity)
        || snap.profile.as_ref().map(profile_identity) != current_profile.map(profile_identity)
    {
        return Err(Error::StaleSubscription);
    }

    let display = import_display
        .or_else(|| current_profile.map(|m| m.display_name.as_str()))
        .ok_or(Error::StaleSubscription)?;
    record.revision = current.map_or(index.deleted_revision, |r| r.revision);
    record.apply_success(
        fetched.usage,
        fetched.home_url.clone(),
        fetched.server_interval_minutes,
        fetched.kind,
        fetched.route,
        now_ms,
    )?;
    let summary = record.summary(Some(display.to_owned()));
    index.records.insert(name.to_string(), record);
    let plan = two_phase_import(
        index,
        &name,
        Target {
            display,
            digest: fetched.digest,
            mode,
            proxy_fragment: fetched.kind == SourceKind::ClashProxiesFragment,
        },
    );
    Ok((summary, plan))
}

pub(super) fn plan_failed(
    mut index: Index,
    snap: &SubscriptionRecord,
    error: SubscriptionError,
) -> StorePlan {
    if let Some(record) = index.records.get_mut(snap.config.as_str())
        && identity(record) == identity(snap)
    {
        record.last_error = Some(error.to_string());
        return StorePlan::SaveIndex(index);
    }
    StorePlan::Noop
}
