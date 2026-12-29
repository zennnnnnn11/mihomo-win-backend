//! Safe Win32 resource owners and Windows integration adapters.

#![cfg(windows)]

pub use mihomo_contract::windows as status;

pub mod autostart;
#[cfg(feature = "burn")]
mod burn;
pub mod firewall;
pub mod job;
pub mod loopback;
pub mod monitor;
#[cfg(feature = "msi")]
mod msi;
mod native;
pub mod paths;
pub mod pipe;
pub mod process;
pub mod proxy;
pub mod scm;
pub mod single_instance;
pub mod tray;

/// Restore the borrowed desktop window to its previous placement.
pub fn restore_window(window: &impl raw_window_handle::HasWindowHandle) {
    use raw_window_handle::RawWindowHandle;
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SW_RESTORE, ShowWindowAsync},
    };
    if let Ok(handle) = window.window_handle()
        && let RawWindowHandle::Win32(native) = handle.as_raw()
    {
        let hwnd = HWND(native.hwnd.get() as *mut _);
        // SAFETY: The window handle is borrowed through this call. The command
        // contains no pointers and Windows owns its asynchronous delivery.
        let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
    }
}

#[cfg(test)]
mod vm;

pub type Result<T> = std::result::Result<T, Error>;

/// Whether Windows permits client-area animations. Fail closed for accessibility.
#[must_use]
pub fn client_animations_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    let mut enabled = windows::core::BOOL::default();
    // SAFETY: This read-only action synchronously writes one BOOL to the aligned,
    // live output variable. It does not retain the pointer. Both flags are zero.
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
        )
    };
    result.is_ok() && enabled.as_bool()
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Windows API failed: {0}")]
    Windows(#[from] windows::core::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid proxy journal: {0}")]
    Journal(#[from] serde_json::Error),
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("access denied: {0}")]
    Denied(&'static str),
    #[error("conflict: {0}")]
    Conflict(&'static str),
    #[error("verification failed: {0}")]
    Verification(&'static str),
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    #[error("Windows value is too large")]
    TooLarge(#[from] std::num::TryFromIntError),
}
