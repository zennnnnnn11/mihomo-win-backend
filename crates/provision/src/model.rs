//! Exhaustive breadth-first crash, rollback, and recovery verifier for
//! `machine.rs`.
//!
//! Drives the exact production `machine::begin` / `Step` / `Query` / `Effect` /
//! `OnError` transitions over a symbolic filesystem + SCM world, checks all
//! safety invariants on every reachable state and transition, and proves by
//! reverse-BFS that every non-power-loss state can recover cleanly to a
//! quiescent state (`Fresh` or `Installed`).

use crate::{
    Action, Result,
    machine::{
        self, Backup, Effect, ExistingJournals, INSTALL, Installation, Journal, Leaf, OnError, PIN,
        POLICY, Query, ServiceSnapshot, Stage, Step,
    },
};
use mihomo_contract::update::Sha256Digest;
use std::collections::{HashMap, HashSet, VecDeque};

const SID: &str = "S-1-5-21-1-2-3-1001";
const TX1: &str = "11111111111111111111111111111111";
const TX2: &str = "22222222222222222222222222222222";
const TX3: &str = "33333333333333333333333333333333";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Release {
    V1,
    V2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Pin {
    None,
    A,
    B,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RulesDir {
    Absent,
    Empty,
    Seeded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Scm {
    Absent,
    Stopped { recovery: bool },
    Running { recovery: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TxId {
    One,
    Two,
    Three,
}

impl TxId {
    const fn as_str(self) -> &'static str {
        match self {
            Self::One => TX1,
            Self::Two => TX2,
            Self::Three => TX3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Fs {
    data_dir: bool,
    subdirs: bool,
    rules: RulesDir,
    install: Option<Release>,
    policy: Option<Release>,
    pin: Pin,
    primary: Option<String>,
    handoff: Option<String>,
}

impl Fs {
    const fn fresh() -> Self {
        Self {
            data_dir: false,
            subdirs: false,
            rules: RulesDir::Absent,
            install: None,
            policy: None,
            pin: Pin::None,
            primary: None,
            handoff: None,
        }
    }

    const fn installed(release: Release, pin: Pin) -> Self {
        Self {
            data_dir: true,
            subdirs: true,
            rules: RulesDir::Seeded,
            install: Some(release),
            policy: Some(release),
            pin,
            primary: None,
            handoff: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum InstallPhase {
    Prepared,
    Provisioned,
    Verified,
    RollingBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MaintainPhase {
    HandoffOnly,
    Prepared,
    Provisioned,
    Verified,
    CommittedWaitingHandoff,
    RollingBackPrimary,
    RollingBackHandoff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum UninstallPhase {
    Prepared,
    Committing,
    RollingBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct MaintainCtx {
    tx: TxId,
    from: Release,
    to: Release,
    was_running: bool,
    expected_pin: Pin,
    handoff: Option<TxId>,
    phase: MaintainPhase,
}

impl MaintainCtx {
    const fn with_phase(self, phase: MaintainPhase) -> Self {
        Self { phase, ..self }
    }

    const fn rollback_scm(self) -> Scm {
        if self.handoff.is_some() {
            Scm::Absent
        } else {
            Scm::Stopped { recovery: false }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct UninstallCtx {
    tx: TxId,
    purge: bool,
    from: Release,
    was_running: bool,
    expected_pin: Pin,
    phase: UninstallPhase,
}

impl UninstallCtx {
    const fn with_phase(self, phase: UninstallPhase) -> Self {
        Self { phase, ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Session {
    Idle,
    Install {
        tx: TxId,
        target: Release,
        phase: InstallPhase,
    },
    Maintain(MaintainCtx),
    Uninstall(UninstallCtx),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct World {
    fs: Fs,
    scm: Scm,
    session: Session,
    cleaning_committed: bool,
}

impl World {
    fn is_clean_fresh(&self) -> bool {
        self.session == Session::Idle && self.fs == Fs::fresh() && self.scm == Scm::Absent
    }

    fn is_clean_installed(&self) -> bool {
        self.session == Session::Idle
            && self.fs.data_dir
            && self.fs.subdirs
            && self.fs.install.is_some()
            && self.fs.install == self.fs.policy
            && self.fs.primary.is_none()
            && self.fs.handoff.is_none()
            && matches!(
                self.scm,
                Scm::Stopped { recovery: true } | Scm::Running { recovery: true }
            )
    }

    fn is_quiescent(&self) -> bool {
        self.is_clean_fresh() || self.is_clean_installed()
    }
}

const fn digest(byte: u8) -> Sha256Digest {
    Sha256Digest([byte; 32])
}

fn release_install(release: Release) -> Installation {
    match release {
        Release::V1 => Installation {
            product: "Meridian/v1".into(),
            owner_sid: SID.into(),
            core: digest(0x11),
            country: digest(0x12),
        },
        Release::V2 => Installation {
            product: "Meridian/v1".into(),
            owner_sid: SID.into(),
            core: digest(0x21),
            country: digest(0x22),
        },
    }
}

fn release_install_json(release: Release) -> String {
    serde_json::to_string(&release_install(release)).unwrap()
}

fn release_policy_json(release: Release) -> String {
    match release {
        Release::V1 => r#"{"release":"v1"}"#.into(),
        Release::V2 => r#"{"release":"v2"}"#.into(),
    }
}

fn pin_json(pin: Pin) -> Option<String> {
    match pin {
        Pin::None => None,
        Pin::A => Some(serde_json::to_string(&digest(0xA1)).unwrap()),
        Pin::B => Some(serde_json::to_string(&digest(0xB2)).unwrap()),
    }
}

fn parse_release_install(text: &str) -> Release {
    let inst: Installation = serde_json::from_str(text).unwrap();
    if inst.core == digest(0x11) {
        Release::V1
    } else if inst.core == digest(0x21) {
        Release::V2
    } else {
        panic!("unexpected installation digest")
    }
}

fn parse_release_policy(text: Option<&str>) -> Option<Release> {
    match text {
        None => None,
        Some(r#"{"release":"v1"}"#) => Some(Release::V1),
        Some(r#"{"release":"v2"}"#) => Some(Release::V2),
        Some(other) => panic!("unexpected policy json: {other}"),
    }
}

fn parse_pin(text: Option<&str>) -> Pin {
    match text {
        None => Pin::None,
        Some(raw) => {
            let d: Sha256Digest = serde_json::from_str(raw).unwrap();
            if d == digest(0xA1) {
                Pin::A
            } else if d == digest(0xB2) {
                Pin::B
            } else {
                panic!("unexpected pin digest")
            }
        }
    }
}

fn release_backup(release: Release) -> Backup {
    Backup {
        installation: release_install_json(release),
        policy: Some(release_policy_json(release)),
        pin: None,
    }
}

fn capture_fs_backup(fs: &Fs) -> Result<Backup> {
    if !fs.data_dir || !fs.subdirs {
        return Err("missing private directory".into());
    }
    let install = fs.install.ok_or("missing ownership record")?;
    Ok(Backup {
        installation: release_install_json(install),
        policy: fs.policy.map(release_policy_json),
        pin: pin_json(fs.pin),
    })
}

const fn scm_snapshot(scm: Scm) -> ServiceSnapshot {
    match scm {
        Scm::Absent => ServiceSnapshot::Absent,
        Scm::Stopped { .. } => ServiceSnapshot::Stopped,
        Scm::Running { .. } => ServiceSnapshot::Running,
    }
}

const fn expected_restored_scm(was_running: bool) -> Scm {
    if was_running {
        Scm::Running { recovery: true }
    } else {
        Scm::Stopped { recovery: true }
    }
}

#[derive(Clone, Debug)]
struct RunOutcome {
    world: World,
    ok: bool,
    user_cleanup_ran: bool,
    firewall_removed: bool,
}

#[derive(Default)]
struct Metrics {
    unavailable_enrollments: usize,
    failed_purge_checks: usize,
    retained_without_user: usize,
    power_loss_unowned_empty_dir: usize,
    remove_dir_lock_recoveries: usize,
    interrupted_cleanup_recoveries: usize,
    rollback_after_cleaning_rejected: usize,
    rollback_after_removing_rejected: usize,
    shutdown_pin_updates_preserved: usize,
}

fn eval_query(world: &World, target_release: Release, query: Query) -> Result<Step> {
    match query {
        Query::Service { next, .. } => next.resume(scm_snapshot(world.scm)),
        Query::Interactive {
            id,
            expected,
            service_present,
        } => machine::after_interactive(id, &expected, service_present, SID.into()),
        Query::DataPresent { next } => Ok(next.resume(world.fs.data_dir)),
        Query::ExistingJournals { id, kind, service } => {
            if world.fs.data_dir {
                let journals = ExistingJournals {
                    primary: world.fs.primary.is_some(),
                    handoff: world.fs.handoff.is_some(),
                };
                machine::after_existing_journals(id, kind, service, journals)
            } else {
                Err("missing data directory".into())
            }
        }
        Query::ReadJournal { leaf, next } => {
            if world.fs.data_dir {
                let text = match leaf {
                    Leaf::Primary => world.fs.primary.clone(),
                    Leaf::Handoff => world.fs.handoff.clone(),
                };
                next.resume(text)
            } else {
                Err("missing data directory".into())
            }
        }
        Query::CaptureBackup { next } => capture_fs_backup(&world.fs).and_then(|b| next.resume(b)),
        Query::ReleaseBackup { next, .. } => next.resume(release_backup(target_release)),
    }
}

fn inject_effect_failure(
    world: &World,
    effect: &Effect,
    on_error: &OnError,
    user_ran: bool,
    fw_ran: bool,
    metrics: &mut Metrics,
    out: &mut Vec<RunOutcome>,
) {
    let mut failed_world = world.clone();
    if let Some(cleanup) = on_error.clone().cleanup_step() {
        let cleanup_ok = apply_effect(&mut failed_world, &cleanup, false);
        assert!(cleanup_ok.is_ok(), "cleanup effect must succeed in model");
        if let Effect::ReverifyAndSaveJournal { journal } = &cleanup {
            metrics.remove_dir_lock_recoveries += 1;
            assert!(failed_world.fs.data_dir);
            let saved = failed_world
                .fs
                .primary
                .as_deref()
                .expect("journal must be re-persisted on remove_dir failure");
            let expected_id = (journal.stage != Stage::Cleaning).then_some(journal.id.as_str());
            let decoded = Journal::decode(saved, expected_id)
                .expect("re-persisted journal must decode for retry");
            assert_eq!(decoded.stage, journal.stage);
        }
    }
    if matches!(effect, Effect::SaveJournal { .. }) && matches!(on_error, OnError::RemoveDataRoot) {
        assert!(!failed_world.fs.data_dir);
    }
    out.push(RunOutcome {
        world: failed_world,
        ok: false,
        user_cleanup_ran: user_ran,
        firewall_removed: fw_ran,
    });
}

fn run_step_all_outcomes(
    world: &World,
    target_release: Release,
    step: Step,
    shutdown_pin_update: bool,
    metrics: &mut Metrics,
    out: &mut Vec<RunOutcome>,
) {
    let mut stack = vec![(world.clone(), step, false, false)];
    while let Some((mut w, current, user_ran, fw_ran)) = stack.pop() {
        if matches!(current, Step::Query(Query::Interactive { .. })) {
            assert_eq!(&w, world);
            metrics.unavailable_enrollments += 1;
            out.push(RunOutcome {
                world: w.clone(),
                ok: false,
                user_cleanup_ran: user_ran,
                firewall_removed: fw_ran,
            });
        }
        match current {
            Step::Done => out.push(RunOutcome {
                world: w,
                ok: true,
                user_cleanup_ran: user_ran,
                firewall_removed: fw_ran,
            }),

            Step::Query(query) => match eval_query(&w, target_release, query) {
                Ok(step) => stack.push((w, step, user_ran, fw_ran)),
                Err(_) => out.push(RunOutcome {
                    world: w,
                    ok: false,
                    user_cleanup_ran: user_ran,
                    firewall_removed: fw_ran,
                }),
            },
            Step::Apply {
                effect,
                on_error,
                next,
            } => {
                if matches!(effect, Effect::VerifyUninstallUser { .. }) {
                    // Session loss or a journal must abort before any persistent effect.
                    assert_eq!(&w, world);
                    metrics.failed_purge_checks += 1;
                }
                if matches!(effect, Effect::CleanupInteractiveUser { purge: false, .. }) {
                    // No eligible owner: retention skips HKCU and still finishes cleanup.
                    metrics.retained_without_user += 1;
                    stack.push((w.clone(), (*next).clone(), user_ran, fw_ran));
                }
                if matches!(
                    effect,
                    Effect::SaveJournal { .. }
                        | Effect::WritePrivate { .. }
                        | Effect::ConfigureRecovery
                        | Effect::VerifyUninstallUser { .. }
                        | Effect::CleanupInteractiveUser { .. }
                        | Effect::RemoveFirewall
                        | Effect::RemoveDataRoot
                ) {
                    inject_effect_failure(&w, &effect, &on_error, user_ran, fw_ran, metrics, out);
                }
                if matches!(
                    effect,
                    Effect::CreateDataRoot
                        | Effect::UnlinkJournal {
                            leaf: Leaf::Primary
                        }
                ) {
                    metrics.power_loss_unowned_empty_dir += 1;
                }
                let next_user = user_ran || matches!(effect, Effect::CleanupInteractiveUser { .. });
                let next_fw = fw_ran || matches!(effect, Effect::RemoveFirewall);
                if matches!(
                    effect,
                    Effect::CleanupInteractiveUser { .. } | Effect::RemoveFirewall
                ) {
                    assert!(
                        !w.cleaning_committed,
                        "CleanupInteractiveUser/RemoveFirewall must never replay after Stage::Cleaning"
                    );
                }
                if apply_effect(&mut w, &effect, shutdown_pin_update).is_ok() {
                    if let Effect::SaveJournal { journal } = &effect
                        && journal.stage == Stage::Cleaning
                    {
                        w.cleaning_committed = true;
                    }
                    stack.push((w, *next, next_user, next_fw));
                } else {
                    if let Some(cleanup) = on_error.cleanup_step() {
                        let _ = apply_effect(&mut w, &cleanup, false);
                    }
                    out.push(RunOutcome {
                        world: w,
                        ok: false,
                        user_cleanup_ran: next_user,
                        firewall_removed: next_fw,
                    });
                }
            }
        }
    }
}

fn apply_private_write(world: &mut World, name: &str, contents: Option<&str>) -> Result<()> {
    if !world.fs.data_dir || !world.fs.subdirs {
        return Err("missing private dir".into());
    }
    match name {
        INSTALL => world.fs.install = contents.map(parse_release_install),
        POLICY => world.fs.policy = parse_release_policy(contents),
        PIN => world.fs.pin = parse_pin(contents),
        other => panic!("unexpected private file: {other}"),
    }
    Ok(())
}

fn apply_effect(world: &mut World, effect: &Effect, shutdown_pin_update: bool) -> Result<()> {
    match effect {
        Effect::RequireFresh { service_present } => {
            if *service_present || world.fs.data_dir {
                return Err("installation location or service already owned".into());
            }
        }
        Effect::CreateDataRoot => world.fs.data_dir = true,
        Effect::CheckExisting { .. } => {
            if !world.fs.data_dir {
                return Err("missing data dir".into());
            }
        }
        Effect::CheckLayout { .. } | Effect::VerifyPrivate => {
            if !world.fs.data_dir || !world.fs.subdirs {
                return Err("missing managed layout".into());
            }
        }
        Effect::CheckInterruptedCleanup { .. } => {
            if !world.fs.data_dir || world.fs.handoff.is_some() {
                return Err("unexpected installation data".into());
            }
        }
        Effect::VerifyUninstallUser { .. }
        | Effect::VerifyArtifacts
        | Effect::CleanupInteractiveUser { .. }
        | Effect::RemoveFirewall => {}
        Effect::SaveJournal { journal } | Effect::ReverifyAndSaveJournal { journal } => {
            if !world.fs.data_dir {
                return Err("missing data dir".into());
            }
            let encoded = serde_json::to_string(journal)?;
            match journal.stage.leaf() {
                Leaf::Primary => world.fs.primary = Some(encoded),
                Leaf::Handoff => world.fs.handoff = Some(encoded),
            }
        }
        Effect::StopService => match world.scm {
            Scm::Absent => return Err("missing service".into()),
            Scm::Stopped { recovery } | Scm::Running { recovery } => {
                world.scm = Scm::Stopped { recovery };
                if shutdown_pin_update && world.fs.install.is_some() {
                    world.fs.pin = Pin::B;
                }
            }
        },
        Effect::CreateDirs { .. } => {
            if !world.fs.data_dir {
                return Err("missing data dir".into());
            }
            world.fs.subdirs = true;
        }
        Effect::WritePrivate { name, contents } => {
            apply_private_write(world, name, contents.as_deref())?;
        }
        Effect::ConfigureRecovery => match &mut world.scm {
            Scm::Absent => return Err("missing service".into()),
            Scm::Stopped { recovery } | Scm::Running { recovery } => *recovery = true,
        },
        Effect::StartService => match world.scm {
            Scm::Absent => return Err("missing service".into()),
            Scm::Stopped { recovery } | Scm::Running { recovery } => {
                world.scm = Scm::Running { recovery };
            }
        },
        Effect::RemoveEmptyRules => {
            if world.fs.rules == RulesDir::Empty {
                world.fs.rules = RulesDir::Absent;
            }
        }
        Effect::CleanLayout { .. } => {
            if world.scm != Scm::Absent {
                return Err("service still registered".into());
            }
            world.fs.subdirs = false;
            world.fs.rules = RulesDir::Absent;
            world.fs.install = None;
            world.fs.policy = None;
            world.fs.pin = Pin::None;
        }
        Effect::VerifyOnlyPrimaryJournalRemains => {
            if world.fs.subdirs || world.fs.handoff.is_some() {
                return Err("unexpected installation data retained".into());
            }
        }
        Effect::UnlinkJournal { leaf } => match leaf {
            Leaf::Primary => world.fs.primary = None,
            Leaf::Handoff => world.fs.handoff = None,
        },
        Effect::RemoveDataRoot => {
            if world.fs.subdirs || world.fs.primary.is_some() || world.fs.handoff.is_some() {
                return Err("directory not empty".into());
            }
            world.fs.data_dir = false;
            world.cleaning_committed = false;
        }
    }
    Ok(())
}

fn run_action(
    world: &World,
    tx: TxId,
    action: Action<'_>,
    target_release: Release,
    shutdown_pin_update: bool,
    metrics: &mut Metrics,
) -> Vec<RunOutcome> {
    let mut out = Vec::new();
    match machine::begin(tx.as_str(), action) {
        Ok(step) => run_step_all_outcomes(
            world,
            target_release,
            step,
            shutdown_pin_update,
            metrics,
            &mut out,
        ),
        Err(_) => out.push(RunOutcome {
            world: world.clone(),
            ok: false,
            user_cleanup_ran: false,
            firewall_removed: false,
        }),
    }
    out
}

fn check_state_invariants(world: &World, metrics: &mut Metrics) {
    if let Some(raw) = &world.fs.primary
        && let Ok(parsed) = serde_json::from_str::<Journal>(raw)
        && matches!(parsed.stage, Stage::Removing { .. } | Stage::Cleaning)
    {
        let outcomes = run_action(
            world,
            tx_from_str(&parsed.id),
            Action::Rollback,
            Release::V1,
            false,
            metrics,
        );
        for outcome in outcomes {
            assert!(
                !outcome.ok,
                "Rollback must fail closed in stage {:?}",
                parsed.stage
            );
            assert_eq!(outcome.world.fs, world.fs);
            assert_eq!(outcome.world.scm, world.scm);
        }
        match parsed.stage {
            Stage::Removing { .. } => metrics.rollback_after_removing_rejected += 1,
            Stage::Cleaning => metrics.rollback_after_cleaning_rejected += 1,
            Stage::Handoff
            | Stage::Prepared
            | Stage::Publishing
            | Stage::Published
            | Stage::Ready
            | Stage::Uninstall { .. } => unreachable!(),
        }
    }

    if world.scm == Scm::Absent
        && world.fs.data_dir
        && let Some(raw) = &world.fs.primary
        && let Ok(parsed) = serde_json::from_str::<Journal>(raw)
        && parsed.stage != Stage::Cleaning
    {
        let fresh_tx = other_tx(&parsed.id);
        for outcome in run_action(
            world,
            fresh_tx,
            Action::Install(SID),
            Release::V1,
            false,
            metrics,
        ) {
            assert!(
                !outcome.ok,
                "Fresh install must not adopt non-Cleaning stage {:?}",
                parsed.stage
            );
            assert!(!outcome.user_cleanup_ran && !outcome.firewall_removed);
        }
    }

    if let Some(raw) = &world.fs.handoff
        && let Ok(parsed) = serde_json::from_str::<Journal>(raw)
    {
        let wrong_tx = other_tx(&parsed.id);
        for action in [Action::UndoHandoff, Action::FinishHandoff] {
            let outcomes = run_action(world, wrong_tx, action, Release::V1, false, metrics);
            assert!(outcomes.iter().all(|o| !o.ok));
        }
    }
}

fn tx_from_str(id: &str) -> TxId {
    if id == TX1 {
        TxId::One
    } else if id == TX2 {
        TxId::Two
    } else {
        TxId::Three
    }
}

fn other_tx(id: &str) -> TxId {
    if id == TX1 { TxId::Two } else { TxId::One }
}

fn idle_transitions(world: &World, metrics: &mut Metrics, out: &mut Vec<World>) {
    if world.is_clean_fresh() {
        for o in run_action(
            world,
            TxId::One,
            Action::Install(SID),
            Release::V1,
            false,
            metrics,
        ) {
            let phase = if o.ok {
                InstallPhase::Prepared
            } else {
                InstallPhase::RollingBack
            };
            out.push(World {
                session: Session::Install {
                    tx: TxId::One,
                    target: Release::V1,
                    phase,
                },
                ..o.world
            });
        }
        return;
    }
    if world.is_clean_installed() {
        idle_installed_transitions(world, metrics, out);
    }
}

fn idle_installed_transitions(world: &World, metrics: &mut Metrics, out: &mut Vec<World>) {
    let current = world.fs.install.unwrap();
    let was_running = matches!(world.scm, Scm::Running { .. });
    let cur_pin = world.fs.pin;

    for pin_bump in [false, true] {
        if pin_bump && (!was_running || cur_pin == Pin::B) {
            continue;
        }
        let expected_pin = if pin_bump { Pin::B } else { cur_pin };
        for o in run_action(
            world,
            TxId::One,
            Action::Maintain,
            current,
            pin_bump,
            metrics,
        ) {
            let ctx = MaintainCtx {
                tx: TxId::One,
                from: current,
                to: current,
                was_running,
                expected_pin: if o.ok { expected_pin } else { cur_pin },
                handoff: None,
                phase: if o.ok {
                    MaintainPhase::Prepared
                } else {
                    MaintainPhase::RollingBackPrimary
                },
            };
            out.push(World {
                session: Session::Maintain(ctx),
                ..o.world
            });
        }
    }

    if current == Release::V1 {
        for o in run_action(
            world,
            TxId::One,
            Action::Handoff,
            Release::V2,
            false,
            metrics,
        ) {
            let ctx = MaintainCtx {
                tx: TxId::Two,
                from: Release::V1,
                to: Release::V2,
                was_running,
                expected_pin: cur_pin,
                handoff: Some(TxId::One),
                phase: if o.ok {
                    MaintainPhase::HandoffOnly
                } else {
                    MaintainPhase::RollingBackHandoff
                },
            };
            out.push(World {
                session: Session::Maintain(ctx),
                ..o.world
            });
        }
    }

    for purge in [false, true] {
        for o in run_action(
            world,
            TxId::One,
            Action::Uninstall { purge },
            current,
            false,
            metrics,
        ) {
            let ctx = UninstallCtx {
                tx: TxId::One,
                purge,
                from: current,
                was_running,
                expected_pin: cur_pin,
                phase: if o.ok {
                    UninstallPhase::Prepared
                } else {
                    UninstallPhase::RollingBack
                },
            };
            out.push(World {
                session: Session::Uninstall(ctx),
                ..o.world
            });
        }
    }
}

fn install_abort(world: &World, tx: TxId, target: Release, rules: RulesDir) -> World {
    let mut w = world.clone();
    w.scm = Scm::Absent;
    w.fs.rules = rules;
    w.session = Session::Install {
        tx,
        target,
        phase: InstallPhase::RollingBack,
    };
    w
}

fn install_transitions(
    world: &World,
    tx: TxId,
    target: Release,
    phase: InstallPhase,
    metrics: &mut Metrics,
    out: &mut Vec<World>,
) {
    match phase {
        InstallPhase::Prepared => {
            let mut msi = world.clone();
            msi.fs.rules = RulesDir::Seeded;
            msi.scm = Scm::Stopped { recovery: false };
            for o in run_action(&msi, tx, Action::Provision, target, false, metrics) {
                if o.ok {
                    out.push(World {
                        session: Session::Install {
                            tx,
                            target,
                            phase: InstallPhase::Provisioned,
                        },
                        ..o.world
                    });
                } else {
                    out.push(install_abort(&o.world, tx, target, RulesDir::Empty));
                }
            }
            out.push(install_abort(world, tx, target, world.fs.rules));
        }
        InstallPhase::Provisioned => {
            for started in [true, false] {
                let mut msi = world.clone();
                msi.scm = if started {
                    Scm::Running { recovery: true }
                } else {
                    Scm::Stopped { recovery: true }
                };
                for o in run_action(&msi, tx, Action::VerifyReady, target, false, metrics) {
                    if o.ok {
                        assert!(started, "VerifyReady must reject non-Running service");
                        out.push(World {
                            session: Session::Install {
                                tx,
                                target,
                                phase: InstallPhase::Verified,
                            },
                            ..o.world
                        });
                    } else {
                        out.push(install_abort(&o.world, tx, target, RulesDir::Empty));
                    }
                }
            }
        }
        InstallPhase::Verified => {
            for o in run_action(world, tx, Action::Commit, target, false, metrics) {
                if o.ok {
                    let w = World {
                        session: Session::Idle,
                        ..o.world
                    };
                    assert!(w.is_clean_installed());
                    assert_eq!(w.fs.install, Some(target));
                    assert_eq!(w.fs.policy, Some(target));
                    assert_eq!(w.fs.pin, Pin::None);
                    out.push(w);
                } else {
                    out.push(install_abort(&o.world, tx, target, RulesDir::Empty));
                }
            }
        }
        InstallPhase::RollingBack => {
            for o in run_action(world, tx, Action::Rollback, target, false, metrics) {
                if o.ok {
                    let w = World {
                        session: Session::Idle,
                        ..o.world
                    };
                    assert!(
                        w.is_clean_fresh(),
                        "fresh rollback must restore clean Fresh"
                    );
                    out.push(w);
                } else {
                    out.push(o.world);
                }
            }
        }
    }
}

fn maintain_abort(world: &World, ctx: MaintainCtx) -> World {
    let mut w = world.clone();
    w.fs.rules = RulesDir::Empty;
    w.scm = ctx.rollback_scm();
    w.session = Session::Maintain(ctx.with_phase(MaintainPhase::RollingBackPrimary));
    w
}

fn maintain_forward_transitions(
    world: &World,
    ctx: MaintainCtx,
    metrics: &mut Metrics,
    out: &mut Vec<World>,
) {
    match ctx.phase {
        MaintainPhase::HandoffOnly => {
            for o in run_action(world, ctx.tx, Action::Maintain, ctx.to, false, metrics) {
                let phase = if o.ok {
                    MaintainPhase::Prepared
                } else {
                    MaintainPhase::RollingBackPrimary
                };
                out.push(World {
                    session: Session::Maintain(ctx.with_phase(phase)),
                    ..o.world
                });
            }
            out.push(World {
                session: Session::Maintain(ctx.with_phase(MaintainPhase::RollingBackHandoff)),
                ..world.clone()
            });
        }
        MaintainPhase::Prepared => {
            let mut msi = world.clone();
            msi.fs.rules = RulesDir::Seeded;
            msi.scm = Scm::Stopped { recovery: false };
            for o in run_action(&msi, ctx.tx, Action::Provision, ctx.to, false, metrics) {
                if o.ok {
                    out.push(World {
                        session: Session::Maintain(ctx.with_phase(MaintainPhase::Provisioned)),
                        ..o.world
                    });
                } else {
                    out.push(maintain_abort(&o.world, ctx));
                }
            }
            out.push(maintain_abort(world, ctx));
        }
        MaintainPhase::Provisioned => {
            for started in [true, false] {
                let mut msi = world.clone();
                msi.scm = if started {
                    Scm::Running { recovery: true }
                } else {
                    Scm::Stopped { recovery: true }
                };
                for o in run_action(&msi, ctx.tx, Action::VerifyReady, ctx.to, false, metrics) {
                    if o.ok {
                        assert!(started);
                        out.push(World {
                            session: Session::Maintain(ctx.with_phase(MaintainPhase::Verified)),
                            ..o.world
                        });
                    } else {
                        out.push(maintain_abort(&o.world, ctx));
                    }
                }
            }
        }
        MaintainPhase::Verified => {
            for o in run_action(world, ctx.tx, Action::Commit, ctx.to, false, metrics) {
                if o.ok {
                    let mut w = o.world;
                    if ctx.handoff.is_some() {
                        w.session = Session::Maintain(
                            ctx.with_phase(MaintainPhase::CommittedWaitingHandoff),
                        );
                    } else {
                        w.session = Session::Idle;
                        assert!(w.is_clean_installed());
                        assert_eq!(w.fs.install, Some(ctx.to));
                        assert_eq!(w.fs.policy, Some(ctx.to));
                        assert_eq!(w.fs.pin, Pin::None);
                    }
                    out.push(w);
                } else {
                    out.push(maintain_abort(&o.world, ctx));
                }
            }
        }
        MaintainPhase::CommittedWaitingHandoff
        | MaintainPhase::RollingBackPrimary
        | MaintainPhase::RollingBackHandoff => unreachable!(),
    }
}

fn maintain_recovery_transitions(
    world: &World,
    ctx: MaintainCtx,
    metrics: &mut Metrics,
    out: &mut Vec<World>,
) {
    match ctx.phase {
        MaintainPhase::CommittedWaitingHandoff => {
            let h_tx = ctx.handoff.unwrap();
            for o in run_action(world, h_tx, Action::FinishHandoff, ctx.to, false, metrics) {
                if o.ok {
                    let w = World {
                        session: Session::Idle,
                        ..o.world
                    };
                    assert!(w.is_clean_installed());
                    assert_eq!(w.fs.install, Some(ctx.to));
                    assert_eq!(w.fs.policy, Some(ctx.to));
                    assert_eq!(w.fs.pin, Pin::None);
                    out.push(w);
                } else {
                    out.push(o.world);
                }
            }
        }
        MaintainPhase::RollingBackPrimary => {
            for o in run_action(world, ctx.tx, Action::Rollback, ctx.to, false, metrics) {
                if o.ok {
                    let mut w = o.world;
                    assert_eq!(w.fs.install, Some(ctx.from));
                    assert_eq!(w.fs.policy, Some(ctx.from));
                    assert_eq!(w.fs.pin, ctx.expected_pin);
                    assert_ne!(w.fs.rules, RulesDir::Empty);
                    if ctx.expected_pin == Pin::B {
                        metrics.shutdown_pin_updates_preserved += 1;
                    }
                    if ctx.handoff.is_some() {
                        w.scm = Scm::Stopped { recovery: false };
                        w.session =
                            Session::Maintain(ctx.with_phase(MaintainPhase::RollingBackHandoff));
                    } else {
                        assert_eq!(w.scm, expected_restored_scm(ctx.was_running));
                        w.session = Session::Idle;
                        assert!(w.is_clean_installed());
                    }
                    out.push(w);
                } else {
                    out.push(o.world);
                }
            }
        }
        MaintainPhase::RollingBackHandoff => {
            let h_tx = ctx.handoff.unwrap();
            let mut ready = world.clone();
            if ready.scm == Scm::Absent {
                ready.scm = Scm::Stopped { recovery: false };
            }
            for o in run_action(&ready, h_tx, Action::UndoHandoff, ctx.from, false, metrics) {
                if o.ok {
                    let w = World {
                        session: Session::Idle,
                        ..o.world
                    };
                    assert_eq!(w.scm, expected_restored_scm(ctx.was_running));
                    assert_eq!(w.fs.install, Some(ctx.from));
                    assert_eq!(w.fs.policy, Some(ctx.from));
                    assert_eq!(w.fs.pin, ctx.expected_pin);
                    assert!(w.is_clean_installed());
                    out.push(w);
                } else {
                    out.push(o.world);
                }
            }
        }
        MaintainPhase::HandoffOnly
        | MaintainPhase::Prepared
        | MaintainPhase::Provisioned
        | MaintainPhase::Verified => unreachable!(),
    }
}

fn uninstall_transitions(
    world: &World,
    ctx: UninstallCtx,
    metrics: &mut Metrics,
    out: &mut Vec<World>,
) {
    match ctx.phase {
        UninstallPhase::Prepared => {
            let mut removed = world.clone();
            removed.scm = Scm::Absent;
            removed.fs.rules = RulesDir::Empty;
            removed.session = Session::Uninstall(ctx.with_phase(UninstallPhase::Committing));
            out.push(removed);

            let mut abort = world.clone();
            abort.scm = Scm::Stopped { recovery: false };
            abort.session = Session::Uninstall(ctx.with_phase(UninstallPhase::RollingBack));
            out.push(abort);
        }
        UninstallPhase::Committing => {
            for o in run_action(world, ctx.tx, Action::Commit, ctx.from, false, metrics) {
                if o.ok {
                    let w = World {
                        session: Session::Idle,
                        ..o.world
                    };
                    assert!(w.is_clean_fresh());
                    out.push(w);
                } else {
                    out.push(o.world.clone());
                    if let Some(raw) = &o.world.fs.primary
                        && let Ok(parsed) = serde_json::from_str::<Journal>(raw)
                        && parsed.stage == Stage::Cleaning
                    {
                        for inst in run_action(
                            &o.world,
                            TxId::Three,
                            Action::Install(SID),
                            Release::V1,
                            false,
                            metrics,
                        ) {
                            assert!(
                                !inst.user_cleanup_ran && !inst.firewall_removed,
                                "Interrupted cleanup must never replay user cleanup or firewall"
                            );
                            if inst.ok {
                                metrics.interrupted_cleanup_recoveries += 1;
                                out.push(World {
                                    session: Session::Install {
                                        tx: TxId::Three,
                                        target: Release::V1,
                                        phase: InstallPhase::Prepared,
                                    },
                                    ..inst.world
                                });
                            }
                        }
                    }
                }
            }
        }
        UninstallPhase::RollingBack => {
            for o in run_action(world, ctx.tx, Action::Rollback, ctx.from, false, metrics) {
                if o.ok {
                    let w = World {
                        session: Session::Idle,
                        ..o.world
                    };
                    assert_eq!(w.scm, expected_restored_scm(ctx.was_running));
                    assert_eq!(w.fs.install, Some(ctx.from));
                    assert_eq!(w.fs.policy, Some(ctx.from));
                    assert_eq!(w.fs.pin, ctx.expected_pin);
                    assert!(w.is_clean_installed());
                    out.push(w);
                } else {
                    out.push(o.world);
                }
            }
        }
    }
}

fn transitions(world: &World, metrics: &mut Metrics) -> Vec<World> {
    let mut out = Vec::new();
    match world.session {
        Session::Idle => idle_transitions(world, metrics, &mut out),
        Session::Install { tx, target, phase } => {
            install_transitions(world, tx, target, phase, metrics, &mut out);
        }
        Session::Maintain(ctx) => match ctx.phase {
            MaintainPhase::HandoffOnly
            | MaintainPhase::Prepared
            | MaintainPhase::Provisioned
            | MaintainPhase::Verified => {
                maintain_forward_transitions(world, ctx, metrics, &mut out);
            }
            MaintainPhase::CommittedWaitingHandoff
            | MaintainPhase::RollingBackPrimary
            | MaintainPhase::RollingBackHandoff => {
                maintain_recovery_transitions(world, ctx, metrics, &mut out);
            }
        },
        Session::Uninstall(ctx) => uninstall_transitions(world, ctx, metrics, &mut out),
    }
    out
}

#[test]
fn exhaustive_provision_crash_and_rollback_model() {
    let seeds = [
        World {
            fs: Fs::fresh(),
            scm: Scm::Absent,
            session: Session::Idle,
            cleaning_committed: false,
        },
        World {
            fs: Fs::installed(Release::V1, Pin::A),
            scm: Scm::Running { recovery: true },
            session: Session::Idle,
            cleaning_committed: false,
        },
        World {
            fs: Fs::installed(Release::V1, Pin::None),
            scm: Scm::Stopped { recovery: true },
            session: Session::Idle,
            cleaning_committed: false,
        },
    ];

    let mut id_of: HashMap<World, usize> = HashMap::new();
    let mut states: Vec<World> = Vec::new();
    let mut reverse_edges: Vec<Vec<usize>> = Vec::new();
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut metrics = Metrics::default();

    for seed in seeds {
        let idx = states.len();
        id_of.insert(seed.clone(), idx);
        states.push(seed);
        reverse_edges.push(Vec::new());
        queue.push_back(idx);
    }

    let mut transition_count = 0usize;
    while let Some(u) = queue.pop_front() {
        let world = states[u].clone();
        check_state_invariants(&world, &mut metrics);

        let mut seen_out: HashSet<usize> = HashSet::new();
        for next in transitions(&world, &mut metrics) {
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

    // Reverse BFS from all quiescent states proves every reachable state has a
    // verified recovery / rollback path back to Fresh or Installed (zero wedges).
    let mut recoverable = vec![false; states.len()];
    let mut rev_queue = VecDeque::new();
    for (idx, state) in states.iter().enumerate() {
        if state.is_quiescent() {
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
            "unrecoverable wedged provisioning state reached: {state:#?}"
        );
    }

    assert_eq!(states.len(), 306);
    assert_eq!(transition_count, 792);
    assert!(metrics.remove_dir_lock_recoveries > 0);
    assert!(metrics.interrupted_cleanup_recoveries > 0);
    assert!(metrics.rollback_after_cleaning_rejected > 0);
    assert!(metrics.rollback_after_removing_rejected > 0);
    assert!(metrics.shutdown_pin_updates_preserved > 0);
    assert!(metrics.power_loss_unowned_empty_dir > 0);
    assert!(metrics.unavailable_enrollments > 0);
    assert!(metrics.failed_purge_checks > 0);
    assert!(metrics.retained_without_user > 0);

    eprintln!(
        "provision BFS: {} states, {} transitions | lock_recoveries={} interrupted_cleanups={} \
         rollback_blocked(removing={}, cleaning={}) shutdown_pin_preserved={} \
         irreducible_power_loss_windows={}",
        states.len(),
        transition_count,
        metrics.remove_dir_lock_recoveries,
        metrics.interrupted_cleanup_recoveries,
        metrics.rollback_after_removing_rejected,
        metrics.rollback_after_cleaning_rejected,
        metrics.shutdown_pin_updates_preserved,
        metrics.power_loss_unowned_empty_dir,
    );
}

#[test]
fn rollback_fails_closed_when_running_service_was_not_restored() {
    let journal = Journal {
        id: TX1.into(),
        stage: Stage::Prepared,
        owner: SID.into(),
        running: true,
        previous: Some(release_backup(Release::V1)),
    };
    let mut world = World {
        fs: Fs::installed(Release::V1, Pin::None),
        scm: Scm::Absent,
        session: Session::Idle,
        cleaning_committed: false,
    };
    world.fs.primary = Some(serde_json::to_string(&journal).unwrap());
    let mut metrics = Metrics::default();
    let outcomes = run_action(
        &world,
        TxId::One,
        Action::Rollback,
        Release::V1,
        false,
        &mut metrics,
    );
    assert!(outcomes.iter().all(|o| !o.ok));
    assert!(outcomes.iter().all(|o| o.world.fs.primary.is_some()));
}

#[test]
fn publish_rejects_installation_drift_during_maintenance() {
    let journal = Journal {
        id: TX1.into(),
        stage: Stage::Prepared,
        owner: SID.into(),
        running: false,
        previous: Some(release_backup(Release::V1)),
    };
    let mut world = World {
        fs: Fs::installed(Release::V2, Pin::None),
        scm: Scm::Stopped { recovery: false },
        session: Session::Idle,
        cleaning_committed: false,
    };
    world.fs.primary = Some(serde_json::to_string(&journal).unwrap());
    let mut metrics = Metrics::default();
    let outcomes = run_action(
        &world,
        TxId::One,
        Action::Provision,
        Release::V2,
        false,
        &mut metrics,
    );
    assert!(outcomes.iter().all(|o| !o.ok));
    assert_eq!(outcomes[0].world.fs.primary, world.fs.primary);
}

fn collect_effects(step: &Step, out: &mut Vec<Effect>) {
    match step {
        Step::Done | Step::Query(_) => {}
        Step::Apply { effect, next, .. } => {
            out.push(effect.clone());
            collect_effects(next, out);
        }
    }
}

#[test]
fn machine_preparation_guards_are_individually_enforced() {
    assert_eq!(Leaf::Primary.filename(), "provision-v1.json");
    assert_eq!(Leaf::Handoff.filename(), "handoff-v1.json");

    assert!(machine::after_interactive(TX1.into(), "", false, SID.into()).is_ok());
    assert!(machine::after_interactive(TX1.into(), SID, false, SID.into()).is_ok());
    assert!(
        machine::after_interactive(TX1.into(), "S-1-5-21-1-2-3-1002", false, SID.into()).is_err()
    );

    let only_primary = ExistingJournals {
        primary: true,
        handoff: false,
    };
    let only_handoff = ExistingJournals {
        primary: false,
        handoff: true,
    };
    assert!(
        machine::after_existing_journals(
            TX1.into(),
            machine::PrepareExistingKind::Maintain,
            ServiceSnapshot::Stopped,
            only_primary,
        )
        .is_err()
    );
    assert!(
        machine::after_existing_journals(
            TX1.into(),
            machine::PrepareExistingKind::Maintain,
            ServiceSnapshot::Stopped,
            only_handoff,
        )
        .is_ok()
    );
    assert!(
        machine::after_existing_journals(
            TX1.into(),
            machine::PrepareExistingKind::Handoff,
            ServiceSnapshot::Stopped,
            only_handoff,
        )
        .is_err()
    );
    assert!(
        machine::after_existing_journals(
            TX1.into(),
            machine::PrepareExistingKind::Uninstall { purge: false },
            ServiceSnapshot::Stopped,
            only_handoff,
        )
        .is_err()
    );

    let base = release_backup(Release::V1);
    for (kind, expect_create, expect_verify_user) in [
        (machine::PrepareExistingKind::Maintain, true, false),
        (machine::PrepareExistingKind::Handoff, false, false),
        (
            machine::PrepareExistingKind::Uninstall { purge: false },
            false,
            false,
        ),
        (
            machine::PrepareExistingKind::Uninstall { purge: true },
            false,
            true,
        ),
    ] {
        let step = machine::AfterCapture::PrepareExisting {
            id: TX1.into(),
            kind,
            service: ServiceSnapshot::Running,
        }
        .resume(base.clone())
        .unwrap();
        let mut effects = Vec::new();
        collect_effects(&step, &mut effects);
        if expect_verify_user {
            assert!(matches!(
                &effects[..],
                [
                    Effect::CheckExisting { .. },
                    Effect::VerifyUninstallUser { .. },
                    Effect::SaveJournal { .. },
                    Effect::StopService
                ]
            ));
        }
        assert_eq!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::CreateDirs { fresh: false, .. })),
            expect_create
        );
        assert_eq!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::VerifyUninstallUser { .. })),
            expect_verify_user
        );
    }
}

#[test]
fn machine_publish_and_verify_guards_are_individually_enforced() {
    let base = release_backup(Release::V1);
    let maint_journal = Journal {
        id: TX1.into(),
        stage: Stage::Prepared,
        owner: SID.into(),
        running: false,
        previous: Some(base.clone()),
    };
    let mut wrong_policy = base.clone();
    wrong_policy.policy = Some(release_policy_json(Release::V2));
    assert!(
        machine::AfterCapture::RefreshPin {
            journal: maint_journal.clone(),
        }
        .resume(wrong_policy)
        .is_err()
    );
    let mut wrong_install = base.clone();
    wrong_install.installation = release_install_json(Release::V2);
    assert!(
        machine::AfterCapture::RefreshPin {
            journal: maint_journal.clone(),
        }
        .resume(wrong_install)
        .is_err()
    );
    let mut wrong_owner_inst = release_install(Release::V1);
    wrong_owner_inst.owner_sid = "S-1-5-21-1-2-3-1002".into();
    let mut wrong_owner = base.clone();
    wrong_owner.installation = serde_json::to_string(&wrong_owner_inst).unwrap();
    assert!(
        machine::AfterCapture::RefreshPin {
            journal: maint_journal,
        }
        .resume(wrong_owner)
        .is_err()
    );

    let pub_journal = Journal {
        id: TX1.into(),
        stage: Stage::Published,
        owner: SID.into(),
        running: false,
        previous: None,
    };
    let mut bad_policy = base.clone();
    bad_policy.policy = Some(release_policy_json(Release::V2));
    assert!(
        machine::AfterRelease::VerifyReady {
            journal: pub_journal.clone(),
            current: bad_policy,
        }
        .resume(base.clone())
        .is_err()
    );
    let mut leftover_pin = base.clone();
    leftover_pin.pin = pin_json(Pin::A);
    assert!(
        machine::AfterRelease::VerifyReady {
            journal: pub_journal.clone(),
            current: leftover_pin,
        }
        .resume(base.clone())
        .is_err()
    );
    let mut bad_install = base.clone();
    bad_install.installation = release_install_json(Release::V2);
    assert!(
        machine::AfterRelease::VerifyReady {
            journal: pub_journal,
            current: bad_install,
        }
        .resume(base)
        .is_err()
    );
}
