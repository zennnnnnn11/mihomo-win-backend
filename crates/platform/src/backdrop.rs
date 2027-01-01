//! Read-only probes for the GPUI Windows system backdrop.
use crate::{Error, Result};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::LazyLock;
use tokio::sync::watch;
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{AccessibilitySettings, UISettings},
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::HWND,
        Graphics::Dwm::{
            DWMSBT_AUTO, DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DwmGetWindowAttribute,
        },
        System::SystemInformation::OSVERSIONINFOW,
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{
                GetSystemMetrics, SM_REMOTESESSION, SPI_GETHIGHCONTRAST,
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
            },
        },
    },
};

fn build_number() -> Result<u32> {
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: u32::try_from(size_of::<OSVERSIONINFOW>())?,
        ..Default::default()
    };
    // SAFETY: The size-tagged version struct is writable for this synchronous query.
    unsafe { RtlGetVersion(&raw mut version) }.ok()?;
    Ok(version.dwBuildNumber)
}

/// Immutable inputs to GPUI 0.3.0's DWM path.
#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    pub build: Option<u32>,
    pub direct_composition: bool,
}

impl Capabilities {
    #[must_use]
    pub fn supports_system_backdrop(self) -> bool {
        self.direct_composition && self.build.is_some_and(|build| build >= 22_621)
    }
}

static CAPABILITIES: LazyLock<Capabilities> = LazyLock::new(|| Capabilities {
    build: build_number()
        .inspect_err(|error| tracing::warn!(%error, "Windows build unavailable"))
        .ok(),
    // Match GPUI's startup parsing exactly, including case.
    direct_composition: !std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION")
        .is_ok_and(|value| value == "true" || value == "1"),
});

/// Unlike the build, these settings can change during the lifetime of a window.
#[derive(Clone, Copy, Debug)]
pub struct Session {
    pub capabilities: Capabilities,
    pub high_contrast: bool,
    pub remote: bool,
    pub transparency: bool,
}

/// # Errors
/// Returns an error if Windows cannot report the current accessibility or effects policy.
pub fn session() -> Result<Session> {
    let size = u32::try_from(size_of::<HIGHCONTRASTW>())?;
    let mut contrast = HIGHCONTRASTW {
        cbSize: size,
        ..Default::default()
    };
    // SAFETY: SPI_GETHIGHCONTRAST writes only to the sized, live struct for this call.
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            size,
            Some((&raw mut contrast).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
        )
    }?;
    let high_contrast = contrast.dwFlags.contains(HCF_HIGHCONTRASTON);
    // SAFETY: This metric is a synchronous value query with no pointers.
    let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
    Ok(Session {
        capabilities: *CAPABILITIES,
        high_contrast,
        remote,
        transparency: !high_contrast && !remote && UISettings::new()?.AdvancedEffectsEnabled()?,
    })
}

/// GPUI only delivers an appearance change if the light/dark theme changes.
/// Coalesce independent `WinRT` notifications and re-read both settings on the UI thread.
pub struct Changes {
    effects: Option<(UISettings, i64)>,
    contrast: Option<(AccessibilitySettings, i64)>,
    receiver: watch::Receiver<()>,
}

impl Changes {
    /// Wait for a settings notification. Returns false if no source is available.
    pub async fn changed(&mut self) -> bool {
        self.receiver.changed().await.is_ok()
    }
}

#[must_use]
pub fn observe_changes() -> Changes {
    let (tx, receiver) = watch::channel(());
    let notify = tx.clone();
    let effects = UISettings::new()
        .and_then(|settings| {
            let token =
                settings.AdvancedEffectsEnabledChanged(&TypedEventHandler::new(move |_, _| {
                    notify.send_replace(());
                    Ok(())
                }))?;
            Ok((settings, token))
        })
        .inspect_err(|error| tracing::debug!(%error, "Effects notifications unavailable"))
        .ok();
    let contrast = AccessibilitySettings::new()
        .and_then(|settings| {
            let token = settings.HighContrastChanged(&TypedEventHandler::new(move |_, _| {
                tx.send_replace(());
                Ok(())
            }))?;
            Ok((settings, token))
        })
        .inspect_err(|error| tracing::debug!(%error, "High contrast notifications unavailable"))
        .ok();
    Changes {
        effects,
        contrast,
        receiver,
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        if let Some((settings, token)) = self.effects.take()
            && let Err(error) = settings.RemoveAdvancedEffectsEnabledChanged(token)
        {
            tracing::warn!(%error, "Could not remove effects notification");
        }
        if let Some((settings, token)) = self.contrast.take()
            && let Err(error) = settings.RemoveHighContrastChanged(token)
        {
            tracing::warn!(%error, "Could not remove high contrast notification");
        }
    }
}

/// Verify the live window after GPUI's infallible setter, before exposing any alpha.
///
/// # Errors
/// Returns an error for a missing or non-Win32 handle or a failed DWM query.
pub fn mica_applied(window: &impl HasWindowHandle) -> Result<bool> {
    let handle = window
        .window_handle()
        .map_err(|_| Error::Invalid("window handle"))?;
    let RawWindowHandle::Win32(native) = handle.as_raw() else {
        return Err(Error::Invalid("Win32 window handle"));
    };
    let hwnd = HWND(native.hwnd.get() as *mut _);
    let mut kind = DWMSBT_AUTO;
    let size = u32::try_from(size_of_val(&kind))?;
    // SAFETY: The HWND is borrowed for the call. The output is a writable
    // DWM_SYSTEMBACKDROP_TYPE with its exact byte size. No pointer escapes.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw mut kind).cast(),
            size,
        )
    }?;
    Ok(kind == DWMSBT_MAINWINDOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_requires_22h2_and_direct_composition() {
        for (build, supported) in [
            (None, false),
            (Some(19_045), false),
            (Some(22_000), false),
            (Some(22_620), false),
            (Some(22_621), true),
            (Some(26_100), true),
        ] {
            for direct_composition in [false, true] {
                let caps = Capabilities {
                    build,
                    direct_composition,
                };
                assert_eq!(
                    caps.supports_system_backdrop(),
                    supported && direct_composition
                );
            }
        }
    }
}
