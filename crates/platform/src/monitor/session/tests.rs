use super::*;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use windows::Win32::UI::WindowsAndMessaging::{
    ENDSESSION_CRITICAL, ENDSESSION_LOGOFF, GA_PARENT, GWL_EXSTYLE, GetAncestor, GetClassInfoW,
    GetDesktopWindow, GetWindowLongW, IsWindowVisible, SMTO_BLOCK, SendMessageTimeoutW,
};

fn registered(name: &[u16]) -> Result<bool> {
    assert_eq!(name.last(), Some(&0));
    // SAFETY: Null borrows the process image, as in Class::register.
    let instance = unsafe { GetModuleHandleW(None)? }.into();
    let mut info = WNDCLASSW::default();
    // SAFETY: The class name is terminated and the output slot is writable.
    Ok(unsafe { GetClassInfoW(Some(instance), PCWSTR(name.as_ptr()), &raw mut info) }.is_ok())
}

fn send(hwnd: HWND, msg: u32, ending: usize, flags: u32) -> usize {
    let mut result = usize::MAX;
    // SAFETY: Target only this test's private window, held live by its guard.
    // The two session messages carry scalar parameters and result is writable.
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            msg,
            WPARAM(ending),
            LPARAM(flags.cast_signed() as isize),
            SMTO_BLOCK,
            3000,
            Some(&raw mut result),
        )
    };
    assert_ne!(sent.0, 0);
    result
}

#[test]
fn hidden_window_acknowledges_queries_and_runs_only_on_confirmation() -> Result<()> {
    for flags in [
        0,
        ENDSESSION_LOGOFF,
        ENDSESSION_LOGOFF | ENDSESSION_CRITICAL,
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let (monitor, (address, name)) = SessionMonitor::spawn(
            move || {
                count.fetch_add(1, SeqCst);
            },
            |window| Ok(((), (window.hwnd.0.addr(), Class::thread_name()?))),
        )?;
        let hwnd = HWND(std::ptr::without_provenance_mut(address));
        assert!(registered(&name)?);
        // SAFETY: The monitor owns this HWND until dropped below.
        assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
        // SAFETY: Read the parent of the same live window.
        let parent = unsafe { GetAncestor(hwnd, GA_PARENT) };
        // SAFETY: No parameters. The desktop HWND is borrowed for comparison.
        assert_eq!(parent, unsafe { GetDesktopWindow() });
        // SAFETY: Query only the extended styles of the test window.
        let styles = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) }.cast_unsigned();
        let required = (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE).0;
        assert_eq!(styles & required, required);

        assert_eq!(send(hwnd, WM_QUERYENDSESSION, 0, flags), 1);
        assert_eq!(send(hwnd, WM_ENDSESSION, 0, flags), 0);
        assert_eq!(calls.load(SeqCst), 0);
        assert_eq!(send(hwnd, WM_QUERYENDSESSION, 0, flags), 1);
        assert_eq!(calls.load(SeqCst), 0);
        assert_eq!(send(hwnd, WM_ENDSESSION, 1, flags), 0);
        assert_eq!(calls.load(SeqCst), 1);
        assert_eq!(send(hwnd, WM_ENDSESSION, 1, flags), 0);
        assert_eq!(calls.load(SeqCst), 1);

        drop(monitor);
        assert!(!registered(&name)?);
    }
    Ok(())
}

#[test]
fn idle_drop_and_partial_startup_release_class_and_callback() -> Result<()> {
    let saved = Arc::new(());
    for fail in [false, true, false] {
        let resource = saved.clone();
        let (tx, rx) = mpsc::channel();
        let monitor = SessionMonitor::spawn(
            move || drop(resource),
            move |_| {
                tx.send(Class::thread_name()?).unwrap();
                if fail {
                    return Err(crate::Error::Invalid("simulated registration failure"));
                }
                Ok(((), ()))
            },
        );
        let name = rx.recv().unwrap();
        assert_eq!(monitor.is_err(), fail);
        drop(monitor);
        assert!(!registered(&name)?);
        assert_eq!(Arc::strong_count(&saved), 1);
    }
    Ok(())
}

#[test]
fn unwinding_recovery_cannot_escape_the_window_procedure() -> Result<()> {
    let (monitor, address) = SessionMonitor::spawn(
        || std::panic::resume_unwind(Box::new(())),
        |window| Ok(((), window.hwnd.0.addr())),
    )?;
    let hwnd = HWND(std::ptr::without_provenance_mut(address));
    assert_eq!(send(hwnd, WM_ENDSESSION, 1, 0), 0);
    assert_eq!(send(hwnd, WM_QUERYENDSESSION, 0, 0), 1);
    drop(monitor);
    Ok(())
}
