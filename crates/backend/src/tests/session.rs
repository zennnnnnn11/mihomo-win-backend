use super::*;
use std::{sync::mpsc as channel, thread};

#[tokio::test]
async fn confirmed_end_restores_inline_despite_lease_and_queued_recovery() -> Result<()> {
    let f = Fixture::new();
    let previous = f.inet.current();
    let mut b = f.start().await;
    let (tx, rx) = mpsc::channel(2);
    let mut states = b.backend_state();
    b.start_monitor_with(rx)?;
    state(&mut states, BackendState::Ready).await;
    let lease = b.data.lease()?;
    tx.try_send(Event::RecoveryDue).unwrap();

    // No Tokio progress or RPC is possible on this current-thread runtime
    // while the synchronous session notification is being handled.
    let gui = b.session_end_handler();
    let mut cancellation = b.cancel.subscribe();
    b.session_end_handler()();
    assert!(cancellation.has_changed().unwrap());
    cancellation.borrow_and_update();
    gui();
    assert!(!cancellation.has_changed().unwrap());
    drop(cancellation);
    assert_eq!(f.inet.current(), previous);
    assert_eq!(b.data.ownership()?, ProxyOwnership::Unowned);
    assert!(b.settings()?.system_proxy_enabled);
    assert!(!b.settings()?.system_proxy_overridden);
    drop(lease);

    f.service.change(running(57));
    timeout(WAIT, tx.closed()).await.unwrap();
    for explicit in [false, true] {
        assert!(matches!(
            b.data.apply(&name(), test_port(), explicit),
            Err(Error::Disconnected)
        ));
    }
    assert_eq!(f.inet.current(), previous);
    assert_eq!(f.service.count(&Request::Stop), 0);
    b.shutdown(false).await?;
    let restarted = f.open().await;
    restarted.data.apply(&name(), test_port(), false)?;
    assert_eq!(f.inet.current().server.as_deref(), Some("127.0.0.1:7890"));
    Ok(())
}

#[tokio::test]
async fn outside_edit_at_logoff_survives_the_next_monitor_until_explicit_enable() -> Result<()> {
    let f = Fixture::new();
    let b = f.start().await;
    let outside = ProxySettings {
        bypass: Some("user-edit".into()),
        ..f.inet.current()
    };
    f.inet.clone().apply(None, &outside)?;
    b.session_end_handler()();
    assert_eq!(b.data.ownership()?, ProxyOwnership::Unowned);
    assert_eq!(f.inet.current(), outside);
    assert!(b.settings()?.system_proxy_enabled);
    drop(b);

    let b = f.open().await;
    assert!(b.settings()?.system_proxy_overridden);
    b.data.apply(&name(), test_port(), false)?;
    assert_eq!(f.inet.current(), outside);
    b.enable_system_proxy().await?;
    assert!(!b.settings()?.system_proxy_overridden);
    assert_ne!(f.inet.current(), outside);
    b.disable_system_proxy()?;
    assert!(!b.settings()?.system_proxy_enabled);
    assert_eq!(f.inet.current(), outside);
    Ok(())
}

#[tokio::test]
async fn unreadable_preferences_do_not_hide_an_outside_edit_or_block_owned_restore() -> Result<()> {
    for external in [true, false] {
        let f = Fixture::new();
        let previous = f.inet.current();
        let b = f.start().await;
        let path = f.config.data_dir.join("backend-state.json");
        let valid = std::fs::read(&path)?;
        std::fs::write(&path, b"{")?;
        if external {
            let outside = ProxySettings {
                flags: 1,
                ..f.inet.current()
            };
            f.inet.clone().apply(None, &outside)?;
            b.session_end_handler()();
            assert_eq!(f.inet.current(), outside);
            assert_eq!(b.data.ownership()?, ProxyOwnership::RestorePending);
            std::fs::write(&path, valid)?;
            assert_eq!(b.data.restore(false)?, ProxyOwnership::ExternallyChanged);
            assert!(b.settings()?.system_proxy_overridden);
            assert_eq!(f.inet.current(), outside);
        } else {
            b.session_end_handler()();
            assert_eq!(f.inet.current(), previous);
        }
        assert_eq!(b.data.ownership()?, ProxyOwnership::Unowned);
    }
    Ok(())
}

#[tokio::test]
async fn failed_session_restore_is_retried_on_start_even_with_a_running_core() -> Result<()> {
    let mut f = Fixture::new();
    let fail = Arc::new(AtomicBool::new(false));
    let offline = fail.clone();
    f.inet.before_write = Some(Arc::new(move || {
        if offline.load(SeqCst) {
            return Err(std::io::Error::other("simulated WinINet failure").into());
        }
        Ok(())
    }));
    let previous = f.inet.current();
    let b = f.start().await;
    fail.store(true, SeqCst);
    b.session_end_handler()();
    assert_eq!(b.data.ownership()?, ProxyOwnership::RestorePending);
    assert!(b.settings()?.system_proxy_enabled);
    assert!(matches!(
        b.data.apply(&name(), test_port(), false),
        Err(Error::Disconnected)
    ));
    drop(b);

    fail.store(false, SeqCst);
    let b = f.open().await;
    assert_eq!(b.data.ownership()?, ProxyOwnership::Unowned);
    assert_eq!(f.inet.current(), previous);
    assert!(b.settings()?.system_proxy_enabled);
    Ok(())
}

#[tokio::test]
async fn session_end_serializes_with_a_native_write_already_in_progress() -> Result<()> {
    let mut f = Fixture::new();
    let pause = Arc::new(AtomicBool::new(false));
    let armed = pause.clone();
    let (entered, writing) = channel::channel();
    let (release, wait) = channel::channel();
    let wait = Mutex::new(wait);
    f.inet.before_write = Some(Arc::new(move || {
        if armed.swap(false, SeqCst) {
            entered.send(()).unwrap();
            wait.lock().unwrap().recv_timeout(WAIT).unwrap();
        }
        Ok(())
    }));
    let previous = f.inet.current();
    let b = f.start().await;
    b.update_settings(|_, bypass| *bypass = "edited".into())?;
    pause.store(true, SeqCst);
    let data = b.data.clone();
    let writer = thread::spawn(move || data.apply(&name(), test_port(), false));
    writing.recv_timeout(WAIT).unwrap();
    let mut cancel = b.cancel.subscribe();
    let ending = thread::spawn(b.session_end_handler());
    timeout(WAIT, cancel.changed()).await.unwrap().unwrap();
    release.send(()).unwrap();
    ending.join().unwrap();
    assert!(matches!(writer.join().unwrap(), Err(Error::Disconnected)));
    assert_eq!(f.inet.current(), previous);
    assert_eq!(b.data.ownership()?, ProxyOwnership::Unowned);
    assert!(b.settings()?.system_proxy_enabled);
    Ok(())
}

#[tokio::test]
async fn lock_contention_cannot_stall_logoff_or_discard_the_journal() -> Result<()> {
    let f = Fixture::new();
    let previous = f.inet.current();
    let b = f.start().await;
    let journal = f.config.data_dir.join("proxy-journal.json");
    let before = std::fs::read(&journal)?;
    let lock = crate::state::lock_file(&f.config.data_dir.join("backend.lock"))?;
    lock.lock()?;
    let recover = b.session_end_handler();
    let (done, finished) = channel::channel();
    let worker = thread::spawn(move || {
        recover();
        done.send(()).unwrap();
    });
    // Keep the competing handle locked until the handler returns. A blocking
    // File::lock in the window procedure would time out here.
    finished.recv_timeout(WAIT).unwrap();
    worker.join().unwrap();
    assert_eq!(std::fs::read(&journal)?, before);
    drop(lock);
    assert!(matches!(
        b.data.apply(&name(), test_port(), false),
        Err(Error::Disconnected)
    ));
    drop(b);
    f.service.unavailable.store(true, SeqCst);
    drop(f.open().await);
    assert_eq!(f.inet.current(), previous);
    Ok(())
}

#[tokio::test]
async fn native_monitor_cycles_release_registrations_on_shutdown_and_on_drop() -> Result<()> {
    for shutdown in [true, false, true, false] {
        let f = Fixture::new();
        let previous = f.inet.current();
        let mut b = f.start().await;
        let weak = Arc::downgrade(&b.data);
        b.start_monitor()?;
        assert!(matches!(b.start_monitor(), Err(Error::Busy)));
        if shutdown {
            b.shutdown(false).await?;
        } else {
            drop(b);
        }
        assert_eq!(f.inet.current(), previous);
        until(|| weak.upgrade().is_none()).await;
    }
    Ok(())
}
