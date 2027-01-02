//! `WiX` 7.0.1 `WixStdBA` extension. Borrow the engine for each synchronous callback.
//! Layouts follow BAFunctions.h, BootstrapperApplicationTypes.h and IBootstrapperEngine.h.
mod maintenance;
mod preflight;
use std::ffi::c_void;

use windows::{
    Win32::Foundation::{E_FAIL, E_NOTIMPL, S_OK},
    core::{BOOL, HRESULT, PCWSTR, PWSTR, w},
};

use crate::{Error, Result, native::wide, pipe};

const API: u64 = (2024 << 48) | (1 << 32) | (1 << 16);
const THEME_LOADED: u32 = 1024;
const DETECT_BEGIN: u32 = 65536 + 5;
const PLAN_MSI: u32 = 65536 + 54;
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
struct MsiArgs {
    api: u32,
    package: PCWSTR,
    execute: BOOL,
    action: u32,
    versioning: u32,
}

#[repr(C)]
struct MsiResults {
    plan: Plan,
    property: u32,
    ui: u32,
    disable_external: BOOL,
    versioning: u32,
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
    get_string: unsafe extern "system" fn(*const Engine, PCWSTR, PWSTR, *mut usize) -> HRESULT,
    formatting: [usize; 4],
    log_message: unsafe extern "system" fn(*const Engine, u32, PCWSTR) -> HRESULT,
    sources: [usize; 5],
    number: unsafe extern "system" fn(*const Engine, PCWSTR, i64) -> HRESULT,
    string: unsafe extern "system" fn(*const Engine, PCWSTR, PCWSTR, BOOL) -> HRESULT,
}

impl Engine {
    fn methods(&self) -> &Methods {
        // SAFETY: WixStdBA owns the pinned interface and vtable throughout the callback.
        unsafe { &*self.table }
    }

    fn numeric(&self, name: PCWSTR) -> Result<i64> {
        let mut value = 0;
        // SAFETY: All keys are static terminated strings. Output is valid for this call.
        unsafe { (self.methods().get)(self, name, &raw mut value) }.ok()?;
        Ok(value)
    }

    fn flag(&self, name: PCWSTR) -> Result<bool> {
        Ok(self.numeric(name)? != 0)
    }

    fn sid(&self) -> Result<String> {
        // More than the longest canonical SID allowed by validate_user_sid.
        let mut value = [0u16; 128];
        let mut count = value.len();
        // SAFETY: Buffer capacity is in WCHARs. The engine borrows both outputs synchronously.
        unsafe {
            (self.methods().get_string)(
                self,
                w!("MeridianSid"),
                PWSTR(value.as_mut_ptr()),
                &raw mut count,
            )
        }
        .ok()?;
        let end = value
            .iter()
            .position(|c| *c == 0)
            .ok_or(Error::Invalid("Burn SID length"))?;
        let sid =
            String::from_utf16(&value[..end]).map_err(|_| Error::Invalid("Burn SID encoding"))?;
        pipe::validate_user_sid(&sid)?;
        Ok(sid)
    }

    fn log(&self, message: PCWSTR) -> Result<()> {
        // SAFETY: Only static, terminated diagnostics are passed at STANDARD level.
        unsafe { (self.methods().log_message)(self, 1, message) }.ok()?;
        Ok(())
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
        self.set(w!("MeridianOutgoing"), command.relation == 2)?;
        self.set(w!("MeridianFullDisplay"), interactive)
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
        if (command.size as usize) < size_of::<Command>() {
            return Err(Error::Invalid("Burn command"));
        }
        engine.configure(command)?;
        result.context = args.engine.cast();
        result.callback = Some(callback);
        Ok(())
    })
}

fn meridian(package: PCWSTR) -> bool {
    // SAFETY: Both MSI callback contracts lend a terminated package ID through return.
    !package.is_null()
        && unsafe { package.as_wide() }
            .iter()
            .copied()
            .eq("Meridian".encode_utf16())
}

extern "system" fn callback(
    message: u32,
    input: *mut c_void,
    output: *mut c_void,
    context: *mut c_void,
) -> HRESULT {
    match message {
        THEME_LOADED => S_OK,
        DETECT_BEGIN | RELATED_MSI => boundary(|| {
            // SAFETY: Create's borrowed engine remains live until unload.
            let engine = unsafe { &*context.cast::<Engine>() };
            if message == DETECT_BEGIN {
                return engine.set(w!("Upgrading"), false);
            }
            // SAFETY: Only ONDETECTRELATEDMSIPACKAGE reaches this branch.
            let related = unsafe { &*input.cast::<RelatedMsi>() };
            if related.operation == 3 && meridian(related.package) {
                engine.set(w!("Upgrading"), true)?;
            }
            Ok(())
        }),
        PLAN_BEGIN | PLAN_MSI => {
            let result = if message == PLAN_MSI {
                // SAFETY: ONPLANMSIPACKAGE lends exclusive results for the callback.
                unsafe { &mut (*output.cast::<MsiResults>()).plan }
            } else {
                // SAFETY: ONPLANBEGIN lends an exclusive version/cancel pair.
                unsafe { &mut *output.cast::<Plan>() }
            };
            if result.cancel.as_bool() {
                return S_OK;
            }
            let status = boundary(std::panic::AssertUnwindSafe(|| {
                // SAFETY: Create's engine outlives all synchronous callbacks.
                let engine = unsafe { &*context.cast::<Engine>() };
                if message == PLAN_BEGIN {
                    // Burn sets WixBundleAction only after this callback.
                    return engine.set(w!("MeridianChecked"), false);
                }
                // SAFETY: ONPLANMSIPACKAGE supplies the pinned WiX 7 args.
                let args = unsafe { &*input.cast::<MsiArgs>() };
                if args.api != 5 || result.api != 5 {
                    return Err(Error::Invalid("Burn plan ABI"));
                }
                if !args.execute.as_bool()
                    || args.action == 0
                    || !meridian(args.package)
                    || engine.flag(w!("MeridianOutgoing"))?
                    || engine.flag(w!("MeridianChecked"))?
                {
                    return Ok(());
                }
                if preflight::run(engine, args.action)? {
                    engine.set(w!("MeridianChecked"), true)?;
                } else {
                    result.cancel = BOOL(1);
                }
                Ok(())
            }));
            // WixStdBA ignores fallback HRESULT. Cancel even on panic.
            if status.is_err() {
                result.cancel = BOOL(1);
                return boundary(|| {
                    // SAFETY: Error handling still runs within the same engine callback.
                    let engine = unsafe { &*context.cast::<Engine>() };
                    preflight::internal_error(engine)
                });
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
    fn plan_begin_only_resets_and_execute_failure_cancels_without_touching_msi_options() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static READS: AtomicUsize = AtomicUsize::new(0);
        static LOGS: AtomicUsize = AtomicUsize::new(0);

        extern "system" fn get(_: *const Engine, name: PCWSTR, out: *mut i64) -> HRESULT {
            READS.fetch_add(1, SeqCst);
            // SAFETY: The fake engine receives a terminated static key from numeric().
            let key = unsafe { name.as_wide() };
            if key.iter().copied().eq("WixBundleAction".encode_utf16()) {
                return E_FAIL;
            }
            // SAFETY: numeric() supplies a live writable i64. All flags are false, including UI.
            unsafe { *out = 0 };
            S_OK
        }
        extern "system" fn number(_: *const Engine, _: PCWSTR, _: i64) -> HRESULT {
            S_OK
        }
        extern "system" fn string(_: *const Engine, _: PCWSTR, _: PCWSTR, _: BOOL) -> HRESULT {
            E_FAIL
        }
        extern "system" fn get_string(
            _: *const Engine,
            _: PCWSTR,
            _: PWSTR,
            _: *mut usize,
        ) -> HRESULT {
            E_FAIL
        }
        extern "system" fn log(_: *const Engine, _: u32, _: PCWSTR) -> HRESULT {
            LOGS.fetch_add(1, SeqCst);
            S_OK
        }
        let methods = Methods {
            prefix: [0; 4],
            get,
            get_string,
            formatting: [0; 4],
            log_message: log,
            sources: [0; 5],
            number,
            string,
        };
        let mut engine = Engine {
            table: &raw const methods,
        };
        let mut results = MsiResults {
            plan: Plan {
                api: 5,
                cancel: BOOL(0),
            },
            property: 7,
            ui: 9,
            disable_external: BOOL(1),
            versioning: 2,
        };
        let ctx = (&raw mut engine).cast();
        let out = (&raw mut results).cast();
        assert_eq!(callback(PLAN_BEGIN, std::ptr::null_mut(), out, ctx), S_OK);
        for (package, execute, action) in [
            (w!("Meridian"), 0, 1),
            (w!("Other"), 1, 1),
            (w!("Meridian"), 1, 0),
            (w!("Meridian"), 1, 1),
        ] {
            let mut args = MsiArgs {
                api: 5,
                package,
                execute: BOOL(execute),
                action,
                versioning: 0,
            };
            assert_eq!(READS.load(SeqCst), 0);
            assert_eq!(callback(PLAN_MSI, (&raw mut args).cast(), out, ctx), S_OK);
        }
        assert!(results.plan.cancel.as_bool());
        assert_eq!(LOGS.load(SeqCst), 1);
        assert_eq!(
            (
                results.property,
                results.ui,
                results.disable_external.0,
                results.versioning
            ),
            (7, 9, 1, 2)
        );
    }

    #[test]
    fn wix_7_x64_prefixes_match_native_offsets() {
        assert_eq!(size_of::<CreateArgs>(), 32);
        assert_eq!(size_of::<CreateResults>(), 24);
        assert_eq!(size_of::<Command>(), 48);
        assert_eq!(offset_of!(Command, action), 4);
        assert_eq!(offset_of!(Command, display), 8);
        assert_eq!(offset_of!(Command, relation), 40);
        assert_eq!(size_of::<RelatedMsi>(), 56);
        assert_eq!(offset_of!(RelatedMsi, package), 8);
        assert_eq!(offset_of!(RelatedMsi, operation), 48);
        assert_eq!(offset_of!(Plan, cancel), 4);
        assert_eq!(size_of::<Plan>(), 8);
        assert_eq!(offset_of!(Plan, api), 0);
        assert_eq!(size_of::<MsiArgs>(), 32);
        assert_eq!(offset_of!(MsiArgs, api), 0);
        assert_eq!(offset_of!(MsiArgs, package), 8);
        assert_eq!(offset_of!(MsiArgs, execute), 16);
        assert_eq!(offset_of!(MsiArgs, action), 20);
        assert_eq!(offset_of!(MsiArgs, versioning), 24);
        assert_eq!(size_of::<MsiResults>(), 24);
        assert_eq!(offset_of!(MsiResults, plan), 0);
        assert_eq!(offset_of!(MsiResults, property), 8);
        assert_eq!(offset_of!(MsiResults, ui), 12);
        assert_eq!(offset_of!(MsiResults, disable_external), 16);
        assert_eq!(offset_of!(MsiResults, versioning), 20);
        assert_eq!(size_of::<Methods>(), 18 * 8);
        assert_eq!(offset_of!(Methods, get_string), 5 * 8);
        assert_eq!(offset_of!(Methods, log_message), 10 * 8);
        assert_eq!(offset_of!(Methods, get), 4 * 8);
        assert_eq!(offset_of!(Methods, number), 16 * 8);
        assert_eq!(offset_of!(Methods, string), 17 * 8);
    }
}
