use crate::Result;
use std::{cell::Cell, panic::catch_unwind};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::NIN_SELECT,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, EndMenu, RegisterClassW,
                RegisterWindowMessageW, UnregisterClassW, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
                WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW,
                WS_POPUP,
            },
        },
    },
    core::{PCWSTR, w},
};

pub(super) const CALLBACK: u32 = WM_APP + 1;
pub(super) const CANCEL: u32 = WM_APP + 2;
const KEY_SELECT: u32 = NIN_SELECT | 1;

// One top-level window per worker. No application pointer crosses the ABI.
// Defer Shell and menu work until after DispatchMessage, including reentrant sends.
thread_local! {
    static RESTART:Cell<u32>=const {Cell::new(0)};
    static RESET:Cell<bool>=const {Cell::new(false)};
    static CLICK:Cell<Option<Click>>=const {Cell::new(None)};
}

pub(super) enum Click {
    Open,
    Menu(Option<POINT>),
}
pub(super) fn take_click() -> Option<Click> {
    CLICK.take()
}
pub(super) fn restarted() -> bool {
    RESET.take()
}

fn clicked(wparam: WPARAM, lparam: LPARAM) {
    let [lo, hi, id_low, id_high, ..] = lparam.0.to_le_bytes();
    let msg = u32::from(u16::from_le_bytes([lo, hi]));
    let icon_id = u16::from_le_bytes([id_low, id_high]);
    match msg {
        NIN_SELECT | KEY_SELECT | WM_LBUTTONUP | WM_LBUTTONDBLCLK => CLICK.set(Some(Click::Open)),
        WM_CONTEXTMENU => {
            let [x_low, x_high, y_low, y_high, ..] = wparam.0.to_le_bytes();
            let x = i32::from(i16::from_le_bytes([x_low, x_high]));
            let y = i32::from(i16::from_le_bytes([y_low, y_high]));
            CLICK.set(Some(Click::Menu(
                ((x, y) != (-1, -1)).then_some(POINT { x, y }),
            )));
        }
        // Legacy callback layout has only the event in lParam. Version 4 also
        // puts the icon ID in HIWORD and supplies WM_CONTEXTMENU separately.
        WM_RBUTTONUP if icon_id == 0 => {
            CLICK.set(Some(Click::Menu(None)));
        }
        _ => {}
    }
}
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match catch_unwind(|| {
        match msg {
            WM_CLOSE => {}
            CANCEL => {
                // SAFETY: Cancels only this thread's current modal menu.
                let _ = unsafe { EndMenu() };
            }
            CALLBACK => clicked(wp, lp),
            value if value != 0 && value == RESTART.get() => RESET.set(true),
            // SAFETY: All arguments are forwarded unchanged from User32.
            _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
        LRESULT(0)
    }) {
        Ok(result) => result,
        Err(payload) => {
            std::mem::forget(payload);
            LRESULT(0)
        }
    }
}

struct Class {
    module: HINSTANCE,
    name: Vec<u16>,
}
impl Drop for Class {
    fn drop(&mut self) {
        // SAFETY: Window was destroyed first or creation failed. Its class
        // name remains terminated and the module is the process executable.
        let _ = unsafe { UnregisterClassW(PCWSTR(self.name.as_ptr()), Some(self.module)) };
    }
}
pub(super) struct Window {
    pub(super) hwnd: HWND,
    _class: Class,
}
impl Window {
    pub(super) fn new(name: Vec<u16>) -> Result<Self> {
        if name.last() != Some(&0) {
            return Err(crate::Error::Invalid("tray window class"));
        }
        // SAFETY: Static terminated literal names Explorer's registered broadcast.
        let restart = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if restart == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        RESTART.set(restart);
        // SAFETY: Null selects a borrowed handle to this executable.
        let module = unsafe { GetModuleHandleW(None)? }.into();
        let definition = WNDCLASSW {
            hInstance: module,
            lpfnWndProc: Some(procedure),
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: The caller supplies the terminated Activation class, and a
        // static ABI-compatible window procedure. No borrowed creation state.
        if unsafe { RegisterClassW(&raw const definition) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let class = Class { module, name };
        // SAFETY: Registered class and module are retained throughout the HWND's
        // lifetime. Hidden top-level owner receives broadcasts unlike HWND_MESSAGE.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(class.name.as_ptr()),
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(module),
                None,
            )?
        };
        Ok(Self {
            hwnd,
            _class: class,
        })
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: Sole owner on the creating thread. The class outlives destruction.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_four_decodes_the_low_word_and_signed_anchor() {
        let notify = |event: u32| {
            let packed = isize::try_from((1 << 16) | event).unwrap();
            clicked(WPARAM(0x0014_fff6), LPARAM(packed));
            take_click()
        };
        for event in [WM_LBUTTONUP, WM_LBUTTONDBLCLK, NIN_SELECT, KEY_SELECT] {
            assert!(matches!(notify(event), Some(Click::Open)));
        }
        assert!(matches!(
            notify(WM_CONTEXTMENU),
            Some(Click::Menu(Some(POINT { x: -10, y: 20 })))
        ));
        assert!(notify(WM_RBUTTONUP).is_none());
        clicked(WPARAM(1), LPARAM(isize::try_from(WM_RBUTTONUP).unwrap()));
        assert!(matches!(take_click(), Some(Click::Menu(None))));
    }
}
