use crate::{
    Action, Result,
    layout::{Layout, present, remove_dir, unlink},
};
use mihomo_config::write_atomic;
use mihomo_contract::update::Sha256Digest;
use mihomo_platform::{
    paths::{self, ProtectedDirectory},
    pipe, scm,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::Path,
};
use windows_service::service::{Service, ServiceAccess, ServiceState};

const LOCK: &str = include_str!("../../../installer/artifacts.lock.json");
const HANDOFF: &str = "handoff-v1.json";
const JOURNAL: &str = "provision-v1.json";
const INSTALL: &str = "installation.json";
const POLICY: &str = "policy.json";
const PIN: &str = "core-pin.json";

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

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Installation {
    product: String,
    owner_sid: String,
    core: Sha256Digest,
    country: Sha256Digest,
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
            product: "Meridian/v1".into(),
            owner_sid,
            core: self.core.sha256,
            country: self.country.sha256,
        }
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

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Backup {
    installation: String,
    policy: Option<String>,
    pin: Option<String>,
}

impl Backup {
    fn capture(layout: &Layout) -> Result<Self> {
        paths::verify_managed(&layout.private(), None)?;
        let dir = ProtectedDirectory::pin(&layout.private())?;
        Ok(Self {
            installation: read(&dir, INSTALL, 4096)?.ok_or("missing ownership record")?,
            policy: read(&dir, POLICY, 16384)?,
            pin: read(&dir, PIN, 256)?,
        })
    }

    fn validate(&self) -> Result<Installation> {
        let installed: Installation = serde_json::from_str(&self.installation)?;
        pipe::validate_user_sid(&installed.owner_sid)?;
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

    fn restore(&self, path: &Path) -> Result<()> {
        for (name, contents) in [
            (INSTALL, Some(&self.installation)),
            (PIN, self.pin.as_ref()),
            (POLICY, self.policy.as_ref()),
        ] {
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

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    Handoff,
    Prepared,
    Publishing,
    Published,
    Ready,
    Uninstall { purge: bool },
    Removing { purge: bool },
    Cleaning,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    id: String,
    stage: Stage,
    owner: String,
    running: bool,
    previous: Option<Backup>,
}

impl Journal {
    fn save(&self, layout: &Layout) -> Result<()> {
        // RemoveExistingProducts has its own MSI session and rollback script.
        let leaf = if self.stage == Stage::Handoff {
            HANDOFF
        } else {
            JOURNAL
        };
        write_atomic(&layout.data.join(leaf), &serde_json::to_vec(self)?)?;
        Ok(())
    }

    pub(super) fn prepare(layout: &Layout, id: &str, action: Action<'_>) -> Result<()> {
        let service = layout.service(ServiceAccess::STOP)?;
        let (owner, previous, stage) = match action {
            Action::Install(expected) => {
                let owner = pipe::console_user_sid()?;
                if !expected.is_empty() && owner != expected {
                    return Err("console user changed".into());
                }
                if service.is_none() && present(&layout.data)? {
                    Self::finish_interrupted_cleanup(layout)?;
                }
                layout.require_fresh(service.is_some())?;
                paths::create_managed(&layout.data, None)?;
                (owner, None, Stage::Prepared)
            }
            Action::Handoff | Action::Maintain | Action::Uninstall { .. } => {
                paths::verify_managed(&layout.data, None)?;
                if present(&layout.data.join(JOURNAL))?
                    || (action != Action::Maintain && present(&layout.data.join(HANDOFF))?)
                {
                    return Err("previous transaction requires recovery".into());
                }
                let old = Backup::capture(layout)?;
                let installed = old.validate()?;
                layout.check_existing(&installed.owner_sid)?;
                let stage = if action == Action::Handoff {
                    Stage::Handoff
                } else if let Action::Uninstall { purge } = action {
                    if purge {
                        pipe::verify_uninstall_user(&installed.owner_sid)?;
                    }
                    Stage::Uninstall { purge }
                } else {
                    Stage::Prepared
                };
                (installed.owner_sid, Some(old), stage)
            }
            _ => return Err("expected preparation action".into()),
        };
        let running = match service
            .as_ref()
            .map(windows_service::service::Service::query_status)
            .transpose()?
        {
            Some(status) => matches!(
                status.current_state,
                ServiceState::Running | ServiceState::StartPending
            ),
            None => false,
        };
        let journal = Self {
            id: id.into(),
            owner,
            previous,
            running,
            stage,
        };
        if let Err(error) = journal.save(layout) {
            if journal.previous.is_none() {
                remove_dir(&layout.data)?;
            }
            return Err(error);
        }
        if let Some(service) = service {
            scm::stop_and_wait(&service)?;
        }
        if journal.stage == Stage::Prepared {
            layout.create(&journal.owner, journal.previous.is_none())?;
        }
        Ok(())
    }

    fn publish(&mut self, layout: &Layout) -> Result<()> {
        layout.check(&self.owner)?;
        let service = layout
            .service(ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)?
            .ok_or("missing service")?;
        if service.query_status()?.current_state != ServiceState::Stopped {
            return Err("service must be stopped before publication".into());
        }
        let artifacts = ArtifactLock::bundled()?;
        artifacts.verify(layout)?;
        let install = artifacts.installation(self.owner.clone());
        if let Some(old) = &mut self.previous {
            // The service may have completed a pin update during shutdown.
            let current = Backup::capture(layout)?;
            if current.validate()?.owner_sid != self.owner
                || old.installation != current.installation
                || old.policy != current.policy
            {
                return Err("installation changed during maintenance".into());
            }
            old.pin = current.pin;
        }
        self.stage = Stage::Publishing;
        self.save(layout)?;
        let dir = ProtectedDirectory::pin(&layout.private())?;
        unlink(&dir, PIN)?;
        write_atomic(&dir.path().join(INSTALL), &serde_json::to_vec(&install)?)?;
        write_atomic(
            &dir.path().join(POLICY),
            &serde_json::to_vec(&install.policy(layout))?,
        )?;
        configure_recovery(&service)?;
        self.stage = Stage::Published;
        self.save(layout)
    }

    pub(super) fn resume(layout: &Layout, id: &str, action: Action<'_>) -> Result<()> {
        let (leaf, action) = match action {
            Action::UndoHandoff => (HANDOFF, Action::Rollback),
            Action::FinishHandoff => (HANDOFF, Action::Commit),
            other => (JOURNAL, other),
        };
        if action == Action::Rollback && !present(&layout.data)? {
            return Ok(());
        }
        paths::verify_managed(&layout.data, None)?;
        let root = ProtectedDirectory::pin(&layout.data)?;
        let Some(text) = read(&root, leaf, 128 * 1024)? else {
            return if action == Action::Rollback {
                Ok(())
            } else {
                Err("missing transaction".into())
            };
        };
        let mut journal = Self::decode(&text, Some(id))?;
        if (leaf == HANDOFF) != (journal.stage == Stage::Handoff) {
            return Err("unexpected handoff state".into());
        }
        match (&journal.stage, action) {
            (Stage::Prepared, Action::Provision) => return journal.publish(layout),
            (Stage::Published, Action::VerifyReady) => {
                layout.check(&journal.owner)?;
                let current = Backup::capture(layout)?;
                let expected = ArtifactLock::bundled()?.installation(journal.owner.clone());
                if current.policy.as_deref()
                    != Some(serde_json::to_string(&expected.policy(layout))?.as_str())
                    || current.pin.is_some()
                    || current.validate()? != expected
                    || layout
                        .service(ServiceAccess::empty())?
                        .ok_or("missing service")?
                        .query_status()?
                        .current_state
                        != ServiceState::Running
                {
                    return Err("service not ready".into());
                }
                journal.stage = Stage::Ready;
                return journal.save(layout);
            }
            (Stage::Cleaning, Action::Commit) => {}
            (Stage::Uninstall { purge } | Stage::Removing { purge }, Action::Commit) => {
                let purge = *purge;
                if layout.service(ServiceAccess::empty())?.is_some() {
                    return Err("MSI has not removed service".into());
                }
                layout.check_existing(&journal.owner)?;
                // The MSI script has succeeded. Any interrupted cleanup must
                // resume forward, never claim to roll user data back.
                journal.stage = Stage::Removing { purge };
                journal.save(layout)?;
                pipe::cleanup_console_user(
                    &journal.owner,
                    &layout.app.join("mihomo-app.exe"),
                    purge,
                )?;
                mihomo_platform::firewall::Firewall::remove_packaged()?;
                journal.stage = Stage::Cleaning;
                journal.save(layout)?;
            }
            (Stage::Ready | Stage::Handoff, Action::Commit) => return unlink(&root, leaf),
            (Stage::Removing { .. } | Stage::Cleaning, Action::Rollback) => {
                return Err("cleanup already committed".into());
            }
            (_, Action::Rollback) => {
                if let Some(previous) = journal.previous {
                    layout.check_existing(&journal.owner)?;
                    if matches!(
                        journal.stage,
                        Stage::Publishing | Stage::Published | Stage::Ready
                    ) {
                        paths::verify_managed(&layout.private(), None)?;
                        previous.restore(&layout.private())?;
                    }
                    if matches!(
                        journal.stage,
                        Stage::Prepared | Stage::Publishing | Stage::Published | Stage::Ready
                    ) {
                        layout.remove_empty_rules()?;
                    }
                    // MSI recreates a deleted service without its recovery actions.
                    if let Some(service) =
                        layout.service(ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)?
                    {
                        configure_recovery(&service)?;
                        if journal.running
                            && service.query_status()?.current_state == ServiceState::Stopped
                        {
                            service.start::<&str>(&[])?;
                        }
                    } else if journal.running {
                        return Err("service not restored".into());
                    }
                    return unlink(&root, leaf);
                }
            }
            _ => return Err("unexpected provisioning sequence".into()),
        }
        journal.finish_cleanup(layout, root)
    }

    // Only committed uninstall cleanup may cross an MSI transaction boundary.
    // In particular, never replay the impersonated user cleanup or firewall work.
    fn finish_interrupted_cleanup(layout: &Layout) -> Result<()> {
        paths::verify_managed(&layout.data, None)?;
        let root = ProtectedDirectory::pin(&layout.data)?;
        let text = read(&root, JOURNAL, 128 * 1024)?.ok_or("missing cleanup journal")?;
        let journal = Self::decode(&text, None)?;
        for entry in fs::read_dir(&layout.data)? {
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
        layout.check_reusable_app()?;
        layout.check_existing(&journal.owner)?;
        journal.finish_cleanup(layout, root)
    }

    fn finish_cleanup(&self, layout: &Layout, root: ProtectedDirectory) -> Result<()> {
        layout.clean(&self.owner)?;
        for entry in fs::read_dir(&layout.data)? {
            if entry?.file_name() != JOURNAL {
                return Err("unexpected installation data retained".into());
            }
        }
        unlink(&root, JOURNAL)?;
        drop(root);
        if let Err(error) = remove_dir(&layout.data) {
            // A persistent lock must not turn a verified removal into an
            // unowned empty directory that no subsequent install can finish.
            if self.stage == Stage::Cleaning {
                let _root = ProtectedDirectory::pin(&layout.data)?;
                paths::verify_managed(&layout.data, None)?;
                self.save(layout)?;
            }
            return Err(error.into());
        }
        Ok(())
    }

    fn decode(text: &str, id: Option<&str>) -> Result<Self> {
        let journal: Self = serde_json::from_str(text)?;
        pipe::validate_user_sid(&journal.owner)?;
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

#[cfg(test)]
mod tests;
