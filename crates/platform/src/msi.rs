//! Immediate MSI action. Generate the private property once before script generation.

use windows::{
    Win32::System::{
        ApplicationInstallationAndServicing::{
            MSIHANDLE, MsiDatabaseOpenViewW, MsiGetActiveDatabase, MsiSetPropertyW, MsiViewExecute,
        },
        Com::CoCreateGuid,
    },
    core::{Owned, PCWSTR, w},
};

// SAFETY: Unique export in the packaging DLL, matching MSI's UINT __stdcall ABI.
#[unsafe(export_name = "MeridianTransaction")]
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
        unsafe { MsiSetPropertyW(session, w!("MeridianTransaction"), PCWSTR(value.as_ptr())) }
    }) {
        Ok(status) => status,
        Err(payload) => {
            std::mem::forget(payload);
            FAILURE
        }
    }
}

// SAFETY: Unique synchronous MSI entry point. The query contains only
// authored identifiers. No property or command-line text enters the SQL.
#[unsafe(export_name = "MeridianDesktop")]
extern "system" fn desktop(session: MSIHANDLE) -> u32 {
    const FAILURE: u32 = 1603;
    match std::panic::catch_unwind(|| {
        let query = w!(
            "INSERT INTO `Shortcut` (`Shortcut`,`Directory_`,`Name`,`Component_`,`Target`,`Icon_`,`WkDir`) VALUES ('DesktopLink','DesktopFolder','Meridian','DesktopApp','Meridian','Meridian.ico','AppDir') TEMPORARY"
        );
        // SAFETY: MSI owns the session for the duration of this immediate action.
        let db = unsafe { MsiGetActiveDatabase(session) };
        if db.is_invalid() {
            return FAILURE;
        }
        // SAFETY: The valid database handle requires one MsiCloseHandle.
        let db = unsafe { Owned::new(db) };
        let mut view = MSIHANDLE::default();
        // SAFETY: The database stays live, the query is static and the output is writable.
        let result = unsafe { MsiDatabaseOpenViewW(*db, query, &raw mut view) };
        if result != 0 {
            return result;
        }
        // SAFETY: Successful open transfers one close obligation to this owner.
        let view = unsafe { Owned::new(view) };
        // SAFETY: The view has no parameter markers, so a null record is valid.
        unsafe { MsiViewExecute(*view, MSIHANDLE::default()) }
    }) {
        Ok(status) => status,
        Err(payload) => {
            std::mem::forget(payload);
            FAILURE
        }
    }
}
