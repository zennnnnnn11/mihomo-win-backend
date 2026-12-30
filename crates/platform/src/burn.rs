//! `WiX` 7.0.1 `WixStdBA` extension. Borrow the engine for each synchronous callback.
//! Layouts follow BAFunctions.h, BootstrapperApplicationTypes.h and IBootstrapperEngine.h.
mod maintenance;
use std::ffi::c_void;

use windows::{
    Win32::Foundation::{E_FAIL, E_NOTIMPL, S_OK},
    core::{BOOL, HRESULT, PCWSTR, w},
};

use crate::{Error, Result, native::wide, pipe};

const API: u64 = (2024 << 48) | (1 << 32) | (1 << 16);
const THEME_LOADED: u32 = 1024;
const RELATED_MSI: u32 = 65536 + 13;
const PLAN_BEGIN: u32 = 65536 + 17;

type Callback = extern "system" fn(u32, *mut c_void, *mut c_void, *mut c_void) -> HRESULT;
#[repr(C)]
struct CreateArgs {
    size: u32,
    version: u64,
    engine: *mut Engine,
    command: *const Command,
}
#[repr(C)]
struct CreateResults {
    size: u32,
    callback: Option<Callback>,
    context: *mut c_void,
}

// Only the fixed prefix through relationType is accessed.
#[repr(C)]
struct Command {
    size: u32,
    action: u32,
    display: u32,
    scope: u32,
    arguments: PCWSTR,
    show: i32,
    resume: u32,
    splash: *mut c_void,
    relation: u32,
}
#[repr(C)]
struct RelatedMsi {
    api: u32,
    package: PCWSTR,
    upgrade: PCWSTR,
    product: PCWSTR,
    machine: BOOL,
    version: PCWSTR,
    operation: u32,
}
#[repr(C)]
struct Plan {
    api: u32,
    cancel: BOOL,
}

#[repr(C)]
struct Engine {
    table: *const Methods,
}

#[repr(C)]
struct Methods {
    // IUnknown through GetPackageCount.
    prefix: [usize; 4],
    get: unsafe extern "system" fn(*const Engine, PCWSTR, *mut i64) -> HRESULT,
    // GetVariableString through SetDownloadSource.
    unused: [usize; 11],
    number: unsafe extern "system" fn(*const Engine, PCWSTR, i64) -> HRESULT,
    string: unsafe extern "system" fn(*const Engine, PCWSTR, PCWSTR, BOOL) -> HRESULT,
}

impl Engine {
    fn methods(&self) -> &Methods {
        // SAFETY: WixStdBA owns the pinned interface and vtable throughout the callback.
        unsafe { &*self.table }
    }

    fn flag(&self, name: PCWSTR) -> Result<bool> {
        let mut value = 0;
        // SAFETY: All keys are static terminated strings. Output is valid for this call.
        unsafe { (self.methods().get)(self, name, &raw mut value) }.ok()?;
        Ok(value != 0)
    }

    fn set(&self, name: PCWSTR, value: bool) -> Result<()> {
        // SAFETY: Borrowed interface and static terminated key, scalar passed by value.
        unsafe { (self.methods().number)(self, name, i64::from(value)) }.ok()?;
        Ok(())
    }

    fn text(&self, name: PCWSTR, value: PCWSTR) -> Result<()> {
        // SAFETY: The engine copies both terminated strings before returning.
        unsafe { (self.methods().string)(self, name, value, BOOL(0)) }.ok()?;
        Ok(())
    }

    fn configure(&self, command: &Command) -> Result<()> {
        let sid = pipe::current_user_sid()?;
        let interactive = command.display == 4;
        if pipe::validate_user_sid(&sid).is_ok() {
            let value = wide(sid)?;
            self.text(w!("MeridianSid"), PCWSTR(value.as_ptr()))?;
            // WixStdBA tests for existence. Never create LaunchTarget in an
            // elevated BA, even with an empty value. The ordinary BA keeps
            // the original token while a separate engine handles elevation.
            if interactive && !self.flag(w!("WixBundleElevated"))? {
                self.text(
                    w!("LaunchWorkingFolder"),
                    w!(r"[ProgramFiles64Folder]Mihomo"),
                )?;
                self.text(
                    w!("LaunchTarget"),
                    w!(r"[ProgramFiles64Folder]Mihomo\mihomo-app.exe"),
                )?;
            }
        }
        self.set(w!("MeridianInteractive"), interactive)?;
        // Ignore layout, cache and the outgoing related bundle's unregister pass.
        self.set(
            w!("MeridianDrain"),
            command.relation != 2 && matches!(command.action, 3 | 4 | 6..=8),
        )
    }
}

fn boundary(call: impl FnOnce() -> Result<()> + std::panic::UnwindSafe) -> HRESULT {
    match std::panic::catch_unwind(call) {
        Ok(Ok(())) => S_OK,
        Ok(Err(_)) => E_FAIL,
        Err(payload) => {
            std::mem::forget(payload);
            E_FAIL
        }
    }
}

// SAFETY: Unique WiX export matching PFN_BA_FUNCTIONS_CREATE on Windows x64.
#[unsafe(export_name = "BAFunctionsCreate")]
extern "system" fn create(input: *const CreateArgs, output: *mut CreateResults) -> HRESULT {
    boundary(|| {
        // SAFETY: WixStdBA lends initialized input and exclusive result storage.
        let args = unsafe { &*input };
        // SAFETY: Only this synchronous call writes the result.
        let result = unsafe { &mut *output };
        if args.version != API
            || args.size as usize != size_of::<CreateArgs>()
            || result.size as usize != size_of::<CreateResults>()
        {
            return Err(Error::Invalid("BAFunctions ABI"));
        }
        // SAFETY: The verified ABI provides both pointers for the duration of Create.
        let engine = unsafe { &*args.engine };
        // SAFETY: The command prefix is initialized and borrowed only for Create.
        let command = unsafe { &*args.command };
        engine.configure(command)?;
        result.context = args.engine.cast();
        result.callback = Some(callback);
        Ok(())
    })
}

extern "system" fn callback(
    message: u32,
    input: *mut c_void,
    output: *mut c_void,
    context: *mut c_void,
) -> HRESULT {
    match message {
        THEME_LOADED => S_OK,
        RELATED_MSI => boundary(|| {
            // SAFETY: This message supplies BA_ONDETECTRELATEDMSIPACKAGE_ARGS.
            let related = unsafe { &*input.cast::<RelatedMsi>() };
            // SAFETY: The BA keeps the interface from Create alive until unload.
            let engine = unsafe { &*context.cast::<Engine>() };
            if related.operation == 3 {
                engine.set(w!("Upgrading"), true)?;
            }
            Ok(())
        }),
        PLAN_BEGIN => {
            // WixStdBA ignores this notification's HRESULT. Cancel even on panic.
            let status = boundary(|| {
                // SAFETY: The engine in Create's context outlives the callback.
                let engine = unsafe { &*context.cast::<Engine>() };
                if engine.flag(w!("MeridianDrain"))? {
                    let recover = !engine.flag(w!("WixBundleElevated"))?
                        && (engine.flag(w!("WixBundleInstalled"))?
                            || engine.flag(w!("Upgrading"))?);
                    maintenance::drain(engine.flag(w!("MeridianInteractive"))?, recover)?;
                }
                Ok(())
            });
            if status.is_err() {
                // SAFETY: ONPLANBEGIN supplies writable BA_ONPLANBEGIN_RESULTS.
                unsafe { (*output.cast::<Plan>()).cancel = BOOL(1) };
            }
            status
        }
        _ => E_NOTIMPL,
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn wix_7_x64_prefixes_match_native_offsets() {
        assert_eq!(size_of::<CreateArgs>(), 32);
        assert_eq!(size_of::<CreateResults>(), 24);
        assert_eq!(offset_of!(Command, relation), 40);
        assert_eq!(offset_of!(RelatedMsi, operation), 48);
        assert_eq!(offset_of!(Plan, cancel), 4);
        assert_eq!(offset_of!(Methods, get), 4 * 8);
        assert_eq!(offset_of!(Methods, number), 16 * 8);
        assert_eq!(offset_of!(Methods, string), 17 * 8);
    }
}
