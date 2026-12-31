use super::*;
use crate::parse;
use std::fs;

const ID: &str = "0123456789abcdef0123456789abcdef";
const SID: &str = "S-1-5-21-1-2-3-1001";

fn layout() -> Layout {
    Layout {
        app: r"C:\Program Files\Mihomo".into(),
        data: r"C:\ProgramData\Mihomo".into(),
    }
}

#[test]
fn only_fixed_actions_and_an_expected_console_sid_are_accepted() {
    assert_eq!(
        parse(&["prepare-stop", ID, "install", SID]).unwrap().1,
        Action::Install(SID)
    );
    assert_eq!(
        parse(&["prepare-stop", ID, "maintain"]).unwrap().1,
        Action::Maintain
    );
    for (verb, action) in [
        ("provision", Action::Provision),
        ("verify-ready", Action::VerifyReady),
        ("rollback", Action::Rollback),
        ("commit", Action::Commit),
        ("uninstall", Action::Uninstall { purge: false }),
    ] {
        assert_eq!(parse(&[verb, ID]).unwrap().1, action);
        assert!(parse(&[verb, ID, r"C:\other"]).is_err());
    }
    assert_eq!(
        parse(&["uninstall", ID, "--purge"]).unwrap().1,
        Action::Uninstall { purge: true }
    );
    assert_eq!(
        parse(&["prepare-stop", ID, "install", ""]).unwrap().1,
        Action::Install("")
    );
    assert_eq!(
        parse(&["prepare-stop", ID, "handoff"]).unwrap().1,
        Action::Handoff
    );
    assert_eq!(
        parse(&["rollback", ID, "handoff"]).unwrap().1,
        Action::UndoHandoff
    );
    assert_eq!(
        parse(&["commit", ID, "handoff"]).unwrap().1,
        Action::FinishHandoff
    );
    for args in [
        &[][..],
        &["commit"],
        &["rollback", "../private"],
        &["unknown", ID],
        &["prepare-stop", ID, "install", "S-1-5-18"],
        &["prepare-stop", ID, "maintain", SID],
        &["uninstall", ID, "--purge", SID],
    ] {
        assert!(parse(args).is_err());
    }
}

#[test]
fn release_pins_are_independent_and_only_known_paths_enter_policy() -> Result<()> {
    let install = ArtifactLock::bundled()?.installation(SID.into());
    let layout = layout();
    let policy = install.policy(&layout);
    assert_eq!(
        layout.command()?,
        r#""C:\Program Files\Mihomo\mihomo-service.exe" run-service --policy "C:\ProgramData\Mihomo\private\policy.json""#
    );
    assert_eq!(policy["install_dir"], r"C:\Program Files\Mihomo\core");
    assert_eq!(policy["assets_dir"], r"C:\ProgramData\Mihomo\assets");
    assert_eq!(policy["pinned_core_sha256"], install.core.to_string());
    assert_eq!(policy["pinned_country_sha256"], install.country.to_string());
    assert_ne!(install.country, install.core);
    let lock: serde_json::Value = serde_json::from_str(LOCK)?;
    let archive: mihomo_contract::update::Sha256Digest =
        serde_json::from_value(lock["core"]["archive_sha256"].clone())?;
    assert_ne!(install.core, archive);
    assert!(policy.get("update_policy").is_none());
    Ok(())
}

fn backup() -> Result<Backup> {
    let mut previous = ArtifactLock::bundled()?.installation(SID.into());
    previous.core.0 = [7; 32];
    Ok(Backup {
        installation: serde_json::to_string(&previous)?,
        policy: Some(serde_json::to_string_pretty(&previous.policy(&layout()))?),
        pin: Some(serde_json::to_string(&previous.country)?),
    })
}

#[test]
fn ownership_survives_policy_drift_but_rejects_foreign_installations() -> Result<()> {
    let mut old = backup()?;
    let installed = old.validate()?;
    assert_eq!(installed.owner_sid, SID);
    let next = ArtifactLock::bundled()?.installation(installed.owner_sid);
    assert_ne!(installed.core, next.core);
    assert_eq!(next.owner_sid, SID);
    old.policy = Some("{}".into());
    assert_eq!(old.validate()?.owner_sid, SID);
    old.policy = Some("interrupted edit".into());
    assert_eq!(old.validate()?.owner_sid, SID);
    old.policy = None;
    assert_eq!(old.validate()?.owner_sid, SID);
    old.pin = Some("bogus".into());
    assert!(old.validate().is_err());
    old.pin = None;
    old.installation = old.installation.replace("Meridian/v1", "foreign");
    assert!(old.validate().is_err());
    old.installation = String::new();
    assert!(old.validate().is_err());
    Ok(())
}

#[test]
fn interrupted_publication_restores_exact_previous_files_and_absence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for missing in [false, true] {
        let mut old = backup()?;
        if missing {
            old.policy = None;
            old.pin = None;
        } else {
            old.policy = Some("{\"edited\":true}\n".into());
        }
        let journal = Journal {
            id: ID.into(),
            owner: SID.into(),
            running: true,
            stage: Stage::Published,
            previous: Some(old),
        };
        let encoded = serde_json::to_string(&journal)?;
        assert!(Journal::decode(&encoded, Some("wrong")).is_err());
        assert!(
            Journal::decode(&encoded.replacen(SID, "S-1-5-21-1-2-3-1002", 1), Some(ID)).is_err()
        );
        let decoded = Journal::decode(&encoded, Some(ID))?;
        assert!(decoded.running);
        assert_eq!(decoded.previous, journal.previous);
        let saved = decoded.previous.unwrap();
        let path = dir.path();
        fs::write(path.join("installation.json"), "partial")?;
        fs::write(path.join("policy.json"), "new")?;
        saved.restore(path)?;
        saved.restore(path)?;
        assert_eq!(
            fs::read_to_string(path.join("installation.json"))?,
            saved.installation
        );
        assert_eq!(
            fs::read_to_string(path.join("policy.json")).ok(),
            saved.policy
        );
        assert_eq!(
            fs::read_to_string(path.join("core-pin.json")).ok(),
            saved.pin
        );
    }
    Ok(())
}

#[test]
fn fresh_install_refuses_unowned_directories_or_an_existing_service() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let layout = Layout {
        app: temp.path().join("app"),
        data: temp.path().join("data"),
    };
    layout.require_fresh(false)?;
    assert!(layout.require_fresh(true).is_err());
    fs::create_dir(&layout.app)?;
    fs::write(layout.app.join("mihomo-app.exe"), b"foreign")?;
    assert!(layout.require_fresh(false).is_err());
    fs::remove_file(layout.app.join("mihomo-app.exe"))?;
    fs::remove_dir(&layout.app)?;
    fs::create_dir(&layout.data)?;
    fs::write(layout.data.join("foreign"), b"keep")?;
    assert!(layout.require_fresh(false).is_err());
    assert_eq!(fs::read(layout.data.join("foreign"))?, b"keep");
    Ok(())
}

#[test]
fn missing_directories_are_distinct_from_untrusted_replacements() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let layout = Layout {
        app: temp.path().join("app"),
        data: temp.path().join("data"),
    };
    fs::create_dir(&layout.data)?;
    layout.check_existing(SID)?;
    for name in ["assets", "runtime", "inbox", "private"] {
        let path = layout.data.join(name);
        fs::create_dir(&path)?;
        assert!(layout.check_existing(SID).is_err());
        fs::remove_dir(path)?;
    }

    let fonts = layout.app.join("fonts");
    fs::create_dir_all(&fonts)?;
    let personal = fonts.join("MiSans-Test.txt");
    fs::write(&personal, b"keep")?;
    assert!(layout.check_reusable_app().is_err());
    assert_eq!(fs::read(personal)?, b"keep");
    Ok(())
}

#[test]
fn a_fresh_journal_cannot_authorize_uninstall_or_restart() -> Result<()> {
    let mut journal = Journal {
        id: ID.into(),
        owner: SID.into(),
        running: false,
        stage: Stage::Prepared,
        previous: None,
    };
    let decode = |entry: &Journal| Journal::decode(&serde_json::to_string(entry)?, Some(ID));
    assert!(decode(&journal).is_ok());
    journal.running = true;
    assert!(decode(&journal).is_err());
    journal.running = false;
    for stage in [
        Stage::Handoff,
        Stage::Uninstall { purge: true },
        Stage::Removing { purge: false },
        Stage::Cleaning,
    ] {
        journal.stage = stage;
        assert!(decode(&journal).is_err());
    }
    journal.previous = Some(backup()?);
    assert!(decode(&journal).is_ok());
    Ok(())
}

#[test]
fn only_verified_cleaning_can_cross_transactions() -> Result<()> {
    let mut journal = Journal {
        id: ID.into(),
        owner: SID.into(),
        running: true,
        stage: Stage::Cleaning,
        previous: Some(backup()?),
    };
    let recover = |entry: &Journal| Journal::decode(&serde_json::to_string(entry)?, None);
    assert_eq!(recover(&journal)?.owner, SID);
    let other = "11111111111111111111111111111111";
    assert!(Journal::decode(&serde_json::to_string(&journal)?, Some(other)).is_err());
    journal.id = other.into();
    assert_eq!(recover(&journal)?.id, other);

    for stage in [
        Stage::Prepared,
        Stage::Publishing,
        Stage::Published,
        Stage::Ready,
        Stage::Handoff,
        Stage::Uninstall { purge: false },
        Stage::Removing { purge: true },
    ] {
        journal.stage = stage;
        assert!(recover(&journal).is_err());
    }

    journal.stage = Stage::Cleaning;
    journal.id = "bad".into();
    assert!(recover(&journal).is_err());
    journal.id = ID.into();
    journal.owner = "S-1-5-21-1-2-3-1002".into();
    assert!(recover(&journal).is_err());
    journal.owner = SID.into();
    journal.previous.as_mut().unwrap().installation =
        backup()?.installation.replace("Meridian/v1", "other");
    assert!(recover(&journal).is_err());
    journal.previous = None;
    journal.running = false;
    assert!(recover(&journal).is_err());
    Ok(())
}

#[test]
fn bundled_rules_match_the_desktop_and_msi_without_changing_private_state() -> Result<()> {
    let artifacts = ArtifactLock::bundled()?;
    let install = artifacts.installation(SID.into());
    assert_eq!(
        serde_json::to_value(&install)?.as_object().unwrap().len(),
        4
    );
    assert!(install.policy(&layout()).get("rules").is_none());

    let desktop = mihomo_config::parse_mapping(include_bytes!("../../../config/src/desktop.yaml"))?;
    let providers = desktop["rule-providers"].as_object().unwrap();
    let files = include_str!("../../../../installer/package/Files.wxs");
    let lock: serde_json::Value = serde_json::from_str(LOCK)?;
    assert_eq!(providers.len(), 11);
    assert_eq!(artifacts.rules.len(), providers.len());
    assert_eq!(files.matches(r"$(Stage)\rules\").count(), providers.len());
    let mut commits = std::collections::BTreeSet::new();
    for (key, provider) in providers {
        let name = format!("{key}.mrs");
        let entry = &lock["rules"][&name];
        assert_eq!(entry["sha256"], artifacts.rules[&name].sha256.to_string());
        assert_eq!(provider["path"], format!("./rules/{name}"));
        assert!(files.contains(&format!(r#"Source="$(Stage)\rules\{name}""#)));
        let (commit, path) = entry["url"]
            .as_str()
            .unwrap()
            .strip_prefix("https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/")
            .unwrap()
            .split_once('/')
            .unwrap();
        assert_eq!(commit.len(), 40);
        assert!(commit.bytes().all(|b| b.is_ascii_hexdigit()));
        commits.insert(commit);
        assert_eq!(
            provider["url"],
            format!("https://fastly.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@meta/{path}")
        );
    }
    assert_eq!(commits.len(), 1);
    Ok(())
}
