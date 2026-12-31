//! Exhaustive breadth-first crash-recovery and concurrent-download verifier for
//! `subscriptions/machine.rs`.
//!
//! Drives the exact production `plan_recovery`, `plan_delete`,
//! `plan_import_local`, `plan_edit`, `plan_patch`, `plan_finish`,
//! `plan_failed`, `check_fetch_eligibility`, and `should_forget_active`
//! functions across all 4 persisted files (`profiles/index.json`,
//! `subscriptions.json`, `subscriptions.pending`, `backend-state.json`),
//! every 2-phase crash boundary, and overlapping async downloads.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use mihomo_subscription::SubscriptionUrl;

use super::{
    SubscriptionImportOptions, SubscriptionOptionsPatch, SubscriptionRecord,
    machine::{
        self, FetchedMeta, FinishInput, Index, Pending, ProfileWrite, RecoveryAction, Snapshot,
        StorePlan,
    },
};
use crate::{
    ConfigName, Error, ProfileMetadata, ProfileMode, ProxyStrategy, SourceKind, SubscriptionError,
    TransportRoute, update::Sha256Digest,
};

const URL_A: &str = "https://a.example/sub";
const URL_B: &str = "https://b.example/sub";
const MAX_REV: u64 = 4;

fn work() -> ConfigName {
    "work.yaml".parse().unwrap()
}

fn other() -> ConfigName {
    "other.yaml".parse().unwrap()
}

const fn digest(byte: u8) -> Sha256Digest {
    Sha256Digest([byte; 32])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Active {
    None,
    Work,
    Other,
}

impl Active {
    fn as_config(self) -> Option<ConfigName> {
        match self {
            Self::None => None,
            Self::Work => Some(work()),
            Self::Other => Some(other()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Content {
    RemoteA,
    RemoteB,
    Local,
}

impl Content {
    const fn digest(self) -> Sha256Digest {
        match self {
            Self::RemoteA => digest(0x11),
            Self::RemoteB => digest(0x22),
            Self::Local => digest(0x33),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Display {
    One,
    Two,
}

impl Display {
    const fn as_str(self) -> &'static str {
        match self {
            Self::One => "D1",
            Self::Two => "D2",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "D1" => Self::One,
            "D2" => Self::Two,
            other => panic!("unexpected display: {other}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ModeKey {
    Preserve,
    ExtractNodes,
}

impl ModeKey {
    const fn to_mode(self) -> ProfileMode {
        match self {
            Self::Preserve => ProfileMode::Preserve,
            Self::ExtractNodes => ProfileMode::ExtractNodes,
        }
    }

    const fn from_mode(mode: ProfileMode) -> Self {
        match mode {
            ProfileMode::Preserve => Self::Preserve,
            ProfileMode::ExtractNodes => Self::ExtractNodes,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ProfileKey {
    content: Content,
    display: Display,
    mode: ModeKey,
    fragment: bool,
}

impl ProfileKey {
    fn to_meta(self) -> ProfileMetadata {
        ProfileMetadata {
            config: work(),
            display_name: self.display.as_str().into(),
            sha256: self.content.digest(),
            modified_at_unix_ms: 0,
            mode: self.mode.to_mode(),
            proxy_fragment: self.fragment,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum UrlKey {
    A,
    B,
}

impl UrlKey {
    const fn as_str(self) -> &'static str {
        match self {
            Self::A => URL_A,
            Self::B => URL_B,
        }
    }

    fn parse(url: &SubscriptionUrl) -> Self {
        match url.as_str() {
            URL_A => Self::A,
            URL_B => Self::B,
            other => panic!("unexpected url: {other}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SubKey {
    url: UrlKey,
    auto_update: bool,
    has_error: bool,
    revision: u64,
}

impl SubKey {
    fn to_record(self) -> SubscriptionRecord {
        let mut rec = SubscriptionRecord::new(
            work(),
            self.url.as_str().parse().unwrap(),
            SubscriptionImportOptions {
                mode: ProfileMode::Preserve,
                user_agent: None,
                proxy_strategy: ProxyStrategy::Auto,
                accept_invalid_certs: false,
                timeout_secs: 20,
                auto_update: self.auto_update,
                update_interval_minutes: Some(60),
            },
        )
        .unwrap();
        rec.revision = self.revision;
        rec.last_updated_unix_ms = Some(1_000);
        if self.has_error {
            rec.last_error = Some(SubscriptionError::Transport.to_string());
        }
        rec
    }

    fn from_record(rec: &SubscriptionRecord) -> Self {
        Self {
            url: UrlKey::parse(&rec.url),
            auto_update: rec.auto_update,
            has_error: rec.last_error.is_some(),
            revision: rec.revision,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct IndexKey {
    deleted_revision: u64,
    record: Option<SubKey>,
}

impl IndexKey {
    fn to_index(self) -> Index {
        let mut index = Index {
            deleted_revision: self.deleted_revision,
            records: BTreeMap::new(),
        };
        if let Some(sub) = self.record {
            index.records.insert("work.yaml".into(), sub.to_record());
        }
        index
    }

    fn from_index(index: &Index) -> Self {
        index.validate().unwrap();
        Self {
            deleted_revision: index.deleted_revision,
            record: index.records.get("work.yaml").map(SubKey::from_record),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct InFlight {
    previous: Option<SubKey>,
    profile: Option<ProfileKey>,
    target_mode: ModeKey,
}

impl InFlight {
    fn snapshot(self) -> Snapshot {
        Snapshot {
            previous: self.previous.map(SubKey::to_record),
            profile: self.profile.map(ProfileKey::to_meta),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct World {
    profile: Option<ProfileKey>,
    index: IndexKey,
    pending_json: Option<String>,
    active: Active,
    in_flight: Option<InFlight>,
}

impl World {
    fn is_clean(&self) -> bool {
        self.pending_json.is_none()
    }
}

#[derive(Default)]
struct Metrics {
    crash_discarded_before_commit: usize,
    crash_recovered_after_commit: usize,
    crash_preserved_other_active: usize,
    crash_cleared_deleted_active: usize,
    stale_refresh_rejected: usize,
    stale_error_ignored: usize,
    rename_survived_refresh: usize,
    delete_recreate_watermark_blocked: usize,
    local_replacement_detached: usize,
}

fn apply_profile_write(
    profile: Option<ProfileKey>,
    write: &ProfileWrite,
    content: Option<Content>,
) -> Option<ProfileKey> {
    match write {
        ProfileWrite::Import {
            display,
            mode,
            proxy_fragment,
            ..
        } => Some(ProfileKey {
            content: content.unwrap(),
            display: Display::parse(display),
            mode: ModeKey::from_mode(*mode),
            fragment: *proxy_fragment,
        }),
        ProfileWrite::UpdateDetails { display, mode, .. } => {
            let mut existing = profile.expect("update_details requires existing profile");
            existing.display = Display::parse(display);
            existing.mode = ModeKey::from_mode(*mode);
            Some(existing)
        }
        ProfileWrite::Delete { .. } => None,
    }
}

fn apply_forget(active: Active, deleted: &ConfigName) -> Active {
    let current = active.as_config();
    if machine::should_forget_active(current.as_ref(), deleted) {
        Active::None
    } else {
        active
    }
}

fn execute_plan_all_outcomes(
    world: &World,
    plan: StorePlan,
    content: Option<Content>,
    out: &mut Vec<World>,
) {
    match plan {
        StorePlan::Noop => out.push(world.clone()),
        StorePlan::SaveIndex(index) => {
            let mut w = world.clone();
            w.index = IndexKey::from_index(&index);
            out.push(w);
        }
        StorePlan::DirectProfile(write) => {
            let mut w = world.clone();
            w.profile = apply_profile_write(w.profile, &write, content);
            out.push(w);
        }
        StorePlan::TwoPhase {
            pending,
            profile,
            forget_profile,
        } => {
            let pending_str = serde_json::to_string(&pending).unwrap();
            let next_index = IndexKey::from_index(&pending.next);

            // Crash 1: crashed right after writing subscriptions.pending, BEFORE profile commit.
            let mut before_commit = world.clone();
            before_commit.pending_json = Some(pending_str.clone());
            out.push(before_commit);

            // Commit point: profile index mutated!
            let committed_profile = apply_profile_write(world.profile, &profile, content);

            // Crash 2: PublicationPending AFTER profile commit, BEFORE subscriptions.json write.
            let mut after_profile = world.clone();
            after_profile.profile = committed_profile;
            after_profile.pending_json = Some(pending_str.clone());
            out.push(after_profile);

            // Crash 3: PublicationPending AFTER subscriptions.json write, BEFORE forget_profile.
            let mut after_index = world.clone();
            after_index.profile = committed_profile;
            after_index.index = next_index;
            after_index.pending_json = Some(pending_str.clone());
            out.push(after_index.clone());

            // If deletion crashed before forget_profile, another client could select `Other`
            // before recovery retries — verify recovery preserves `Other`!
            if forget_profile.is_some() && after_index.active == Active::Work {
                let mut switched = after_index;
                switched.active = Active::Other;
                out.push(switched);
            }

            // Crash 4: PublicationPending AFTER forget_profile, BEFORE removing subscriptions.pending.
            let after_forget_active = forget_profile
                .as_ref()
                .map_or(world.active, |name| apply_forget(world.active, name));
            let mut before_unlink = world.clone();
            before_unlink.profile = committed_profile;
            before_unlink.index = next_index;
            before_unlink.active = after_forget_active;
            before_unlink.pending_json = Some(pending_str);
            out.push(before_unlink);

            // Clean completion: all 3 files updated and pending removed.
            let mut clean = world.clone();
            clean.profile = committed_profile;
            clean.index = next_index;
            clean.active = after_forget_active;
            clean.pending_json = None;
            out.push(clean);
        }
    }
}

fn recover_pending(world: &World, metrics: &mut Metrics) -> World {
    let raw = world.pending_json.as_deref().unwrap();
    let pending: Pending = serde_json::from_str(raw).unwrap();
    let expected_rev = pending.next.records.get("work.yaml").map(|r| r.revision);
    let current_meta = world.profile.map(ProfileKey::to_meta);
    let action = machine::plan_recovery(Some(pending), current_meta.as_ref()).unwrap();
    let mut next = world.clone();
    next.pending_json = None;
    match action {
        RecoveryAction::Nothing => unreachable!(),
        RecoveryAction::DiscardPending => {
            metrics.crash_discarded_before_commit += 1;
            // Must not alter subscriptions.json or backend-state.json.
            assert_eq!(next.index, world.index);
            assert_eq!(next.active, world.active);
        }
        RecoveryAction::PublishAndRemove {
            next: recovered_index,
            forget_profile,
        } => {
            metrics.crash_recovered_after_commit += 1;
            next.index = IndexKey::from_index(&recovered_index);
            // Mandatory invariant: recovery publishes exact recorded revision (no double bump).
            assert_eq!(next.index.record.map(|r| r.revision), expected_rev);
            if let Some(name) = forget_profile {
                let before = next.active;
                next.active = apply_forget(before, &name);
                match before {
                    Active::Work => {
                        assert_eq!(next.active, Active::None);
                        metrics.crash_cleared_deleted_active += 1;
                    }
                    Active::Other => {
                        assert_eq!(next.active, Active::Other);
                        metrics.crash_preserved_other_active += 1;
                    }
                    Active::None => assert_eq!(next.active, Active::None),
                }
            }
        }
    }
    next
}

fn check_clean_invariants(world: &World) {
    assert!(world.pending_json.is_none());
    let index = world.index.to_index();
    assert!(index.validate().is_ok());
    if let Some(sub) = world.index.record {
        // Every clean subscription MUST have a backing profile and positive revision.
        assert!(
            world.profile.is_some(),
            "orphan subscription without backing profile: {world:#?}"
        );
        assert!(sub.revision > 0);
        // Any subscription created after a deletion must strictly exceed deleted_revision.
        assert!(
            sub.revision > world.index.deleted_revision,
            "revision {} must exceed deleted_revision {}",
            sub.revision,
            world.index.deleted_revision
        );
    }
}

fn fetched_meta(content: Content) -> FetchedMeta {
    FetchedMeta {
        usage: None,
        home_url: None,
        server_interval_minutes: Some(60),
        kind: SourceKind::ClashYaml,
        route: TransportRoute::Direct,
        digest: content.digest(),
    }
}

fn foreground_transitions(world: &World, metrics: &mut Metrics, out: &mut Vec<World>) {
    let index = world.index.to_index();
    let max_rev = world
        .index
        .record
        .map_or(world.index.deleted_revision, |r| r.revision);

    // 1. Delete profile (when present)
    if world.profile.is_some() {
        let plan = machine::plan_delete(index.clone(), &work());
        execute_plan_all_outcomes(world, plan, None, out);
    }

    // 2. Local import (both when fresh and when detaching an existing subscription!)
    let was_subscribed = world.index.record.is_some();
    let plan = machine::plan_import_local(
        index.clone(),
        &work(),
        Display::One.as_str(),
        Content::Local.digest(),
        ProfileMode::Preserve,
    );
    if was_subscribed {
        assert!(matches!(plan, StorePlan::TwoPhase { .. }));
        metrics.local_replacement_detached += 1;
    } else {
        assert!(matches!(plan, StorePlan::DirectProfile(_)));
    }
    execute_plan_all_outcomes(world, plan, Some(Content::Local), out);

    // 3. Profile / subscription edits (when profile exists and revision budget permits)
    if let Some(prof) = world.profile {
        let meta = prof.to_meta();
        // 3a. Rename-only edit (must NOT invalidate in-flight refresh!)
        let new_disp = match prof.display {
            Display::One => Display::Two,
            Display::Two => Display::One,
        };
        let rename_plan =
            machine::plan_edit(index.clone(), &meta, Some(new_disp.as_str()), None, None).unwrap();
        execute_plan_all_outcomes(world, rename_plan, None, out);

        // 3b. Mode-only edit (MUST invalidate in-flight refresh!)
        let new_mode = match prof.mode {
            ModeKey::Preserve => ProfileMode::ExtractNodes,
            ModeKey::ExtractNodes => ProfileMode::Preserve,
        };
        let mode_plan =
            machine::plan_edit(index.clone(), &meta, None, Some(new_mode), None).unwrap();
        execute_plan_all_outcomes(world, mode_plan, None, out);

        // 3c. Subscription option / composite edits (when subscribed & under rev cap)
        if world.index.record.is_some() && max_rev < MAX_REV {
            let url_patch = SubscriptionOptionsPatch {
                url: Some(URL_B.into()),
                ..SubscriptionOptionsPatch::default()
            };
            let (_, patch_plan) = machine::plan_patch(
                index.clone(),
                &work(),
                Some(meta.display_name.clone()),
                url_patch,
            )
            .unwrap();
            execute_plan_all_outcomes(world, patch_plan, None, out);

            let composite_patch = SubscriptionOptionsPatch {
                auto_update: Some(false),
                ..SubscriptionOptionsPatch::default()
            };
            let comp_plan = machine::plan_edit(
                index.clone(),
                &meta,
                Some(new_disp.as_str()),
                Some(new_mode),
                Some(composite_patch),
            )
            .unwrap();
            assert!(matches!(comp_plan, StorePlan::TwoPhase { .. }));
            execute_plan_all_outcomes(world, comp_plan, None, out);
        }
    }

    // 4. Synchronous subscription import (when absent or replacing, under rev cap)
    if max_rev < MAX_REV {
        let snap = Snapshot {
            previous: world.index.record.map(SubKey::to_record),
            profile: world.profile.map(ProfileKey::to_meta),
        };
        let rec = SubscriptionRecord::new(
            work(),
            URL_A.parse().unwrap(),
            SubscriptionImportOptions {
                update_interval_minutes: Some(60),
                ..SubscriptionImportOptions::default()
            },
        )
        .unwrap();
        let meta = fetched_meta(Content::RemoteA);
        let current_profile = world.profile.map(ProfileKey::to_meta);
        if let Ok((_, plan)) = machine::plan_finish(
            index,
            current_profile.as_ref(),
            FinishInput {
                snap: &snap,
                record: rec,
                fetched: &meta,
                mode: ProfileMode::Preserve,
                import_display: Some(Display::One.as_str()),
                now_ms: 2_000,
            },
        ) {
            execute_plan_all_outcomes(world, plan, Some(Content::RemoteA), out);
        }
    }
}

fn async_download_transitions(world: &World, metrics: &mut Metrics, out: &mut Vec<World>) {
    let index = world.index.to_index();
    let max_rev = world
        .index
        .record
        .map_or(world.index.deleted_revision, |r| r.revision);

    // Start an in-flight refresh download if none is active and subscription exists.
    if world.in_flight.is_none() && world.index.record.is_some() && max_rev < MAX_REV {
        let snap = Snapshot {
            previous: world.index.record.map(SubKey::to_record),
            profile: world.profile.map(ProfileKey::to_meta),
        };
        if let Ok(Some(mode)) = machine::check_fetch_eligibility(&snap, None) {
            let mut started = world.clone();
            started.in_flight = Some(InFlight {
                previous: world.index.record,
                profile: world.profile,
                target_mode: ModeKey::from_mode(mode),
            });
            out.push(started);
        }
    }

    // Complete an in-flight download (both success and failure paths!).
    let Some(flight) = world.in_flight else {
        return;
    };
    let snap = flight.snapshot();
    let current_meta = world.profile.map(ProfileKey::to_meta);

    let sub_matches = flight.previous.map(|r| (r.revision, r.url))
        == world.index.record.map(|r| (r.revision, r.url));
    let prof_matches = flight.profile.map(|p| (p.content, p.mode, p.fragment))
        == world.profile.map(|p| (p.content, p.mode, p.fragment));
    let rename_only = sub_matches
        && prof_matches
        && flight.profile.map(|p| p.display) != world.profile.map(|p| p.display);

    // 1. Download succeeded -> commit via plan_finish
    let rec = flight.previous.unwrap().to_record();
    let meta = fetched_meta(Content::RemoteB);
    let mut cleared = world.clone();
    cleared.in_flight = None;

    let result = machine::plan_finish(
        index.clone(),
        current_meta.as_ref(),
        FinishInput {
            snap: &snap,
            record: rec.clone(),
            fetched: &meta,
            mode: flight.target_mode.to_mode(),
            import_display: None,
            now_ms: 5_000,
        },
    );

    if sub_matches
        && prof_matches
        && let Some(prof) = world.profile
    {
        let (summary, plan) = result.expect("matching refresh snapshot must commit");
        // Concurrent rename must be preserved!
        assert_eq!(summary.display_name.as_deref(), Some(prof.display.as_str()));
        if rename_only {
            metrics.rename_survived_refresh += 1;
        }
        if max_rev < MAX_REV {
            execute_plan_all_outcomes(&cleared, plan, Some(Content::RemoteB), out);
        } else {
            out.push(cleared.clone());
        }
    } else {
        assert!(
            matches!(result, Err(Error::StaleSubscription)),
            "stale download must be rejected with StaleSubscription"
        );
        metrics.stale_refresh_rejected += 1;
        // Detect specifically the delete-and-recreate-with-same-URL watermark block!
        if let (Some(old), Some(cur)) = (flight.previous, world.index.record)
            && old.url == cur.url
            && old.revision < cur.revision
            && world.index.deleted_revision >= old.revision
        {
            metrics.delete_recreate_watermark_blocked += 1;
        }
        out.push(cleared.clone());
    }

    // 2. Download failed -> record error via plan_failed
    let fail_plan = machine::plan_failed(index, &rec, SubscriptionError::Transport);
    if sub_matches {
        assert!(matches!(fail_plan, StorePlan::SaveIndex(_)));
        execute_plan_all_outcomes(&cleared, fail_plan, None, out);
    } else {
        assert!(matches!(fail_plan, StorePlan::Noop));
        metrics.stale_error_ignored += 1;
        out.push(cleared);
    }
}

fn assert_all_recoverable(states: &[World], reverse_edges: &[Vec<usize>]) {
    let mut recoverable = vec![false; states.len()];
    let mut rev_queue = VecDeque::new();
    for (idx, state) in states.iter().enumerate() {
        if state.is_clean() {
            recoverable[idx] = true;
            rev_queue.push_back(idx);
        }
    }
    while let Some(v) = rev_queue.pop_front() {
        for &u in &reverse_edges[v] {
            if !recoverable[u] {
                recoverable[u] = true;
                rev_queue.push_back(u);
            }
        }
    }
    for (idx, state) in states.iter().enumerate() {
        assert!(
            recoverable[idx],
            "unrecoverable pending state reached: {state:#?}"
        );
    }
}

fn seed_worlds() -> [World; 2] {
    [
        World {
            profile: None,
            index: IndexKey {
                deleted_revision: 0,
                record: None,
            },
            pending_json: None,
            active: Active::None,
            in_flight: None,
        },
        World {
            profile: Some(ProfileKey {
                content: Content::RemoteA,
                display: Display::One,
                mode: ModeKey::Preserve,
                fragment: false,
            }),
            index: IndexKey {
                deleted_revision: 0,
                record: Some(SubKey {
                    url: UrlKey::A,
                    auto_update: true,
                    has_error: false,
                    revision: 1,
                }),
            },
            pending_json: None,
            active: Active::Work,
            in_flight: None,
        },
    ]
}

#[test]
fn exhaustive_subscription_store_crash_and_concurrency_model() {
    let mut id_of: HashMap<World, usize> = HashMap::new();
    let mut states: Vec<World> = Vec::new();
    let mut reverse_edges: Vec<Vec<usize>> = Vec::new();
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut metrics = Metrics::default();

    for seed in seed_worlds() {
        let idx = states.len();
        id_of.insert(seed.clone(), idx);
        states.push(seed);
        reverse_edges.push(Vec::new());
        queue.push_back(idx);
    }

    let mut transition_count = 0usize;
    while let Some(u) = queue.pop_front() {
        let world = states[u].clone();
        let mut nexts = Vec::new();
        if world.pending_json.is_some() {
            nexts.push(recover_pending(&world, &mut metrics));
        } else {
            check_clean_invariants(&world);
            foreground_transitions(&world, &mut metrics, &mut nexts);
            async_download_transitions(&world, &mut metrics, &mut nexts);
        }

        let mut seen_out: HashSet<usize> = HashSet::new();
        for next in nexts {
            let v = if let Some(&existing) = id_of.get(&next) {
                existing
            } else {
                let idx = states.len();
                id_of.insert(next.clone(), idx);
                states.push(next);
                reverse_edges.push(Vec::new());
                queue.push_back(idx);
                idx
            };
            if seen_out.insert(v) {
                transition_count += 1;
                reverse_edges[v].push(u);
            }
        }
    }

    assert_all_recoverable(&states, &reverse_edges);
    assert_eq!(states.len(), 69_947);
    assert_eq!(transition_count, 265_431);
    assert!(metrics.crash_discarded_before_commit > 0);
    assert!(metrics.crash_recovered_after_commit > 0);
    assert!(metrics.crash_preserved_other_active > 0);
    assert!(metrics.crash_cleared_deleted_active > 0);
    assert!(metrics.stale_refresh_rejected > 0);
    assert!(metrics.stale_error_ignored > 0);
    assert!(metrics.rename_survived_refresh > 0);
    assert!(metrics.delete_recreate_watermark_blocked > 0);
    assert!(metrics.local_replacement_detached > 0);

    eprintln!(
        "subscription-store BFS: {} states, {} transitions | discarded={} recovered={} \
         active_cleared={} active_other_kept={} stale_rejected={} stale_err_ignored={} \
         rename_survived={} watermark_blocked={} local_detached={}",
        states.len(),
        transition_count,
        metrics.crash_discarded_before_commit,
        metrics.crash_recovered_after_commit,
        metrics.crash_cleared_deleted_active,
        metrics.crash_preserved_other_active,
        metrics.stale_refresh_rejected,
        metrics.stale_error_ignored,
        metrics.rename_survived_refresh,
        metrics.delete_recreate_watermark_blocked,
        metrics.local_replacement_detached,
    );
}
