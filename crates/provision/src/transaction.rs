//! Imperative shell executing `machine::Step` against the filesystem and SCM.

use crate::{
    Action, Result,
    layout::{Layout, present, remove_dir, unlink},
    machine::{
        self, Backup, Effect, ExistingJournals, INSTALL, Installation, JOURNAL, Journal, Leaf, PIN,
        POLICY, Query, ServiceAccessKind, ServiceSnapshot, Step,
    },
};
use mihomo_config::write_atomic;
use mihomo_contract::update::Sha256Digest;
use mihomo_platform::{
    paths::{self, ProtectedDirectory},
    pipe, scm,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
};
use windows_service::service::{Service, ServiceAccess, ServiceState};

const LOCK: &str = include_str!("../../../installer/artifacts.lock.json");

fn configure_recovery(service: &Service) -> Result<()> {
    // MSI's native failure actions table is unreliable (WIX1149).
    service.update_failure_actions(scm::recovery())?;
    let actual = service.get_failure_actions()?;
    let expected = scm::recovery();
    if actual.actions != expected.actions || actual.reset_period != expected.reset_period {
        return Err("service recovery mismatch".into());
    }
    Ok(())
}

// Only the build lock contains the rule seeds. Keep the ownership record
// readable by earlier installers during upgrade handoff and rollback.
#[derive(Deserialize)]
struct Artifact {
    sha256: Sha256Digest,
}

#[derive(Deserialize)]
struct ArtifactLock {
    core: Artifact,
    country: Artifact,
    rules: BTreeMap<String, Artifact>,
}

impl ArtifactLock {
    fn bundled() -> Result<Self> {
        Ok(serde_json::from_str(LOCK)?)
    }

    fn installation(&self, owner_sid: String) -> Installation {
        Installation {
            product: "Clearway/v1".into(),
            owner_sid,
            core: self.core.sha256,
            country: self.country.sha256,
        }
    }

    fn release_backup(&self, layout: &Layout, owner_sid: String) -> Result<Backup> {
        let install = self.installation(owner_sid);
        Ok(Backup {
            installation: serde_json::to_string(&install)?,
            policy: Some(serde_json::to_string(&install.policy(layout))?),
            pin: None,
        })
    }

    fn verify(&self, layout: &Layout) -> Result<()> {
        let core = ProtectedDirectory::pin(&layout.core())?;
        let _binary = core.verify_binary(self.core.sha256)?;
        let assets = ProtectedDirectory::pin(&layout.data.join("assets"))?;
        let _country = assets.verify_file("Country.mmdb", self.country.sha256)?;
        let rules = ProtectedDirectory::pin(&layout.rules())?;
        for (name, rule) in &self.rules {
            rules.verify_file(name, rule.sha256)?;
        }
        Ok(())
    }
}

impl Installation {
    fn policy(&self, layout: &Layout) -> serde_json::Value {
        json!({
            "owner_sid": self.owner_sid,
            "install_dir": layout.core(),
            "assets_dir": layout.data.join("assets"),
            "runtime_dir": layout.data.join("runtime"),
            "inbox_dir": layout.data.join("inbox"),
            "pinned_core_sha256": self.core,
            "pinned_country_sha256": self.country,
            "allow_firewall": true,
            "allow_uwp_loopback": true
        })
    }
}

fn read(dir: &ProtectedDirectory, name: &str, limit: u64) -> Result<Option<String>> {
    let file = match dir.open_file(name) {
        Err(mihomo_platform::Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        other => other?,
    };
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err("oversize installation state".into());
    }
    Ok(Some(text))
}

fn capture_backup(layout: &Layout) -> Result<Backup> {
    paths::verify_managed(&layout.private(), None)?;
    let dir = ProtectedDirectory::pin(&layout.private())?;
    Ok(Backup {
        installation: read(&dir, INSTALL, 4096)?.ok_or("missing ownership record")?,
        policy: read(&dir, POLICY, 16384)?,
        pin: read(&dir, PIN, 256)?,
    })
}

fn write_private_file(layout: &Layout, name: &str, contents: Option<&str>) -> Result<()> {
    let dir = ProtectedDirectory::pin(&layout.private())?;
    if let Some(text) = contents {
        write_atomic(&dir.path().join(name), text.as_bytes())?;
    } else {
        unlink(&dir, name)?;
    }
    Ok(())
}

fn save_journal(layout: &Layout, journal: &Journal) -> Result<()> {
    let leaf = journal.stage.leaf().filename();
    write_atomic(&layout.data.join(leaf), &serde_json::to_vec(journal)?)?;
    Ok(())
}

fn service_access(kind: ServiceAccessKind) -> ServiceAccess {
    match kind {
        ServiceAccessKind::Query => ServiceAccess::empty(),
        ServiceAccessKind::Stop => ServiceAccess::STOP,
        ServiceAccessKind::ConfigureAndStart => ServiceAccess::CHANGE_CONFIG | ServiceAccess::START,
    }
}

fn service_snapshot(service: Option<&Service>) -> Result<ServiceSnapshot> {
    let Some(service) = service else {
        return Ok(ServiceSnapshot::Absent);
    };
    Ok(match service.query_status()?.current_state {
        ServiceState::Stopped => ServiceSnapshot::Stopped,
        ServiceState::StartPending => ServiceSnapshot::Starting,
        ServiceState::Running => ServiceSnapshot::Running,
        ServiceState::StopPending
        | ServiceState::ContinuePending
        | ServiceState::PausePending
        | ServiceState::Paused => ServiceSnapshot::Other,
    })
}

struct Shell<'a> {
    layout: &'a Layout,
    service: Option<Service>,
    root: Option<ProtectedDirectory>,
}

impl<'a> Shell<'a> {
    const fn new(layout: &'a Layout) -> Self {
        Self {
            layout,
            service: None,
            root: None,
        }
    }

    fn execute(&mut self, mut step: Step) -> Result<()> {
        loop {
            match step {
                Step::Done => return Ok(()),
                Step::Query(query) => step = self.query(query)?,
                Step::Apply {
                    effect,
                    on_error,
                    next,
                } => match self.apply(&effect) {
                    Ok(()) => step = *next,
                    Err(error) => {
                        if let Some(cleanup) = on_error.cleanup_step() {
                            self.apply(&cleanup)?;
                        }
                        return Err(error);
                    }
                },
            }
        }
    }

    fn query(&mut self, query: Query) -> Result<Step> {
        match query {
            Query::Service { access, next } => {
                self.service = self.layout.service(service_access(access))?;
                let snapshot = service_snapshot(self.service.as_ref())?;
                next.resume(snapshot)
            }
            Query::Interactive {
                id,
                expected,
                service_present,
            } => {
                let owner = pipe::interactive_user_sid(
                    (!expected.is_empty()).then_some(expected.as_str()),
                )?;
                machine::after_interactive(id, &expected, service_present, owner)
            }
            Query::DataPresent { next } => {
                let exists = present(&self.layout.data)?;
                Ok(next.resume(exists))
            }
            Query::ExistingJournals { id, kind, service } => {
                paths::verify_managed(&self.layout.data, None)?;
                let journals = ExistingJournals {
                    primary: present(&self.layout.data.join(Leaf::Primary.filename()))?,
                    handoff: present(&self.layout.data.join(Leaf::Handoff.filename()))?,
                };
                machine::after_existing_journals(id, kind, service, journals)
            }
            Query::ReadJournal { leaf, next } => {
                paths::verify_managed(&self.layout.data, None)?;
                let root = ProtectedDirectory::pin(&self.layout.data)?;
                let text = read(&root, leaf.filename(), 128 * 1024)?;
                self.root = Some(root);
                next.resume(text)
            }
            Query::CaptureBackup { next } => {
                let backup = capture_backup(self.layout)?;
                next.resume(backup)
            }
            Query::ReleaseBackup { owner, next } => {
                let expected = ArtifactLock::bundled()?.release_backup(self.layout, owner)?;
                next.resume(expected)
            }
        }
    }

    fn apply(&mut self, effect: &Effect) -> Result<()> {
        match effect {
            Effect::RequireFresh { service_present } => self.layout.require_fresh(*service_present),
            Effect::CreateDataRoot => Ok(paths::create_managed(&self.layout.data, None)?),
            Effect::CheckExisting { owner } => self.layout.check_existing(owner),
            Effect::CheckLayout { owner } => self.layout.check(owner),
            Effect::CheckInterruptedCleanup { owner } => {
                for entry in fs::read_dir(&self.layout.data)? {
                    let name = entry?.file_name();
                    if name != JOURNAL
                        && !matches!(
                            name.to_str(),
                            Some("inbox" | "private" | "runtime" | "assets")
                        )
                    {
                        return Err("unexpected installation data".into());
                    }
                }
                self.layout.check_reusable_app()?;
                self.layout.check_existing(owner)
            }
            Effect::VerifyUninstallUser { owner } => Ok(pipe::verify_uninstall_user(owner)?),
            Effect::VerifyArtifacts => ArtifactLock::bundled()?.verify(self.layout),
            Effect::VerifyPrivate => Ok(paths::verify_managed(&self.layout.private(), None)?),
            Effect::SaveJournal { journal } => save_journal(self.layout, journal),
            Effect::ReverifyAndSaveJournal { journal } => {
                let _root = ProtectedDirectory::pin(&self.layout.data)?;
                paths::verify_managed(&self.layout.data, None)?;
                save_journal(self.layout, journal)
            }
            Effect::StopService => {
                let service = self.service.as_ref().ok_or("missing service")?;
                Ok(scm::stop_and_wait(service)?)
            }
            Effect::CreateDirs { owner, fresh } => self.layout.create(owner, *fresh),
            Effect::WritePrivate { name, contents } => {
                write_private_file(self.layout, name, contents.as_deref())
            }
            Effect::ConfigureRecovery => {
                let service = self.service.as_ref().ok_or("missing service")?;
                configure_recovery(service)
            }
            Effect::StartService => {
                let service = self.service.as_ref().ok_or("missing service")?;
                Ok(service.start::<&str>(&[])?)
            }
            Effect::RemoveEmptyRules => self.layout.remove_empty_rules(),
            Effect::CleanupInteractiveUser { owner, purge } => Ok(pipe::cleanup_interactive_user(
                owner,
                &self.layout.app.join("mihomo-app.exe"),
                *purge,
            )?),
            Effect::RemoveFirewall => {
                mihomo_platform::firewall::Firewall::remove_packaged()?;
                Ok(())
            }
            Effect::CleanLayout { owner } => self.layout.clean(owner),
            Effect::VerifyOnlyPrimaryJournalRemains => {
                for entry in fs::read_dir(&self.layout.data)? {
                    if entry?.file_name() != JOURNAL {
                        return Err("unexpected installation data retained".into());
                    }
                }
                Ok(())
            }
            Effect::UnlinkJournal { leaf } => {
                if let Some(root) = self.root.take() {
                    unlink(&root, leaf.filename())
                } else {
                    let root = ProtectedDirectory::pin(&self.layout.data)?;
                    unlink(&root, leaf.filename())
                }
            }
            Effect::RemoveDataRoot => {
                self.root.take();
                Ok(remove_dir(&self.layout.data)?)
            }
        }
    }
}

pub(super) fn run(layout: &Layout, id: &str, action: Action<'_>) -> Result<()> {
    let step = machine::begin(id, action)?;
    Shell::new(layout).execute(step)
}

#[cfg(test)]
use crate::machine::Stage;

#[cfg(test)]
impl Backup {
    fn restore(&self, path: &std::path::Path) -> Result<()> {
        for (name, contents) in self.restore_files() {
            let file = path.join(name);
            if let Some(text) = contents {
                write_atomic(&file, text.as_bytes())?;
            } else if present(&file)? {
                fs::remove_file(file)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
