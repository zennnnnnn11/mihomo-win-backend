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
