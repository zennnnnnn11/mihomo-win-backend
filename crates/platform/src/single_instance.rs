//! Thread-affine ownership of a session-local named mutex.

use crate::{Error, Result, native::wide};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
        System::Threading::{CreateMutexW, ReleaseMutex},
    },
    core::{Owned, PCWSTR},
};

#[must_use]
pub struct SingleInstance(Owned<HANDLE>);

impl SingleInstance {
    /// Acquire the mutex on the calling thread. Keep the guard on that thread.
    ///
    /// # Errors
    /// Returns an error for an invalid name or failed creation. A collision returns None.
    pub fn acquire(name: &str) -> Result<Option<Self>> {
        if name.is_empty() || name.contains('\\') {
            return Err(Error::Invalid("mutex leaf name"));
        }
        let name = wide(format!(r"Local\{name}"))?;
        // SAFETY: The UTF-16 name is terminated and no security attributes are borrowed.
        let mutex = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr()))? };
        // SAFETY: Read this thread's last error immediately after creation.
        let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // SAFETY: CreateMutexW returned a new handle, also on an existing object.
        let mutex = unsafe { Owned::new(mutex) };
        if exists {
            return Ok(None);
        }
        Ok(Some(Self(mutex)))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: Owned<HANDLE> is !Send. Only the thread with initial ownership drops this guard.
        if let Err(error) = unsafe { ReleaseMutex(*self.0) } {
            tracing::error!(%error, "failed to release instance mutex");
        }
    }
}

use std::os::windows::io::{FromRawHandle, OwnedHandle};
use windows::Win32::{
    System::Threading::{CreateEventW, SetEvent},
    UI::WindowsAndMessaging::{AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId},
};

/// Shared by the installed desktop and the pre-elevation maintenance client.
pub const DESKTOP_INSTANCE: &str = "Meridian.MihomoBackend";

/// Session-local GUI election and coalescing wake signal. Independent of the
/// backend's thread-affine mutex, so a secondary never needs to open a backend.
pub struct Activation {
    pub(crate) maintenance: OwnedHandle,
    pub(crate) event: OwnedHandle,
    pub(crate) class: Vec<u16>,
}

impl Activation {
    /// Return the primary's guard, or signal the existing primary and return None.
    /// Silent secondary launches do not signal or transfer foreground rights.
    ///
    /// # Errors
    /// Invalid names and kernel event failures are returned to the caller.
    pub fn claim(name: &str, silent: bool) -> Result<Option<Self>> {
        if name.is_empty() || name.contains('\\') || name.encode_utf16().count() > 200 {
            return Err(Error::Invalid("activation name"));
        }
        let leaf = name;
        let class = wide(format!("{name}.Tray"))?;
        let name = wide(format!(r"Local\{name}.Activate"))?;
        // SAFETY: Terminated name, default security, auto-reset, initially clear.
        let raw = unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr()))? };
        // SAFETY: No intervening Windows call since event creation.
        let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // SAFETY: Success always returns an owned handle, including on collision.
        let event = unsafe { OwnedHandle::from_raw_handle(raw.0) };
        if !existing {
            let maintenance = maintenance_event(leaf)?;
            return Ok(Some(Self {
                maintenance,
                event,
                class,
            }));
        }
        if !silent {
            grant_foreground(PCWSTR(class.as_ptr()));
            // SAFETY: event owns raw until this call returns. The signal stays
            // latched even if the primary hasn't started its message pump yet.
            unsafe { SetEvent(raw)? };
        }
        Ok(None)
    }
}

pub(crate) fn maintenance_name(instance: &str, pid: u32) -> Result<Vec<u16>> {
    wide(format!(r"Local\{instance}.Maintenance.{pid}"))
}

fn maintenance_event(instance: &str) -> Result<OwnedHandle> {
    let name = maintenance_name(instance, std::process::id())?;
    // SAFETY: Terminated session-local name, default token DACL, auto-reset.
    let raw = unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr()))? };
    // SAFETY: No intervening Win32 call since successful creation.
    let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: CreateEventW returned one owned handle, also on collision.
    let event = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    if existing {
        return Err(Error::Conflict("maintenance event"));
    }
    Ok(event)
}

fn grant_foreground(class: PCWSTR) {
    // SAFETY: The caller's terminated class name is live for this synchronous lookup.
    let Ok(hwnd) = (unsafe { FindWindowW(class, None) }) else {
        return;
    };
    let mut pid = 0;
    // SAFETY: A stale HWND fails the query. The PID output is writable.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
    if pid != 0 && pid != u32::MAX {
        // SAFETY: Only request a grant for the discovered owner. Windows may
        // decline it, which must not prevent delivery of the wake signal.
        let _ = unsafe { AllowSetForegroundWindow(pid) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::WaitForSingleObject,
    };
    #[test]
    fn maintenance_is_process_scoped_and_independent_of_activation() {
        use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW};
        let name = format!("Meridian.Maintenance.Test.{}", std::process::id());
        let primary = Activation::claim(&name, false).unwrap().unwrap();
        assert!(maintenance_event(&name).is_err());
        let leaf = maintenance_name(&name, std::process::id()).unwrap();
        // SAFETY: Open only this test's process-specific, terminated name.
        let raw = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(leaf.as_ptr())) }.unwrap();
        // SAFETY: Transfer the new handle's close obligation exactly once.
        let signal = unsafe { Owned::new(raw) };
        // SAFETY: The owned handle has EVENT_MODIFY_STATE.
        unsafe { SetEvent(*signal) }.unwrap();
        let check = |event: &OwnedHandle| {
            // SAFETY: The borrowed event lives across the zero-time wait.
            unsafe { WaitForSingleObject(crate::native::handle(event), 0) }
        };
        assert_eq!(check(&primary.event), WAIT_TIMEOUT);
        assert_eq!(check(&primary.maintenance), WAIT_OBJECT_0);
        assert_eq!(check(&primary.maintenance), WAIT_TIMEOUT);
    }
    #[test]
    fn isolated_wake_is_auto_reset_and_silent_launch_is_quiet() {
        let name = format!("Meridian.Test.{}", std::process::id());
        let primary = Activation::claim(&name, false).unwrap().unwrap();
        let read = || {
            // SAFETY: Test owns this isolated event for the entire zero-time wait.
            unsafe { WaitForSingleObject(crate::native::handle(&primary.event), 0) }
        };
        assert!(Activation::claim(&name, true).unwrap().is_none());
        assert_eq!(read(), WAIT_TIMEOUT);
        assert!(Activation::claim(&name, false).unwrap().is_none());
        assert_eq!(read(), WAIT_OBJECT_0);
        assert_eq!(read(), WAIT_TIMEOUT);
        drop(primary);
        assert!(Activation::claim(&name, true).unwrap().is_some());
    }
}
