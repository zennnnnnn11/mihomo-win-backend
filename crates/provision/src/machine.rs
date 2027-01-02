//! Pure, synchronous MSI provisioning transaction state machine.
//!
//! Every transition, journal validation, rollback guard, and recovery decision
//! lives here without I/O or Win32 calls. `transaction.rs` executes each
//! returned `Step` against the filesystem and SCM; `model.rs` exhaustively
//! explores the exact same `Step` transitions across crash boundaries.

use crate::{Action, Result};
use mihomo_contract::update::Sha256Digest;
use mihomo_platform::pipe::validate_user_sid;
use serde::{Deserialize, Serialize};

pub(super) const HANDOFF: &str = "handoff-v1.json";
pub(super) const JOURNAL: &str = "provision-v1.json";
pub(super) const INSTALL: &str = "installation.json";
pub(super) const POLICY: &str = "policy.json";
pub(super) const PIN: &str = "core-pin.json";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Installation {
    pub(super) product: String,
    pub(super) owner_sid: String,
    pub(super) core: Sha256Digest,
    pub(super) country: Sha256Digest,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Backup {
    pub(super) installation: String,
    pub(super) policy: Option<String>,
    pub(super) pin: Option<String>,
}

impl Backup {
    pub(super) fn validate(&self) -> Result<Installation> {
        let installed: Installation = serde_json::from_str(&self.installation)?;
        validate_user_sid(&installed.owner_sid)?;
        if installed.product != "Meridian/v1" {
            return Err("unrecognized installation".into());
        }
        // Policy is rollback data. Only the protected installation record
        // identifies the product and its enrolled user.
        if let Some(pin) = &self.pin {
            serde_json::from_str::<Sha256Digest>(pin)?;
        }
        Ok(installed)
    }

    pub(super) fn restore_files(&self) -> [(&'static str, Option<&str>); 3] {
        [
            (INSTALL, Some(self.installation.as_str())),
            (PIN, self.pin.as_deref()),
            (POLICY, self.policy.as_deref()),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Stage {
    Handoff,
    Prepared,
    Publishing,
    Published,
    Ready,
    Uninstall { purge: bool },
    Removing { purge: bool },
    Cleaning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Leaf {
    Primary,
    Handoff,
}

impl Leaf {
    pub(super) const fn filename(self) -> &'static str {
        match self {
            Self::Primary => JOURNAL,
            Self::Handoff => HANDOFF,
        }
    }
}

impl Stage {
    pub(super) const fn leaf(self) -> Leaf {
        match self {
            Self::Handoff => Leaf::Handoff,
            Self::Prepared
            | Self::Publishing
            | Self::Published
            | Self::Ready
            | Self::Uninstall { .. }
            | Self::Removing { .. }
            | Self::Cleaning => Leaf::Primary,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    pub(super) id: String,
    pub(super) stage: Stage,
    pub(super) owner: String,
    pub(super) running: bool,
    pub(super) previous: Option<Backup>,
}

impl Journal {
    pub(super) fn decode(text: &str, id: Option<&str>) -> Result<Self> {
        let journal: Self = serde_json::from_str(text)?;
        validate_user_sid(&journal.owner)?;
        let expected = match id {
            Some(id) => journal.id == id,
            None => journal.stage == Stage::Cleaning,
        };
        if !expected
            || !crate::valid_id(&journal.id)
            || match &journal.previous {
                Some(old) => old.validate()?.owner_sid != journal.owner,
                None => {
                    journal.running
                        || matches!(
                            journal.stage,
                            Stage::Handoff
                                | Stage::Uninstall { .. }
                                | Stage::Removing { .. }
                                | Stage::Cleaning
                        )
                }
            }
        {
            return Err("transaction identity mismatch".into());
        }
        Ok(journal)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ServiceAccessKind {
    Query,
    Stop,
    ConfigureAndStart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ServiceSnapshot {
    Absent,
    Stopped,
    Starting,
    Running,
    Other,
}

impl ServiceSnapshot {
    const fn is_present(self) -> bool {
        match self {
            Self::Absent => false,
            Self::Stopped | Self::Starting | Self::Running | Self::Other => true,
        }
    }

    const fn is_running_or_starting(self) -> bool {
        match self {
            Self::Running | Self::Starting => true,
            Self::Absent | Self::Stopped | Self::Other => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrepareExistingKind {
    Maintain,
    Handoff,
    Uninstall { purge: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResumeOp {
    Provision,
    VerifyReady,
    Commit,
    Rollback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ExistingJournals {
    pub(super) primary: bool,
    pub(super) handoff: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Query {
    Service {
        access: ServiceAccessKind,
        next: AfterService,
    },
    Interactive {
        id: String,
        expected: String,
        service_present: bool,
    },
    DataPresent {
        next: AfterDataPresent,
    },
    ExistingJournals {
        id: String,
        kind: PrepareExistingKind,
        service: ServiceSnapshot,
    },
    ReadJournal {
        leaf: Leaf,
        next: AfterReadJournal,
    },
    CaptureBackup {
        next: AfterCapture,
    },
    ReleaseBackup {
        owner: String,
        next: AfterRelease,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AfterService {
    Install {
        id: String,
        expected: String,
    },
    PrepareExisting {
        id: String,
        kind: PrepareExistingKind,
    },
    Publish {
        journal: Journal,
    },
    VerifyReady {
        journal: Journal,
    },
    CommitUninstall {
        journal: Journal,
        purge: bool,
    },
    RollbackExisting {
        journal: Journal,
        leaf: Leaf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AfterDataPresent {
    Install { id: String, owner: String },
    Rollback { id: String, leaf: Leaf },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AfterReadJournal {
    InterruptedCleanup {
        install_id: String,
        install_owner: String,
    },
    Resume {
        id: String,
        leaf: Leaf,
        op: ResumeOp,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AfterCapture {
    PrepareExisting {
        id: String,
        kind: PrepareExistingKind,
        service: ServiceSnapshot,
    },
    RefreshPin {
        journal: Journal,
    },
    VerifyReady {
        journal: Journal,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AfterRelease {
    Publish { journal: Journal },
    VerifyReady { journal: Journal, current: Backup },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Effect {
    RequireFresh {
        service_present: bool,
    },
    CreateDataRoot,
    CheckExisting {
        owner: String,
    },
    CheckLayout {
        owner: String,
    },
    CheckInterruptedCleanup {
        owner: String,
    },
    VerifyUninstallUser {
        owner: String,
    },
    VerifyArtifacts,
    VerifyPrivate,
    SaveJournal {
        journal: Journal,
    },
    ReverifyAndSaveJournal {
        journal: Journal,
    },
    StopService,
    CreateDirs {
        owner: String,
        fresh: bool,
    },
    WritePrivate {
        name: &'static str,
        contents: Option<String>,
    },
    ConfigureRecovery,
    StartService,
    RemoveEmptyRules,
    CleanupInteractiveUser {
        owner: String,
        purge: bool,
    },
    RemoveFirewall,
    CleanLayout {
        owner: String,
    },
    VerifyOnlyPrimaryJournalRemains,
    UnlinkJournal {
        leaf: Leaf,
    },
    RemoveDataRoot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OnError {
    Fail,
    RemoveDataRoot,
    RestoreJournal(Journal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Done,
    Query(Query),
    Apply {
        effect: Effect,
        on_error: OnError,
        next: Box<Self>,
    },
}

impl Step {
    fn apply(effect: Effect, next: Self) -> Self {
        Self::Apply {
            effect,
            on_error: OnError::Fail,
            next: Box::new(next),
        }
    }

    fn apply_with_error(effect: Effect, on_error: OnError, next: Self) -> Self {
        Self::Apply {
            effect,
            on_error,
            next: Box::new(next),
        }
    }

    fn sequence<const N: usize>(effects: [Effect; N], tail: Self) -> Self {
        effects
            .into_iter()
            .rev()
            .fold(tail, |next, effect| Self::apply(effect, next))
    }
}

pub(super) fn begin(id: &str, action: Action<'_>) -> Result<Step> {
    if !crate::valid_id(id) {
        return Err("invalid transaction ID".into());
    }
    match action {
        Action::Install(expected) => Ok(Step::Query(Query::Service {
            access: ServiceAccessKind::Stop,
            next: AfterService::Install {
                id: id.to_owned(),
                expected: expected.to_owned(),
            },
        })),
        Action::Maintain => Ok(prepare_existing_start(id, PrepareExistingKind::Maintain)),
        Action::Handoff => Ok(prepare_existing_start(id, PrepareExistingKind::Handoff)),
        Action::Uninstall { purge } => Ok(prepare_existing_start(
            id,
            PrepareExistingKind::Uninstall { purge },
        )),
        Action::Provision => Ok(resume_start(id, Leaf::Primary, ResumeOp::Provision)),
        Action::VerifyReady => Ok(resume_start(id, Leaf::Primary, ResumeOp::VerifyReady)),
        Action::Commit => Ok(resume_start(id, Leaf::Primary, ResumeOp::Commit)),
        Action::Rollback => Ok(resume_start(id, Leaf::Primary, ResumeOp::Rollback)),
        Action::UndoHandoff => Ok(resume_start(id, Leaf::Handoff, ResumeOp::Rollback)),
        Action::FinishHandoff => Ok(resume_start(id, Leaf::Handoff, ResumeOp::Commit)),
    }
}

fn prepare_existing_start(id: &str, kind: PrepareExistingKind) -> Step {
    Step::Query(Query::Service {
        access: ServiceAccessKind::Stop,
        next: AfterService::PrepareExisting {
            id: id.to_owned(),
            kind,
        },
    })
}

fn resume_start(id: &str, leaf: Leaf, op: ResumeOp) -> Step {
    match op {
        ResumeOp::Rollback => Step::Query(Query::DataPresent {
            next: AfterDataPresent::Rollback {
                id: id.to_owned(),
                leaf,
            },
        }),
        ResumeOp::Provision | ResumeOp::VerifyReady | ResumeOp::Commit => {
            Step::Query(Query::ReadJournal {
                leaf,
                next: AfterReadJournal::Resume {
                    id: id.to_owned(),
                    leaf,
                    op,
                },
            })
        }
    }
}

impl AfterService {
    pub(super) fn resume(self, service: ServiceSnapshot) -> Result<Step> {
        match self {
            Self::Install { id, expected } => Ok(Step::Query(Query::Interactive {
                id,
                expected,
                service_present: service.is_present(),
            })),
            Self::PrepareExisting { id, kind } => {
                Ok(Step::Query(Query::ExistingJournals { id, kind, service }))
            }
            Self::Publish { journal } => match service {
                ServiceSnapshot::Absent => Err("missing service".into()),
                ServiceSnapshot::Stopped => {
                    let next = if journal.previous.is_some() {
                        Step::Query(Query::CaptureBackup {
                            next: AfterCapture::RefreshPin { journal },
                        })
                    } else {
                        let owner = journal.owner.clone();
                        Step::Query(Query::ReleaseBackup {
                            owner,
                            next: AfterRelease::Publish { journal },
                        })
                    };
                    Ok(Step::apply(Effect::VerifyArtifacts, next))
                }
                ServiceSnapshot::Starting | ServiceSnapshot::Running | ServiceSnapshot::Other => {
                    Err("service must be stopped before publication".into())
                }
            },
            Self::VerifyReady { mut journal } => match service {
                ServiceSnapshot::Absent => Err("missing service".into()),
                ServiceSnapshot::Running => {
                    journal.stage = Stage::Ready;
                    Ok(Step::apply(Effect::SaveJournal { journal }, Step::Done))
                }
                ServiceSnapshot::Stopped | ServiceSnapshot::Starting | ServiceSnapshot::Other => {
                    Err("service not ready".into())
                }
            },
            Self::CommitUninstall { mut journal, purge } => match service {
                ServiceSnapshot::Absent => {
                    let owner = journal.owner.clone();
                    journal.stage = Stage::Removing { purge };
                    let removing = journal.clone();
                    journal.stage = Stage::Cleaning;
                    let cleaning = journal.clone();
                    Ok(Step::sequence(
                        [
                            Effect::CheckExisting {
                                owner: owner.clone(),
                            },
                            Effect::SaveJournal { journal: removing },
                            Effect::CleanupInteractiveUser { owner, purge },
                            Effect::RemoveFirewall,
                            Effect::SaveJournal { journal: cleaning },
                        ],
                        finish_cleanup(journal, Step::Done),
                    ))
                }
                ServiceSnapshot::Stopped
                | ServiceSnapshot::Starting
                | ServiceSnapshot::Running
                | ServiceSnapshot::Other => Err("MSI has not removed service".into()),
            },
            Self::RollbackExisting { journal, leaf } => {
                let unlink = Step::apply(Effect::UnlinkJournal { leaf }, Step::Done);
                match service {
                    ServiceSnapshot::Absent => {
                        if journal.running {
                            Err("service not restored".into())
                        } else {
                            Ok(unlink)
                        }
                    }
                    ServiceSnapshot::Stopped => {
                        if journal.running {
                            Ok(Step::sequence(
                                [Effect::ConfigureRecovery, Effect::StartService],
                                unlink,
                            ))
                        } else {
                            Ok(Step::apply(Effect::ConfigureRecovery, unlink))
                        }
                    }
                    ServiceSnapshot::Starting
                    | ServiceSnapshot::Running
                    | ServiceSnapshot::Other => Ok(Step::apply(Effect::ConfigureRecovery, unlink)),
                }
            }
        }
    }
}

pub(super) fn after_interactive(
    id: String,
    expected: &str,
    service_present: bool,
    owner: String,
) -> Result<Step> {
    validate_user_sid(&owner)?;
    if !expected.is_empty() && owner != expected {
        return Err("interactive user changed".into());
    }
    if !service_present {
        return Ok(Step::Query(Query::DataPresent {
            next: AfterDataPresent::Install { id, owner },
        }));
    }
    Ok(continue_fresh_install(id, owner, true))
}

impl AfterDataPresent {
    pub(super) fn resume(self, present: bool) -> Step {
        match self {
            Self::Install { id, owner } => {
                if present {
                    Step::Query(Query::ReadJournal {
                        leaf: Leaf::Primary,
                        next: AfterReadJournal::InterruptedCleanup {
                            install_id: id,
                            install_owner: owner,
                        },
                    })
                } else {
                    continue_fresh_install(id, owner, false)
                }
            }
            Self::Rollback { id, leaf } => {
                if present {
                    Step::Query(Query::ReadJournal {
                        leaf,
                        next: AfterReadJournal::Resume {
                            id,
                            leaf,
                            op: ResumeOp::Rollback,
                        },
                    })
                } else {
                    Step::Done
                }
            }
        }
    }
}

pub(super) fn after_existing_journals(
    id: String,
    kind: PrepareExistingKind,
    service: ServiceSnapshot,
    journals: ExistingJournals,
) -> Result<Step> {
    let allow_handoff = match kind {
        PrepareExistingKind::Maintain => true,
        PrepareExistingKind::Handoff | PrepareExistingKind::Uninstall { .. } => false,
    };
    if journals.primary || (!allow_handoff && journals.handoff) {
        return Err("previous transaction requires recovery".into());
    }
    Ok(Step::Query(Query::CaptureBackup {
        next: AfterCapture::PrepareExisting { id, kind, service },
    }))
}

impl AfterReadJournal {
    pub(super) fn resume(self, text: Option<String>) -> Result<Step> {
        match self {
            Self::InterruptedCleanup {
                install_id,
                install_owner,
            } => {
                let text = text.ok_or("missing cleanup journal")?;
                let old = Journal::decode(&text, None)?;
                let old_owner = old.owner.clone();
                let next = continue_fresh_install(install_id, install_owner, false);
                Ok(Step::apply(
                    Effect::CheckInterruptedCleanup { owner: old_owner },
                    finish_cleanup(old, next),
                ))
            }
            Self::Resume { id, leaf, op } => {
                let Some(text) = text else {
                    return match op {
                        ResumeOp::Rollback => Ok(Step::Done),
                        ResumeOp::Provision | ResumeOp::VerifyReady | ResumeOp::Commit => {
                            Err("missing transaction".into())
                        }
                    };
                };
                let journal = Journal::decode(&text, Some(&id))?;
                if journal.stage.leaf() != leaf {
                    return Err("unexpected handoff state".into());
                }
                dispatch_resume(journal, leaf, op)
            }
        }
    }
}

impl AfterCapture {
    pub(super) fn resume(self, backup: Backup) -> Result<Step> {
        match self {
            Self::PrepareExisting { id, kind, service } => {
                let installed = backup.validate()?;
                let owner = installed.owner_sid;
                let stage = match kind {
                    PrepareExistingKind::Maintain => Stage::Prepared,
                    PrepareExistingKind::Handoff => Stage::Handoff,
                    PrepareExistingKind::Uninstall { purge } => Stage::Uninstall { purge },
                };
                let journal = Journal {
                    id,
                    stage,
                    owner: owner.clone(),
                    running: service.is_running_or_starting(),
                    previous: Some(backup),
                };
                let mut step = Step::Done;
                if stage == Stage::Prepared {
                    step = Step::apply(
                        Effect::CreateDirs {
                            owner: owner.clone(),
                            fresh: false,
                        },
                        step,
                    );
                }
                if service.is_present() {
                    step = Step::apply(Effect::StopService, step);
                }
                step = Step::apply(Effect::SaveJournal { journal }, step);
                if stage == (Stage::Uninstall { purge: true }) {
                    step = Step::apply(
                        Effect::VerifyUninstallUser {
                            owner: owner.clone(),
                        },
                        step,
                    );
                }
                Ok(Step::apply(Effect::CheckExisting { owner }, step))
            }
            Self::RefreshPin { mut journal } => {
                let old = journal.previous.as_mut().ok_or("missing backup")?;
                if backup.validate()?.owner_sid != journal.owner
                    || old.installation != backup.installation
                    || old.policy != backup.policy
                {
                    return Err("installation changed during maintenance".into());
                }
                // The service may have completed a pin update during shutdown.
                old.pin = backup.pin;
                let owner = journal.owner.clone();
                Ok(Step::Query(Query::ReleaseBackup {
                    owner,
                    next: AfterRelease::Publish { journal },
                }))
            }
            Self::VerifyReady { journal } => {
                let owner = journal.owner.clone();
                Ok(Step::Query(Query::ReleaseBackup {
                    owner,
                    next: AfterRelease::VerifyReady {
                        journal,
                        current: backup,
                    },
                }))
            }
        }
    }
}

impl AfterRelease {
    pub(super) fn resume(self, expected: Backup) -> Result<Step> {
        match self {
            Self::Publish { mut journal } => {
                journal.stage = Stage::Publishing;
                let publishing = journal.clone();
                journal.stage = Stage::Published;
                let published = journal;
                Ok(Step::sequence(
                    [
                        Effect::SaveJournal {
                            journal: publishing,
                        },
                        Effect::WritePrivate {
                            name: PIN,
                            contents: None,
                        },
                        Effect::WritePrivate {
                            name: INSTALL,
                            contents: Some(expected.installation),
                        },
                        Effect::WritePrivate {
                            name: POLICY,
                            contents: expected.policy,
                        },
                        Effect::ConfigureRecovery,
                        Effect::SaveJournal { journal: published },
                    ],
                    Step::Done,
                ))
            }
            Self::VerifyReady { journal, current } => {
                if current.policy != expected.policy
                    || current.pin.is_some()
                    || current.validate()? != expected.validate()?
                {
                    return Err("service not ready".into());
                }
                Ok(Step::Query(Query::Service {
                    access: ServiceAccessKind::Query,
                    next: AfterService::VerifyReady { journal },
                }))
            }
        }
    }
}

impl OnError {
    pub(super) fn cleanup_step(self) -> Option<Effect> {
        match self {
            Self::Fail => None,
            Self::RemoveDataRoot => Some(Effect::RemoveDataRoot),
            Self::RestoreJournal(journal) => Some(Effect::ReverifyAndSaveJournal { journal }),
        }
    }
}

fn continue_fresh_install(id: String, owner: String, service_present: bool) -> Step {
    let journal = Journal {
        id,
        stage: Stage::Prepared,
        owner: owner.clone(),
        running: false,
        previous: None,
    };
    Step::sequence(
        [
            Effect::RequireFresh { service_present },
            Effect::CreateDataRoot,
        ],
        Step::apply_with_error(
            Effect::SaveJournal { journal },
            OnError::RemoveDataRoot,
            Step::apply(Effect::CreateDirs { owner, fresh: true }, Step::Done),
        ),
    )
}

fn dispatch_resume(journal: Journal, leaf: Leaf, op: ResumeOp) -> Result<Step> {
    match (journal.stage, op) {
        (Stage::Prepared, ResumeOp::Provision) => {
            let owner = journal.owner.clone();
            Ok(Step::apply(
                Effect::CheckLayout { owner },
                Step::Query(Query::Service {
                    access: ServiceAccessKind::ConfigureAndStart,
                    next: AfterService::Publish { journal },
                }),
            ))
        }
        (Stage::Published, ResumeOp::VerifyReady) => {
            let owner = journal.owner.clone();
            Ok(Step::apply(
                Effect::CheckLayout { owner },
                Step::Query(Query::CaptureBackup {
                    next: AfterCapture::VerifyReady { journal },
                }),
            ))
        }
        (Stage::Ready | Stage::Handoff, ResumeOp::Commit) => {
            Ok(Step::apply(Effect::UnlinkJournal { leaf }, Step::Done))
        }
        (Stage::Cleaning, ResumeOp::Commit) => Ok(finish_cleanup(journal, Step::Done)),
        (Stage::Uninstall { purge } | Stage::Removing { purge }, ResumeOp::Commit) => {
            Ok(Step::Query(Query::Service {
                access: ServiceAccessKind::Query,
                next: AfterService::CommitUninstall { journal, purge },
            }))
        }
        (Stage::Removing { .. } | Stage::Cleaning, ResumeOp::Rollback) => {
            Err("cleanup already committed".into())
        }
        (
            Stage::Handoff
            | Stage::Prepared
            | Stage::Publishing
            | Stage::Published
            | Stage::Ready
            | Stage::Uninstall { .. },
            ResumeOp::Rollback,
        ) => rollback(journal, leaf),
        (
            Stage::Handoff
            | Stage::Publishing
            | Stage::Published
            | Stage::Ready
            | Stage::Uninstall { .. }
            | Stage::Removing { .. }
            | Stage::Cleaning,
            ResumeOp::Provision,
        )
        | (
            Stage::Handoff
            | Stage::Prepared
            | Stage::Publishing
            | Stage::Ready
            | Stage::Uninstall { .. }
            | Stage::Removing { .. }
            | Stage::Cleaning,
            ResumeOp::VerifyReady,
        )
        | (Stage::Prepared | Stage::Publishing | Stage::Published, ResumeOp::Commit) => {
            Err("unexpected provisioning sequence".into())
        }
    }
}

fn rollback(journal: Journal, leaf: Leaf) -> Result<Step> {
    let Some(previous) = journal.previous.clone() else {
        return Ok(finish_cleanup(journal, Step::Done));
    };
    let owner = journal.owner.clone();
    let stage = journal.stage;
    let mut step = Step::Query(Query::Service {
        access: ServiceAccessKind::ConfigureAndStart,
        next: AfterService::RollbackExisting { journal, leaf },
    });
    match stage {
        Stage::Prepared | Stage::Publishing | Stage::Published | Stage::Ready => {
            step = Step::apply(Effect::RemoveEmptyRules, step);
        }
        Stage::Handoff | Stage::Uninstall { .. } => {}
        Stage::Removing { .. } | Stage::Cleaning => {
            return Err("cleanup already committed".into());
        }
    }
    match stage {
        Stage::Publishing | Stage::Published | Stage::Ready => {
            let writes = previous
                .restore_files()
                .map(|(name, contents)| Effect::WritePrivate {
                    name,
                    contents: contents.map(str::to_owned),
                });
            step = Step::apply(Effect::VerifyPrivate, Step::sequence(writes, step));
        }
        Stage::Handoff | Stage::Prepared | Stage::Uninstall { .. } => {}
        Stage::Removing { .. } | Stage::Cleaning => {
            return Err("cleanup already committed".into());
        }
    }
    Ok(Step::apply(Effect::CheckExisting { owner }, step))
}

fn finish_cleanup(journal: Journal, on_done: Step) -> Step {
    let owner = journal.owner.clone();
    // A persistent directory lock must not turn a verified removal (whether
    // uninstall cleanup or fresh-install rollback) into an unowned empty
    // directory that a retry mistakes for already-clean or cannot adopt (W-035).
    Step::sequence(
        [
            Effect::CleanLayout { owner },
            Effect::VerifyOnlyPrimaryJournalRemains,
            Effect::UnlinkJournal {
                leaf: Leaf::Primary,
            },
        ],
        Step::apply_with_error(
            Effect::RemoveDataRoot,
            OnError::RestoreJournal(journal),
            on_done,
        ),
    )
}
