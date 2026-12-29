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
    let install = Installation::bundled(SID.into())?;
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
    let mut previous = Installation::bundled(SID.into())?;
    previous.core.0 = [7; 32];
    Ok(Backup {
        installation: serde_json::to_string(&previous)?,
        policy: Some(serde_json::to_string_pretty(&previous.policy(&layout()))?),
        pin: Some(serde_json::to_string(&previous.country)?),
    })
}

#[test]
fn repair_preserves_enrollment_but_never_adopts_another_policy() -> Result<()> {
    let mut old = backup()?;
    let installed = old.validate(&layout())?;
    assert_eq!(installed.owner_sid, SID);
    let next = Installation::bundled(installed.owner_sid)?;
    assert_ne!(installed.core, next.core);
    assert_eq!(next.owner_sid, SID);
    old.policy = Some("{}".into());
    assert!(old.validate(&layout()).is_err());
    old.policy = None;
    assert_eq!(old.validate(&layout())?.owner_sid, SID);
    old.pin = Some("bogus".into());
    assert!(old.validate(&layout()).is_err());
    old.pin = None;
    old.installation = old.installation.replace("Meridian/v1", "foreign");
    assert!(old.validate(&layout()).is_err());
    old.installation = String::new();
    assert!(old.validate(&layout()).is_err());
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
        }
        let journal = Journal {
            id: ID.into(),
            owner: SID.into(),
            running: true,
            stage: Stage::Published,
            previous: Some(old),
        };
        let encoded = serde_json::to_string(&journal)?;
        assert!(Journal::decode(&encoded, "wrong", &layout()).is_err());
        assert!(
            Journal::decode(
                &encoded.replacen(SID, "S-1-5-21-1-2-3-1002", 1),
                ID,
                &layout()
            )
            .is_err()
        );
        let decoded = Journal::decode(&encoded, ID, &layout())?;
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
    assert!(layout.require_fresh(false).is_err());
    fs::remove_dir(&layout.app)?;
    fs::create_dir(&layout.data)?;
    fs::write(layout.data.join("foreign"), b"keep")?;
    assert!(layout.require_fresh(false).is_err());
    assert_eq!(fs::read(layout.data.join("foreign"))?, b"keep");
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
    let decode = |entry: &Journal| Journal::decode(&serde_json::to_string(entry)?, ID, &layout());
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
