use super::{Event, Events, Signals, channel};
use crate::{Error, Result};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use windows::Win32::{
    Foundation::HANDLE,
    NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
        NotifyIpInterfaceChange, NotifyRouteChange2,
    },
    Networking::WinSock::AF_UNSPEC,
    System::Power::{
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerRegisterSuspendResumeNotification,
        PowerUnregisterSuspendResumeNotification,
    },
    UI::WindowsAndMessaging::{
        DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL,
        PBT_APMRESUMESUSPEND, PBT_APMSUSPEND,
    },
};

// Windows receives a never-reused opaque cookie. A late callback cannot dereference
// freed storage. Cloning the Arc under the lock also protects an in-flight callback.
static NEXT: AtomicUsize = AtomicUsize::new(1);
static ACTIVE: Mutex<BTreeMap<usize, Arc<Signals>>> = Mutex::new(BTreeMap::new());

fn signals(context: *const c_void) -> Option<Arc<Signals>> {
    ACTIVE.lock().ok()?.get(&context.addr()).cloned()
}

unsafe extern "system" fn power(context: *const c_void, kind: u32, _: *const c_void) -> u32 {
    let event = match kind {
        PBT_APMSUSPEND => Event::Suspended,
        PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND | PBT_APMRESUMECRITICAL => Event::Resumed,
        _ => return 0,
    };
    if let Some(signals) = signals(context) {
        let _ = signals.power.send(event);
    }
    0
}

unsafe extern "system" fn interface(
    context: *const c_void,
    _: *const MIB_IPINTERFACE_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    if let Some(signals) = signals(context) {
        signals.network.notify_one();
    }
}

unsafe extern "system" fn route(
    context: *const c_void,
    _: *const MIB_IPFORWARD_ROW2,
    _: MIB_NOTIFICATION_TYPE,
) {
    if let Some(signals) = signals(context) {
        signals.network.notify_one();
    }
}

/// Keep this guard alive on the registration thread. The event receiver is independently movable.
#[must_use]
pub struct Monitor {
    id: usize,
    parameters: Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>,
    power: Option<HPOWERNOTIFY>,
    network: Vec<HANDLE>,
}

impl Monitor {
    /// # Errors
    /// Registration is all-or-nothing. Earlier registrations unwind on any failure.
    pub fn register() -> Result<(Self, Events)> {
        let (tx, rx) = channel();
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Error::Invalid("notification ID exhaustion"))?;
        let context = std::ptr::without_provenance_mut(id);
        let mut guard = Self {
            id,
            parameters: Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(power),
                Context: context,
            }),
            power: None,
            network: Vec::with_capacity(2),
        };
        ACTIVE
            .lock()
            .map_err(|_| Error::Invalid("monitor state"))?
            .insert(id, Arc::new(tx));
        let mut registration = std::ptr::null_mut();
        let recipient = HANDLE((&raw mut *guard.parameters).cast());
        // SAFETY: DEVICE_NOTIFY_CALLBACK requires a stable subscribe structure in the recipient slot.
        unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                recipient,
                &raw mut registration,
            )
        }
        .ok()?;
        guard.power = Some(HPOWERNOTIFY(registration as isize));
        let mut handle = HANDLE::default();
        // SAFETY: Callback and cookie are valid across registration, cancellation and any late call.
        unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(interface),
                Some(context),
                false,
                &raw mut handle,
            )
        }
        .ok()?;
        guard.network.push(handle);
        // SAFETY: The route callback has the exact system ABI. The output slot is writable.
        unsafe { NotifyRouteChange2(AF_UNSPEC, Some(route), context, false, &raw mut handle) }
            .ok()?;
        guard.network.push(handle);
        Ok((guard, rx))
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // Do not hold ACTIVE or run cancellation from inside a callback.
        for handle in self.network.drain(..) {
            // SAFETY: Each successful IP Helper registration is canceled exactly once.
            if let Err(error) = unsafe { CancelMibChangeNotify2(handle) }.ok() {
                tracing::error!(%error,"network notification cancellation failed");
            }
        }
        if let Some(handle) = self.power.take() {
            // SAFETY: This is the original suspend/resume registration, not a window notification.
            if let Err(error) = unsafe { PowerUnregisterSuspendResumeNotification(handle) }.ok() {
                tracing::error!(%error,"power notification cancellation failed");
            }
        }
        ACTIVE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}
