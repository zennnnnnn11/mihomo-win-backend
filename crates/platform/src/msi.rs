//! Immediate MSI action. Generate the private property once before script generation.

use windows::{
    Win32::System::{
        ApplicationInstallationAndServicing::{MSIHANDLE, MsiSetPropertyW},
        Com::CoCreateGuid,
    },
    core::{PCWSTR, w},
};

// SAFETY: Unique export in the packaging DLL, matching MSI's UINT __stdcall ABI.
#[unsafe(export_name = "ClearwayTransaction")]
extern "system" fn transaction(session: MSIHANDLE) -> u32 {
    const FAILURE: u32 = 1603;
    match std::panic::catch_unwind(|| {
        // SAFETY: CoCreateGuid returns a value and requires no COM apartment.
        let Ok(id) = (unsafe { CoCreateGuid() }) else {
            return FAILURE;
        };
        let Ok(value) = crate::native::wide(format!("{:032x}", id.to_u128())) else {
            return FAILURE;
        };
        // SAFETY: MSI lends its active session for this call. Both strings are
        // terminated and remain live until the property value has been copied.
        unsafe { MsiSetPropertyW(session, w!("ClearwayTransaction"), PCWSTR(value.as_ptr())) }
    }) {
        Ok(status) => status,
        Err(payload) => {
            std::mem::forget(payload);
            FAILURE
        }
    }
}
