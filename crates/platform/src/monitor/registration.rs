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
        MIB_UNICASTIPADDRESS_ROW, NotifyIpInterfaceChange, NotifyRouteChange2,
        NotifyUnicastIpAddressChange,
    },
    Networking::WinSock::AF_UNSPEC,
    System::{
        Power::{
            DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, POWERBROADCAST_SETTING,
            PowerRegisterSuspendResumeNotification, PowerSettingRegisterNotification,
            PowerSettingUnregisterNotification, PowerUnregisterSuspendResumeNotification,
        },
        SystemServices::GUID_CONSOLE_DISPLAY_STATE,
    },
    UI::WindowsAndMessaging::{
        DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL,
        PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE,
    },
};

// Windows receives a never-reused opaque cookie. A late callback cannot dereference
// freed storage. Cloning the Arc under the lock also protects an in-flight callback.
static NEXT: AtomicUsize = AtomicUsize::new(1);
static ACTIVE: Mutex<BTreeMap<usize, Arc<Signals>>> = Mutex::new(BTreeMap::new());

fn signals(context: *const c_void) -> Option<Arc<Signals>> {
    ACTIVE.lock().ok()?.get(&context.addr()).cloned()
}

unsafe extern "system" fn power(context: *const c_void, kind: u32, setting: *const c_void) -> u32 {
    let Some(signals) = signals(context) else {
        return 0;
    };
    let event = match kind {
        PBT_APMSUSPEND => Event::Suspended,
        PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND | PBT_APMRESUMECRITICAL => Event::Resumed,
        PBT_POWERSETTINGCHANGE => {
            // SAFETY: For this event Windows supplies a callback-scoped power setting or null.
            if let Some(header) = unsafe { setting.cast::<POWERBROADCAST_SETTING>().as_ref() }
                && header.PowerSetting == GUID_CONSOLE_DISPLAY_STATE
                && header.DataLength == 4
            {
                let data = setting
                    .cast::<u8>()
                    .wrapping_add(std::mem::offset_of!(POWERBROADCAST_SETTING, Data));
                // SAFETY: The checked trailing payload contains one native DWORD.
                signals.display_changed(unsafe { data.cast::<u32>().read_unaligned() });
            }
            return 0;
        }
        _ => return 0,
    };
    if signals.power.send(event).is_err() {
        tracing::debug!("monitor receiver closed during power notification");
    }
    0
}

unsafe extern "system" fn unicast(
    context: *const c_void,
    _: *const MIB_UNICASTIPADDRESS_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    if let Some(signals) = signals(context) {
        signals.network.notify_one();
    }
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
    display: Option<HPOWERNOTIFY>,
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
            display: None,
            network: Vec::with_capacity(3),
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
        registration = std::ptr::null_mut();
        // SAFETY: The same boxed callback and registered cookie outlive both subscriptions.
        unsafe {
            PowerSettingRegisterNotification(
                std::ptr::from_ref(&GUID_CONSOLE_DISPLAY_STATE),
                DEVICE_NOTIFY_CALLBACK,
                recipient,
                &raw mut registration,
            )
        }
        .ok()?;
        guard.display = Some(HPOWERNOTIFY(registration as isize));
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
        handle = HANDLE::default();
        // SAFETY: The route callback has the exact system ABI. The output slot is writable.
        unsafe { NotifyRouteChange2(AF_UNSPEC, Some(route), context, false, &raw mut handle) }
            .ok()?;
        guard.network.push(handle);
        handle = HANDLE::default();
        // SAFETY: The callback uses only the opaque cookie. The handle slot is writable.
        unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(unicast),
                Some(context),
                false,
                &raw mut handle,
            )
        }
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
        if let Some(handle) = self.display.take() {
            // SAFETY: Only a successful display setting registration populates this slot.
            if let Err(error) = unsafe { PowerSettingUnregisterNotification(handle) }.ok() {
                tracing::error!(%error, "display notification cancellation failed");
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
