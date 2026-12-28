use super::*;
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
struct Mock(Rc<RefCell<State>>);
struct State {
    value: ProxySettings,
    after_query: Option<ProxySettings>,
    writes: usize,
    offline: bool,
    fail_after_set: bool,
    ignore_set: bool,
}

impl WinInetBackend for Mock {
    fn query(&self, _: Option<&str>) -> Result<ProxySettings> {
        let mut state = self.0.borrow_mut();
        if state.offline {
            return Err(io::Error::other("offline").into());
        }
        let value = state.value.clone();
        if let Some(change) = state.after_query.take() {
            state.value = change;
        }
        Ok(value)
    }
    fn apply(&mut self, _: Option<&str>, value: &ProxySettings) -> Result<()> {
        let mut state = self.0.borrow_mut();
        state.writes += 1;
        if !state.ignore_set {
            state.value = value.clone();
        }
        if std::mem::take(&mut state.fail_after_set) {
            return Err(io::Error::other("notification").into());
        }
        Ok(())
    }
}

fn previous() -> ProxySettings {
    ProxySettings {
        flags: 13,
        server: None,
        bypass: Some(String::new()),
        auto_config_url: Some("https://proxy.example/設定".into()),
    }
}
fn intended() -> ProxySettings {
    ProxySettings {
        flags: 3,
        server: Some("127.0.0.1:7890".into()),
        bypass: Some("<local>".into()),
        auto_config_url: None,
    }
}

fn with_bypass(value: &str) -> ProxySettings {
    ProxySettings {
        bypass: Some(value.into()),
        ..intended()
    }
}

fn fixture() -> (tempfile::TempDir, PathBuf, Mock) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("proxy.json");
    let backend = Mock(Rc::new(RefCell::new(State {
        value: previous(),
        after_query: None,
        writes: 0,
        offline: false,
        fail_after_set: false,
        ignore_set: false,
    })));
    (temp, path, backend)
}

#[test]
fn concurrent_change_before_first_write_is_never_ours() -> Result<()> {
    let (_temp, path, backend) = fixture();
    backend.0.borrow_mut().after_query = Some(intended());
    let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
    assert!(matches!(
        manager.enable(intended()),
        Err(Error::Conflict(_))
    ));
    assert_eq!(manager.ownership(), ProxyOwnership::ExternallyChanged);
    assert_eq!(backend.0.borrow().writes, 0);
    assert_eq!(backend.query(None)?, intended());
    assert!(!path.exists());
    Ok(())
}

#[test]
fn clean_exit_is_lossless_and_enable_is_idempotent() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
    assert_eq!(manager.ownership(), ProxyOwnership::Unowned);
    manager.enable(intended())?;
    manager.enable(intended())?;
    assert_eq!(manager.status()?.ownership, ProxyOwnership::Owned);
    assert_eq!(backend.0.borrow().writes, 1);
    drop(manager);
    assert_eq!(backend.query(None)?, previous());
    assert!(!path.exists());
    Ok(())
}

#[test]
fn journal_tracks_the_write_form_across_enable_replacement_and_handoff() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let open = || SystemProxyManager::new(backend.clone(), path.clone(), None);
    let record = || serde_json::from_slice::<ProxyJournal>(&fs::read(&path)?).map_err(Error::from);
    let mut manager = open()?;
    let initial = with_bypass("localhost;[::1];<local>");
    manager.enable(with_bypass("localhost;::1;/;<local>"))?;
    assert_eq!(record()?.intended, initial);
    assert_eq!(manager.status()?.current, initial);
    manager.enable(initial)?;
    manager.replace_owned(with_bypass("localhost/;::1;<local>"))?;
    assert_eq!(backend.0.borrow().writes, 1);
    manager.handoff();

    let mut manager = open()?;
    manager.replace_owned(with_bypass("fe80::1%7;example.test/"))?;
    assert_eq!(record()?.previous, previous());
    assert_eq!(record()?.intended, with_bypass("[fe80::1%7];example.test"));
    assert_eq!(manager.status()?.ownership, ProxyOwnership::Owned);
    assert_eq!(backend.0.borrow().writes, 2);
    manager.handoff();
    assert_eq!(open()?.recover()?, ProxyOwnership::Unowned);
    assert_eq!(backend.query(None)?, previous());
    Ok(())
}

#[test]
fn raw_snapshot_protects_the_pre_write_check_and_restores_in_write_form() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let raw = ProxySettings {
        bypass: Some("corp/;fe80::1%5".into()),
        ..previous()
    };
    let restored = ProxySettings {
        bypass: Some("corp;[fe80::1%5]".into()),
        ..previous()
    };
    let open = || SystemProxyManager::new(backend.clone(), path.clone(), None);
    backend.0.borrow_mut().value = raw.clone();
    backend.0.borrow_mut().after_query = Some(restored.clone());
    let mut manager = open()?;
    assert!(matches!(
        manager.enable(intended()),
        Err(Error::Conflict(_))
    ));
    assert_eq!(backend.0.borrow().writes, 0);
    assert!(!path.exists());

    backend.0.borrow_mut().value = raw.clone();
    manager.enable(intended())?;
    let record: ProxyJournal = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(record.previous, raw);
    // A notification can fail after the restore reached the OS.
    backend.0.borrow_mut().fail_after_set = true;
    assert!(manager.disable().is_err());
    drop(manager);
    assert_eq!(backend.query(None)?, restored);
    assert_eq!(open()?.recover()?, ProxyOwnership::Unowned);
    assert_eq!(backend.0.borrow().writes, 2);
    assert!(!path.exists());
    Ok(())
}

#[test]
fn equivalent_input_spellings_are_still_outside_edits_to_live_state() -> Result<()> {
    for changed in ["::1;corp", "[::1];corp/", "[::1];/;corp", "corp;[::1]"] {
        let (_temp, path, backend) = fixture();
        let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
        manager.enable(with_bypass("::1;corp/"))?;
        let outside = with_bypass(changed);
        backend.0.borrow_mut().value = outside.clone();
        assert_eq!(
            manager.status()?.ownership,
            ProxyOwnership::ExternallyChanged
        );
        assert_eq!(manager.status()?.current, outside);
        assert_eq!(manager.recover()?, ProxyOwnership::ExternallyChanged);
        assert_eq!(backend.query(None)?, outside);
        assert_eq!(backend.0.borrow().writes, 1);
        assert!(!path.exists());
    }
    Ok(())
}

#[test]
fn recovery_compares_both_legacy_pending_endpoints_verbatim() -> Result<()> {
    for (live, owned) in [
        ("::1", true),
        ("corp/", true),
        ("[::1]", false),
        ("corp", false),
    ] {
        let (_temp, path, backend) = fixture();
        ProxyJournal {
            connection: None,
            previous: previous(),
            intended: with_bypass("::1"),
            replacing: Some(with_bypass("corp/")),
            state: ProxyOwnership::Pending,
        }
        .save(&path)?;
        backend.0.borrow_mut().value = with_bypass(live);
        let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
        if owned {
            assert_eq!(manager.recover()?, ProxyOwnership::Unowned);
            assert_eq!(backend.query(None)?, previous());
        } else {
            assert_eq!(manager.recover()?, ProxyOwnership::ExternallyChanged);
            assert_eq!(backend.query(None)?, with_bypass(live));
        }
        assert_eq!(backend.0.borrow().writes, usize::from(owned));
        assert!(!path.exists());
    }
    Ok(())
}

#[test]
fn invalid_legacy_restore_target_never_overwrites_an_outside_edit() -> Result<()> {
    let (_temp, path, backend) = fixture();
    ProxyJournal {
        connection: None,
        previous: with_bypass("bad\0"),
        intended: intended(),
        replacing: None,
        state: ProxyOwnership::Owned,
    }
    .save(&path)?;
    backend.0.borrow_mut().value = intended();
    let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
    assert!(manager.recover().is_err());
    assert_eq!(manager.ownership(), ProxyOwnership::RestorePending);
    assert!(path.exists());
    backend.0.borrow_mut().value = with_bypass("other");
    assert_eq!(manager.recover()?, ProxyOwnership::ExternallyChanged);
    assert_eq!(backend.0.borrow().writes, 0);
    assert!(!path.exists());
    Ok(())
}

#[test]
fn null_and_empty_bypass_remain_distinct() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let mut manager = SystemProxyManager::new(backend.clone(), path, None)?;
    manager.enable(with_bypass("/"))?;
    assert_eq!(backend.query(None)?.bypass.as_deref(), Some(""));
    backend.0.borrow_mut().value.bypass = None;
    assert_eq!(manager.disable()?, ProxyOwnership::ExternallyChanged);
    assert_eq!(backend.query(None)?.bypass, None);
    assert_eq!(backend.0.borrow().writes, 1);
    Ok(())
}

#[test]
fn invalid_bypass_cannot_start_or_replace_a_transaction() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
    let too_long = with_bypass(&format!("{};::1", "x".repeat(32_763)));
    assert!(manager.enable(too_long.clone()).is_err());
    backend.0.borrow_mut().value = too_long;
    assert!(manager.enable(intended()).is_err());
    assert!(!path.exists());
    assert_eq!(backend.0.borrow().writes, 0);
    backend.0.borrow_mut().value = previous();
    manager.enable(intended())?;
    let saved = fs::read(&path)?;
    assert!(manager.replace_owned(with_bypass("bad\0")).is_err());
    assert_eq!(saved, fs::read(&path)?);
    assert_eq!(backend.0.borrow().writes, 1);
    Ok(())
}

#[test]
fn crashed_transactions_recover_on_both_sides_of_apply() -> Result<()> {
    for state in [
        ProxyOwnership::Pending,
        ProxyOwnership::Owned,
        ProxyOwnership::RestorePending,
    ] {
        for applied in [true, false] {
            let (_temp, path, backend) = fixture();
            ProxyJournal {
                state,
                replacing: None,
                connection: None,
                previous: previous(),
                intended: intended(),
            }
            .save(&path)?;
            if applied {
                backend.0.borrow_mut().value = intended();
            }
            let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
            assert_eq!(manager.recover()?, ProxyOwnership::Unowned);
            assert_eq!(backend.query(None)?, previous());
            assert_eq!(backend.0.borrow().writes, usize::from(applied));
            assert!(!path.exists());
        }
    }
    Ok(())
}

#[test]
fn changes_to_any_field_relinquish_ownership() -> Result<()> {
    for changed in [
        ProxySettings {
            flags: 7,
            ..intended()
        },
        ProxySettings {
            bypass: None,
            ..intended()
        },
        ProxySettings {
            server: None,
            ..intended()
        },
        ProxySettings {
            auto_config_url: Some(String::new()),
            ..intended()
        },
    ] {
        let (_temp, path, backend) = fixture();
        let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
        manager.enable(intended())?;
        backend.0.borrow_mut().value = changed.clone();
        assert_eq!(manager.disable()?, ProxyOwnership::ExternallyChanged);
        assert_eq!(backend.query(None)?, changed);
        assert!(!path.exists());
    }
    Ok(())
}

#[test]
fn failure_after_mutation_rolls_back_and_failed_readback_is_not_owned() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
    backend.0.borrow_mut().fail_after_set = true;
    assert!(manager.enable(intended()).is_err());
    assert_eq!(backend.query(None)?, previous());
    assert_eq!(backend.0.borrow().writes, 2);
    backend.0.borrow_mut().ignore_set = true;
    assert!(manager.enable(intended()).is_err());
    assert_eq!(manager.ownership(), ProxyOwnership::Unowned);
    assert!(!path.exists());
    Ok(())
}

#[test]
fn restore_errors_remain_durable_until_retried() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
    manager.enable(intended())?;
    backend.0.borrow_mut().offline = true;
    assert!(manager.disable().is_err());
    assert_eq!(manager.ownership(), ProxyOwnership::RestorePending);
    drop(manager);
    let mut retry = SystemProxyManager::new(backend.clone(), path, None)?;
    assert_eq!(retry.ownership(), ProxyOwnership::RestorePending);
    backend.0.borrow_mut().offline = false;
    backend.0.borrow_mut().ignore_set = true;
    assert!(retry.recover().is_err());
    backend.0.borrow_mut().ignore_set = false;
    assert_eq!(retry.recover()?, ProxyOwnership::Unowned);
    Ok(())
}

#[test]
fn invalid_or_unwritable_journal_never_applies() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let mut manager = SystemProxyManager::new(backend.clone(), path.join("missing"), None)?;
    assert!(manager.enable(intended()).is_err());
    fs::write(&path, "{")?;
    assert!(SystemProxyManager::new(backend.clone(), path.clone(), None).is_err());
    ProxyJournal {
        replacing: None,
        connection: Some("vpn".into()),
        previous: previous(),
        intended: intended(),
        state: ProxyOwnership::Pending,
    }
    .save(&path)?;
    assert!(SystemProxyManager::new(backend.clone(), path, None).is_err());
    assert_eq!(backend.0.borrow().writes, 0);
    Ok(())
}

#[test]
fn replacement_retains_original_snapshot_across_handoff_and_crash() -> Result<()> {
    let (_dir, path, backend) = fixture();
    let new = ProxySettings {
        server: Some("127.0.0.1:7891".into()),
        ..intended()
    };
    let open = || SystemProxyManager::new(backend.clone(), path.clone(), None);
    let mut first = open()?;
    first.enable(intended())?;
    first.handoff();
    let mut next = open()?;
    next.replace_owned(new.clone())?;
    assert_eq!(backend.0.borrow().writes, 2);
    next.handoff();
    open()?.recover()?;
    assert_eq!(backend.query(None)?, previous());
    for live in [intended(), new.clone()] {
        ProxyJournal {
            connection: None,
            previous: previous(),
            intended: new.clone(),
            replacing: Some(intended()),
            state: ProxyOwnership::Pending,
        }
        .save(&path)?;
        backend.0.borrow_mut().value = live;
        open()?.recover()?;
        assert_eq!(backend.query(None)?, previous());
    }
    Ok(())
}
