//! A private, non-inheritable job. Closing its last handle kills the entire tree.

use crate::{
    Error, Result,
    native::{bytes, handle},
};
use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HANDLE,
    System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    },
};

#[must_use]
pub struct JobObject(OwnedHandle);

impl JobObject {
    /// # Errors
    /// Returns the creation or limit error. No unconfigured job escapes.
    pub fn new() -> Result<Self> {
        // SAFETY: A null name creates an independent job with default non-inheritable security.
        let raw = unsafe { CreateJobObjectW(None, None)? };
        // SAFETY: The new job is ours and requires one CloseHandle.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw.0) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: The class, initialized structure and byte count agree. Job owns raw.
        unsafe {
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                bytes::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()?,
            )?;
        };
        Ok(job)
    }

    pub(crate) fn raw(&self) -> HANDLE {
        handle(&self.0)
    }

    /// # Errors
    /// Returns the system error if termination could not be requested.
    pub fn terminate(&self, code: u32) -> Result<()> {
        // SAFETY: The job handle is live for the entire call.
        unsafe { TerminateJobObject(self.raw(), code)? };
        Ok(())
    }

    /// # Errors
    /// Propagates accounting query failures.
    pub fn active_processes(&self) -> Result<u32> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: Writable storage has the exact size and alignment for this query class.
        unsafe {
            QueryInformationJobObject(
                Some(self.raw()),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                bytes::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>()?,
                None,
            )?;
        };
        Ok(info.ActiveProcesses)
    }

    /// Blocking restart barrier. Call after stopping launches and waiting on the child.
    ///
    /// # Errors
    /// A timeout or failed accounting query must block replacement.
    pub fn wait_empty(&self, timeout: Duration) -> Result<()> {
        let start = Instant::now();
        while self.active_processes()? != 0 {
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Err(Error::Timeout("empty job"));
            }
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
        Ok(())
    }
}
