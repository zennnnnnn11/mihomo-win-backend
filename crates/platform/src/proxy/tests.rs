use super::*;
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
struct Mock(Rc<RefCell<State>>);
struct State {
    value: ProxySettings,
    after_query: Option<ProxySettings>,
    rewrite: Option<ProxySettings>,
    after_verify: Option<ProxySettings>,
    rollback_error: Option<io::ErrorKind>,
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
            state.value = state.rewrite.take().unwrap_or_else(|| value.clone());
            state.after_query = state.after_verify.take();
        }
        if std::mem::take(&mut state.fail_after_set) {
            return Err(io::Error::other("notification").into());
        }
        Ok(())
    }

    fn apply_changes(
        &mut self,
        connection: Option<&str>,
        current: &ProxySettings,
        target: &ProxySettings,
    ) -> Result<()> {
        assert_eq!(self.0.borrow().value, *current);
        if let Some(kind) = self.0.borrow_mut().rollback_error.take() {
            return Err(io::Error::from(kind).into());
        }
        self.apply(connection, target)
    }
}

fn previous() -> ProxySettings {
    ProxySettings {
        flags: 13,
        server: None,
        bypass: None,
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
        rewrite: None,
        after_verify: None,
        rollback_error: None,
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
fn equivalent_or_unwritable_bypass_edits_still_end_ownership() -> Result<()> {
    for changed in [
        "::1;corp",
        "[::1];corp/",
        "[::1];/;corp",
        "corp;[::1]",
        "[::1],corp",
        "[::1]; corp;",
        "[::1];;corp",
        "[::1];co\u{feff}rp",
        "[::1];corp/path",
    ] {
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
            unverified: None,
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
        unverified: None,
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
fn empty_writes_use_null_but_empty_live_edits_remain_distinct() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let mut manager = SystemProxyManager::new(backend.clone(), path, None)?;
    manager.enable(with_bypass("/"))?;
    assert_eq!(backend.query(None)?.bypass, None);
    backend.0.borrow_mut().value.bypass = Some(String::new());
    assert_eq!(manager.disable()?, ProxyOwnership::ExternallyChanged);
    assert_eq!(backend.query(None)?.bypass.as_deref(), Some(""));
    assert_eq!(backend.0.borrow().writes, 1);
    Ok(())
}

#[test]
fn separator_writes_and_legacy_empty_snapshot_follow_the_native_contract() -> Result<()> {
    let (_temp, path, backend) = fixture();
    backend.0.borrow_mut().value.bypass = Some(String::new());
    let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
    manager.enable(with_bypass(" ;a,b ,;c\t<LOCAL>;; "))?;
    let record: ProxyJournal = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(record.previous.bypass.as_deref(), Some(""));
    assert_eq!(record.intended, with_bypass("a;b;c;<LOCAL>"));
    assert!(record.unverified.is_none());
    manager.replace_owned(with_bypass("a   b;c;<LOCAL>"))?;
    manager.replace_owned(with_bypass(" , ;\u{a0}/;"))?;
    manager.replace_owned(with_bypass(""))?;
    assert_eq!(backend.0.borrow().writes, 2);
    let record: ProxyJournal = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(record.intended.bypass, None);
    assert_eq!(manager.status()?.current, record.intended);
    assert_eq!(manager.disable()?, ProxyOwnership::Unowned);
    assert_eq!(backend.query(None)?, previous());
    Ok(())
}

#[test]
fn unexpected_write_rewrites_undo_the_endpoint_without_claiming_ambiguous_fields() -> Result<()> {
    for replacement in [false, true] {
        for notification_failure in [false, true] {
            let (_temp, path, backend) = fixture();
            let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
            if replacement {
                manager.enable(ProxySettings {
                    server: Some("127.0.0.1:12345".into()),
                    ..intended()
                })?;
            }
            // Even a value we would reject for a new write must survive a
            // selective rollback byte-for-byte.
            let unexpected = with_bypass("future,\u{200b}syntax/path");
            backend.0.borrow_mut().rewrite = Some(unexpected.clone());
            backend.0.borrow_mut().fail_after_set = notification_failure;
            let result = if replacement {
                manager.replace_owned(intended())
            } else {
                manager.enable(intended())
            };
            assert!(result.is_err());
            assert_eq!(manager.ownership(), ProxyOwnership::Unowned);
            assert!(manager.requires_confirmation());
            assert_eq!(
                backend.query(None)?,
                ProxySettings {
                    bypass: unexpected.bypass,
                    ..previous()
                }
            );
            assert!(!path.exists());
        }
    }
    Ok(())
}

#[test]
fn interrupted_selective_rollback_pins_the_raw_observation_across_restarts() -> Result<()> {
    for change in [false, true] {
        let (_temp, path, backend) = fixture();
        let open = || SystemProxyManager::new(backend.clone(), path.clone(), None);
        let mut manager = open()?;
        let observed = with_bypass("unknown");
        backend.0.borrow_mut().rewrite = Some(observed.clone());
        backend.0.borrow_mut().rollback_error = Some(io::ErrorKind::PermissionDenied);
        assert!(manager.enable(intended()).is_err());
        assert_eq!(manager.ownership(), ProxyOwnership::RestorePending);
        drop(manager);
        let record: ProxyJournal = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(record.intended, intended());
        assert!(matches!(record.unverified, Some(Unverified::Mismatch(raw)) if raw == observed));
        if change {
            let outside = with_bypass("changed after failure");
            backend.0.borrow_mut().value = outside.clone();
            assert_eq!(open()?.recover()?, ProxyOwnership::ExternallyChanged);
            assert_eq!(backend.query(None)?, outside);
        } else {
            backend.0.borrow_mut().fail_after_set = true;
            assert!(open()?.recover().is_err());
            assert_eq!(backend.query(None)?.server, previous().server);
            let mut recorded = false;
            let outcome = open()?.recover_with_external_change(|| {
                recorded = true;
                Ok::<(), Error>(())
            })?;
            assert_eq!(outcome, ProxyOwnership::Unowned);
            assert!(recorded);
            assert_eq!(backend.0.borrow().writes, 2);
        }
        assert!(!path.exists());
    }
    Ok(())
}

#[test]
fn a_racing_writer_is_never_adopted_as_our_rollback_source() -> Result<()> {
    for changed in [None, Some(with_bypass("new bypass")), Some(intended())] {
        let (_temp, path, backend) = fixture();
        let mut manager = SystemProxyManager::new(backend.clone(), path, None)?;
        let outside = ProxySettings {
            server: Some("corporate:1234".into()),
            ..intended()
        };
        backend.0.borrow_mut().rewrite = Some(if changed.is_some() {
            with_bypass("unknown")
        } else {
            outside.clone()
        });
        backend.0.borrow_mut().after_verify.clone_from(&changed);
        assert!(manager.enable(intended()).is_err());
        assert_eq!(manager.ownership(), ProxyOwnership::ExternallyChanged);
        assert_eq!(backend.query(None)?, changed.unwrap_or(outside));
        assert_eq!(backend.0.borrow().writes, 1);
    }
    Ok(())
}

#[test]
fn only_new_unverified_transactions_allow_a_selective_rollback() -> Result<()> {
    for unverified in [None, Some(Unverified::AwaitingReadback)] {
        let (_temp, path, backend) = fixture();
        let legacy = unverified.is_none();
        let live = if legacy {
            with_bypass("a;b")
        } else {
            ProxySettings {
                flags: 7,
                auto_config_url: Some("outside".into()),
                ..with_bypass("unknown")
            }
        };
        backend.0.borrow_mut().value = live.clone();
        ProxyJournal {
            connection: None,
            previous: previous(),
            intended: if legacy {
                with_bypass("a,b")
            } else {
                with_bypass("a;b")
            },
            replacing: None,
            unverified,
            state: ProxyOwnership::Pending,
        }
        .save(&path)?;
        let mut manager = SystemProxyManager::new(backend.clone(), path, None)?;
        if legacy {
            assert_eq!(manager.recover()?, ProxyOwnership::ExternallyChanged);
            assert_eq!(backend.query(None)?, live);
        } else {
            assert_eq!(manager.recover()?, ProxyOwnership::Unowned);
            assert_eq!(
                backend.query(None)?,
                ProxySettings {
                    server: previous().server,
                    ..live
                }
            );
        }
    }
    Ok(())
}

#[test]
fn invalid_bypass_cannot_start_or_replace_a_transaction() -> Result<()> {
    let (_temp, path, backend) = fixture();
    let mut manager = SystemProxyManager::new(backend.clone(), path.clone(), None)?;
    let invalid = [
        with_bypass(&format!("{};::1", "x".repeat(32_763))),
        with_bypass("bad\0"),
        with_bypass("foo\u{feff}bar"),
        with_bypass("10.0.0.0/8"),
        with_bypass("http://"),
    ];
    for value in &invalid {
        assert!(matches!(
            manager.enable(value.clone()),
            Err(Error::Invalid(_))
        ));
        // Do not take ownership if a subsequent restore would be unwritable.
        backend.0.borrow_mut().value = value.clone();
        assert!(matches!(manager.enable(intended()), Err(Error::Invalid(_))));
        assert!(!path.exists());
        assert_eq!(backend.0.borrow().writes, 0);
        backend.0.borrow_mut().value = previous();
    }
    manager.enable(intended())?;
    let saved = fs::read(&path)?;
    for value in invalid {
        assert!(matches!(
            manager.replace_owned(value),
            Err(Error::Invalid(_))
        ));
        assert_eq!(saved, fs::read(&path)?);
        assert_eq!(manager.status()?.ownership, ProxyOwnership::Owned);
        assert_eq!(backend.0.borrow().writes, 1);
    }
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
                unverified: None,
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
        unverified: None,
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
            unverified: None,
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
