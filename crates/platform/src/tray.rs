//! Native notification area. Only the worker owns User32 and GDI resources.
mod icon;
mod menu;
mod window;

use crate::{Error, Result, native, single_instance::Activation};
use icon::Icon;
use mihomo_contract::config::RoutingMode;
use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
use tokio::sync::mpsc::UnboundedSender;
use window::{Click, Window};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM},
    System::Threading::{CreateEventW, INFINITE, SetEvent},
    UI::{
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
            NIM_SETVERSION, NOTIFY_ICON_DATA_FLAGS, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4,
            NOTIFYICONDATAW, NOTIFYICONDATAW_0, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
            PeekMessageW, PostMessageW, QS_ALLINPUT, WM_QUIT,
        },
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Registered(bool),
    Show,
    Proxy(bool),
    Tun(bool),
    Route(RoutingMode),
    Apply,
    /// Close the desktop only. Installer maintenance also uses this path.
    Exit,
    StopAndExit,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub tooltip: String,
    pub proxy: bool,
    pub tun: TunItem,
    pub mode: RoutingMode,
    pub pending: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TunItem {
    pub checked: bool,
    pub pending: bool,
}

impl TunItem {
    #[must_use]
    pub fn action(self) -> Action {
        Action::Tun(!self.checked)
    }
}

fn tip(text: &str) -> [u16; 128] {
    let mut buffer = [0; 128];
    let mut pos = 0;
    for ch in text.chars() {
        if ch == '\0' || pos + ch.len_utf16() >= buffer.len() {
            break;
        }
        pos += ch.encode_utf16(&mut buffer[pos..]).len();
    }
    buffer
}

struct Registration {
    window: Window,
    icon: Icon,
    dpi: u32,
    tip: [u16; 128],
}
impl Registration {
    fn notify(&self, operation: NOTIFY_ICON_MESSAGE, flags: NOTIFY_ICON_DATA_FLAGS) -> Result<()> {
        let data = NOTIFYICONDATAW {
            cbSize: native::bytes::<NOTIFYICONDATAW>()?,
            hWnd: self.window.hwnd,
            uID: window::ICON_ID.into(),
            uFlags: flags | NIF_SHOWTIP,
            uCallbackMessage: window::CALLBACK,
            hIcon: self.icon.0,
            szTip: self.tip,
            Anonymous: NOTIFYICONDATAW_0 {
                uVersion: NOTIFYICON_VERSION_4,
            },
            ..Default::default()
        };
        // SAFETY: Both resources and the inline terminated tooltip remain
        // live for this synchronous call. Shell copies the notification data.
        if unsafe { Shell_NotifyIconW(operation, &raw const data) }.as_bool() {
            Ok(())
        } else {
            Err(Error::Verification("notification area"))
        }
    }
    fn rescale(&mut self) -> Result<bool> {
        let dpi = self.window.dpi();
        if dpi != self.dpi {
            let icon = Icon::new(dpi)?;
            self.icon = icon;
            self.dpi = dpi;
            return Ok(true);
        }
        Ok(false)
    }
    fn install(&self) -> Result<()> {
        self.notify(NIM_ADD, NIF_TIP | NIF_ICON | NIF_MESSAGE)?;
        self.notify(NIM_SETVERSION, NOTIFY_ICON_DATA_FLAGS::default())
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        let _ = self.notify(NIM_DELETE, NOTIFY_ICON_DATA_FLAGS::default());
    }
}

struct Shared {
    changed: OwnedHandle,
    stop: AtomicBool,
    state: Mutex<Summary>,
}
impl Shared {
    fn wake(&self) {
        // SAFETY: Shared owns the event throughout this call.
        let _ = unsafe { SetEvent(native::handle(&self.changed)) };
    }
    fn summary(&self) -> Summary {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}
#[derive(Clone)]
pub struct Updater(Arc<Shared>);
impl Updater {
    /// Coalesce confirmed state changes without waking for identical snapshots.
    pub fn update(&self, state: Summary) {
        let mut current = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *current != state {
            *current = state;
            drop(current);
            self.0.wake();
        }
    }
}

/// Dropping this guard stops and joins the owner thread, including an open menu.
pub struct Tray {
    shared: Arc<Shared>,
    hwnd: HWND,
    worker: Option<thread::JoinHandle<()>>,
}
impl Tray {
    /// Start a native tray for a primary instance.
    ///
    /// # Errors
    /// Returns event, thread or window creation failures.
    pub fn start(activation: Arc<Activation>, actions: UnboundedSender<Action>) -> Result<Self> {
        // SAFETY: Unnamed auto-reset event with no inherited security attributes.
        let raw = unsafe { CreateEventW(None, false, false, None)? };
        // SAFETY: Fresh owned event transferred exactly once.
        let changed = unsafe { OwnedHandle::from_raw_handle(raw.0) };
        let shared = Arc::new(Shared {
            changed,
            stop: AtomicBool::new(false),
            state: Mutex::new(Summary {
                tooltip: "Meridian · 正在连接".into(),
                ..Default::default()
            }),
        });
        let owner = shared.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("meridian-tray".into())
            .spawn(move || {
                let result = run(&activation, &owner, &actions, &send);
                if let Err(error) = result {
                    tracing::error!(%error,"tray unavailable");
                    let _ = send.try_send(Err(error));
                }
            })?;
        match receive
            .recv()
            .unwrap_or(Err(Error::Verification("tray worker")))
        {
            Ok(address) => Ok(Self {
                shared,
                hwnd: HWND(address as *mut _),
                worker: Some(worker),
            }),
            Err(error) => {
                let _ = worker.join();
                Err(error)
            }
        }
    }
    #[must_use]
    pub fn updater(&self) -> Updater {
        Updater(self.shared.clone())
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // SAFETY: Pointer-free notification to dismiss a nested menu on its
        // owner thread. A destroyed HWND needs no cancellation.
        let _ = unsafe {
            PostMessageW(
                Some(self.hwnd),
                window::CANCEL,
                WPARAM::default(),
                LPARAM::default(),
            )
        };
        self.shared.wake();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(
    activation: &Activation,
    shared: &Shared,
    actions: &UnboundedSender<Action>,
    ready: &mpsc::SyncSender<Result<usize>>,
) -> Result<()> {
    let window = Window::new(activation.class.clone())?;
    let dpi = window.dpi();
    let mut registration = Registration {
        window,
        dpi,
        icon: Icon::new(dpi)?,
        tip: tip(&shared.summary().tooltip),
    };
    let hwnd = registration.window.hwnd;
    let mut installed = registration.install().is_ok();
    if ready.send(Ok(hwnd.0 as usize)).is_err() {
        return Ok(());
    }
    let handles = [
        native::handle(&shared.changed),
        native::handle(&activation.event),
        native::handle(&activation.maintenance),
    ];
    let emit = |action| {
        let _ = actions.send(action);
    };
    if installed {
        emit(Action::Registered(true));
    }
    let mut retries = 0;
    while !shared.stop.load(Ordering::Acquire) {
        let timeout = if installed || retries >= 5 {
            INFINITE
        } else {
            1000
        };
        // SAFETY: The borrowed kernel events outlive the pump. INPUTAVAILABLE
        // also wakes for messages already inspected by a nested menu loop.
        let wake = unsafe {
            MsgWaitForMultipleObjectsEx(Some(&handles), timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        match wake {
            WAIT_FAILED => return Err(std::io::Error::last_os_error().into()),
            WAIT_OBJECT_0 => {
                let next = tip(&shared.summary().tooltip);
                if next != registration.tip {
                    registration.tip = next;
                    if installed {
                        installed = registration.notify(NIM_MODIFY, NIF_TIP).is_ok();
                    }
                }
            }
            WAIT_TIMEOUT => {}
            signal if signal.0 == WAIT_OBJECT_0.0 + 1 => emit(Action::Show),
            signal if signal.0 == WAIT_OBJECT_0.0 + 2 => {
                emit(Action::Exit);
            }
            _ => {
                let mut message = MSG::default();
                // SAFETY: MSG is writable and belongs to this thread's queue.
                if unsafe { PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                    if message.message == WM_QUIT {
                        break;
                    }
                    // SAFETY: The retrieved message is unmodified.
                    unsafe { DispatchMessageW(&raw const message) };
                }
            }
        }
        while let Some(click) = window::take_click() {
            match click {
                Click::Open => emit(Action::Show),
                Click::Menu(point) => {
                    if let Ok(Some(action)) = menu::show(hwnd, &shared.summary(), point) {
                        emit(action);
                    }
                }
            }
        }
        let reinstall = window::restarted() || wake == WAIT_TIMEOUT;
        let resized = (window::rescale() || reinstall) && registration.rescale().unwrap_or(false);
        if resized && installed && !reinstall {
            installed = registration.notify(NIM_MODIFY, NIF_ICON).is_ok();
        }
        if reinstall {
            let _ = registration.notify(NIM_DELETE, NOTIFY_ICON_DATA_FLAGS::default());
            installed = registration.install().is_ok();
            if installed {
                retries = 0;
                emit(Action::Registered(true));
            } else {
                retries += 1;
                if retries == 5 {
                    // Keep listening for activation and TaskbarCreated even
                    // when Explorer is absent for a prolonged period.
                    emit(Action::Registered(false));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tooltip_terminates_without_splitting_surrogates() {
        let prefix = "中".repeat(125);
        let result = tip(&format!("{prefix}🌍abc"));
        assert_eq!(
            String::from_utf16(&result[..127]).unwrap(),
            format!("{prefix}🌍")
        );
        assert_eq!(result[127], 0);
        assert_eq!(tip(&format!("{prefix}x🌍"))[126], 0);
        assert_eq!(tip("ok\0bad")[2], 0);
    }

    #[test]
    #[ignore = "native notification area, VM only with MIHOMO_VM_OS_TESTS=1"]
    fn native_tray_activation_and_cleanup() {
        assert_eq!(std::env::var("MIHOMO_VM_OS_TESTS").as_deref(), Ok("1"));
        let name = format!("Meridian.VM.{}", std::process::id());
        let primary = Arc::new(Activation::claim(&name, false).unwrap().unwrap());
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let tray = Tray::start(primary, sender).unwrap();
        tray.updater().update(Summary {
            tooltip: "Meridian · VM".into(),
            ..Default::default()
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let wait = std::time::Duration::from_secs(8);
            assert_eq!(
                tokio::time::timeout(wait, receiver.recv()).await.unwrap(),
                Some(Action::Registered(true))
            );
            // Replay only to this test HWND, never broadcast to the desktop.
            // SAFETY: The message name is a static terminated literal.
            let message = unsafe {
                windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(windows::core::w!(
                    "TaskbarCreated"
                ))
            };
            assert_ne!(message, 0);
            // SAFETY: The local tray owns the HWND, with no pointer parameters.
            unsafe {
                PostMessageW(
                    Some(tray.hwnd),
                    message,
                    WPARAM::default(),
                    LPARAM::default(),
                )
                .unwrap();
            }
            assert_eq!(
                tokio::time::timeout(wait, receiver.recv()).await.unwrap(),
                Some(Action::Registered(true))
            );
            assert!(Activation::claim(&name, false).unwrap().is_none());
            assert_eq!(
                tokio::time::timeout(std::time::Duration::from_secs(5), receiver.recv())
                    .await
                    .unwrap(),
                Some(Action::Show)
            );
        });
        drop(tray);
        assert!(Activation::claim(&name, true).unwrap().is_some());
    }
}
