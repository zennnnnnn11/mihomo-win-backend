//! A hidden top-level window for the interactive backend only. The service
//! continues to use Monitor directly and gets its shutdown controls from SCM.

use super::{Events, Monitor};
use crate::{Result, native};
use std::{
    cell::Cell,
    os::windows::io::{FromRawHandle, OwnedHandle},
    panic::catch_unwind,
    sync::{Arc, mpsc},
    thread,
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WAIT_FAILED, WAIT_OBJECT_0, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{CreateEventW, INFINITE, SetEvent},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG,
            MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
            RegisterClassW, UnregisterClassW, WM_CLOSE, WM_ENDSESSION, WM_QUERYENDSESSION, WM_QUIT,
            WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
    core::PCWSTR,
};

struct Handler {
    window: HWND,
    recover: Box<dyn FnOnce()>,
}

// Exactly one window on this dedicated thread. No Rust pointers in messages
// or GWLP_USERDATA. Creation and destruction can themselves call the procedure.
thread_local! {
    static HANDLER: Cell<Option<Handler>> = const { Cell::new(None) };
}

fn end_session(window: HWND) {
    let _ = HANDLER.try_with(|slot| {
        if let Some(handler) = slot.take() {
            if handler.window == window {
                // Take before calling out. Even a nested message cannot reenter recovery.
                (handler.recover)();
            } else {
                slot.set(Some(handler));
            }
        }
    });
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0
                && let Err(payload) = catch_unwind(|| end_session(window))
            {
                // No unwind across the system ABI. Even dropping an arbitrary
                // panic payload can panic again.
                std::mem::forget(payload);
            }
            LRESULT(0)
        }
        // Only the owning thread's teardown may destroy this hidden window.
        WM_CLOSE => LRESULT(0),
        // SAFETY: Forward the unmodified arguments supplied by User32.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

struct Class {
    instance: HINSTANCE,
    name: Vec<u16>,
}

impl Class {
    fn thread_name() -> Result<Vec<u16>> {
        native::wide(format!("Mihomo.Session.{:?}", thread::current().id()))
    }

    fn register() -> Result<Self> {
        // SAFETY: Null selects the process executable. Its handle is borrowed.
        let instance = unsafe { GetModuleHandleW(None)? }.into();
        let name = Self::thread_name()?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: PCWSTR(name.as_ptr()),
            ..WNDCLASSW::default()
        };
        // SAFETY: The name is terminated and the system-ABI procedure is static.
        if unsafe { RegisterClassW(&raw const class) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Self { instance, name })
    }
}

impl Drop for Class {
    fn drop(&mut self) {
        let name = PCWSTR(self.name.as_ptr());
        // SAFETY: The sole window is gone or failed to create. The registered
        // name and module remain live until after this call.
        if let Err(error) = unsafe { UnregisterClassW(name, Some(self.instance)) } {
            tracing::error!(%error, "session window class cleanup failed");
        }
    }
}

struct Window {
    hwnd: HWND,
    _class: Class,
}

impl Window {
    fn create(recover: impl FnOnce() + 'static) -> Result<Self> {
        let class = Class::register()?;
        // SAFETY: We own the registered class and provide no borrowed creation
        // data. No parent or WS_VISIBLE. HWND_MESSAGE would miss broadcasts.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                PCWSTR(class.name.as_ptr()),
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(class.instance),
                None,
            )?
        };
        let window = Self {
            hwnd,
            _class: class,
        };
        HANDLER.set(Some(Handler {
            window: hwnd,
            recover: Box::new(recover),
        }));
        Ok(window)
    }

    fn pump(&self, stop: &OwnedHandle) -> Result<()> {
        let handles = [native::handle(stop)];
        loop {
            // SAFETY: The event stays open throughout the wait. Recheck it
            // between messages, including when there is already unread input.
            match unsafe {
                MsgWaitForMultipleObjectsEx(
                    Some(&handles),
                    INFINITE,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            } {
                WAIT_OBJECT_0 => return Ok(()),
                WAIT_FAILED => return Err(std::io::Error::last_os_error().into()),
                _ => (),
            }
            let mut msg = MSG::default();
            // SAFETY: Writable local MSG on the owner thread. This also dispatches
            // synchronous sends, even when there is no posted message to remove.
            if unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                if msg.hwnd == self.hwnd && msg.message != WM_TIMER {
                    // SAFETY: Unmodified message for our live window. We install
                    // no timers and never dispatch a message-supplied TIMERPROC.
                    unsafe { DispatchMessageW(&raw const msg) };
                }
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _unused = HANDLER.take();
        // SAFETY: This non-Send owner runs on the creator thread, before Class drops.
        if let Err(error) = unsafe { DestroyWindow(self.hwnd) } {
            tracing::error!(%error, "session window cleanup failed");
        }
    }
}

/// Owns the interactive session's power, network and end-session registrations.
#[must_use]
pub struct SessionMonitor {
    stop: Arc<OwnedHandle>,
    thread: Option<thread::JoinHandle<()>>,
}

impl SessionMonitor {
    /// Run `recover` once, synchronously on the window thread when Windows
    /// confirms session end. It must finish promptly without waiting on the caller.
    ///
    /// # Errors
    /// Fails if the thread, window or any notification registration fails.
    pub fn start(recover: impl FnOnce() + Send + 'static) -> Result<(Self, Events)> {
        Self::spawn(recover, |_| Monitor::register())
    }

    // Keep the registration on this thread and send only its receiver back.
    fn spawn<G, T: Send + 'static>(
        recover: impl FnOnce() + Send + 'static,
        register: impl FnOnce(&Window) -> Result<(G, T)> + Send + 'static,
    ) -> Result<(Self, T)> {
        // SAFETY: Private manual-reset event, initially nonsignaled, no borrowed data.
        let event = unsafe { CreateEventW(None, true, false, None)? };
        // SAFETY: Transfer the one newly created kernel handle to its sole owner.
        let stop = Arc::new(unsafe { OwnedHandle::from_raw_handle(event.0) });
        let wait = stop.clone();
        let (ready, rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("mihomo-session".into())
            .spawn(move || {
                let setup = Window::create(recover).and_then(|window| {
                    let (monitor, events) = register(&window)?;
                    Ok((monitor, events, window))
                });
                match setup {
                    Ok((_monitor, events, window)) => {
                        if ready.send(Ok(events)).is_ok()
                            && let Err(error) = window.pump(&wait)
                        {
                            tracing::error!(%error, "session message loop failed");
                        }
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                    }
                }
            })?;
        let guard = Self {
            stop,
            thread: Some(thread),
        };
        let events = rx.recv().map_err(std::io::Error::other)??;
        Ok((guard, events))
    }
}

impl Drop for SessionMonitor {
    fn drop(&mut self) {
        // SAFETY: Both threads retain this event. Signaling needs neither a
        // synchronous window send nor a free slot in the message queue.
        if let Err(error) = unsafe { SetEvent(native::handle(&*self.stop)) } {
            tracing::error!(%error, "session stop signal failed");
            return;
        }
        if let Some(worker) = self.thread.take()
            && worker.thread().id() != thread::current().id()
            && worker.join().is_err()
        {
            tracing::error!("session monitor thread failed");
        }
    }
}

#[cfg(test)]
mod tests;
