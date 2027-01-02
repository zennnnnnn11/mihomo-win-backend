//! The tray window locates a candidate. Only a verified process gets a signal.
use super::preflight::Ui;
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    process::{Child, Command, Stdio},
    sync::Mutex,
};

use crate::{
    Error, Result,
    native::wide,
    paths, pipe,
    single_instance::{DESKTOP_INSTANCE, maintenance_name},
};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{
            CREATE_NO_WINDOW, EVENT_MODIFY_STATE, GetExitCodeProcess, OpenEventW, OpenProcess,
            PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            QueryFullProcessImageNameW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
        },
        UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId},
    },
    core::{HRESULT, Owned, PCWSTR, PWSTR},
};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum Recovery {
    Absent,
    Recovered,
    MissingCli,
    Elevated,
    Timeout,
    Failed,
    Remaining,
    Unsafe,
}

// A timed-out recovery can still be writing WinINet. Keep its handle across plans.
static RECOVERY: Mutex<Option<Child>> = Mutex::new(None);

pub(super) fn recover_proxy(elevated: bool) -> Recovery {
    use std::os::windows::{io::AsRawHandle, process::CommandExt};
    use windows::Win32::Foundation::HANDLE;

    let Ok(mut pending) = RECOVERY.lock() else {
        return Recovery::Failed;
    };
    if let Some(child) = pending.as_mut() {
        match child.try_wait() {
            Ok(None) => return Recovery::Timeout,
            Err(_) => return Recovery::Failed,
            Ok(Some(_)) => *pending = None,
        }
    }
    match paths::journal_present() {
        Ok(false) => return Recovery::Absent,
        Err(_) => return Recovery::Unsafe,
        Ok(true) => {}
    }
    if elevated {
        return Recovery::Elevated;
    }
    let (Ok(local), Ok(programs)) = (paths::local_app_data(), paths::program_files()) else {
        return Recovery::Failed;
    };
    let child = Command::new(programs.join(r"Mihomo\mihomo-ctl.exe"))
        .arg("--data-dir")
        .arg(local.join("Mihomo"))
        .args(["sysproxy", "recover"])
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Recovery::MissingCli,
        Err(_) => return Recovery::Failed,
    };
    // SAFETY: Child owns the process handle through the bounded wait.
    let result = unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), 15_000) };
    if result != WAIT_OBJECT_0 {
        *pending = Some(child);
        return if result == WAIT_TIMEOUT {
            Recovery::Timeout
        } else {
            Recovery::Failed
        };
    }
    if !child.wait().is_ok_and(|status| status.success()) {
        return Recovery::Failed;
    }
    match paths::journal_present() {
        Ok(false) => Recovery::Recovered,
        Ok(true) => Recovery::Remaining,
        Err(_) => Recovery::Unsafe,
    }
}

pub(super) fn drain(ui: Ui) -> Result<()> {
    let activation = wide(format!(r"Local\{DESKTOP_INSTANCE}.Activate"))?;
    // SAFETY: Read-only existence check on the terminated session name. Never signal it.
    let guard = match unsafe {
        OpenEventW(
            SYNCHRONIZATION_SYNCHRONIZE,
            false,
            PCWSTR(activation.as_ptr()),
        )
    } {
        Ok(handle) => handle,
        Err(error) if error.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    // SAFETY: A successful open transfers a new handle. Prevent re-election during the wait.
    let _guard = unsafe { Owned::new(guard) };
    let class = wide(format!("{DESKTOP_INSTANCE}.Tray"))?;
    // SAFETY: The class buffer is terminated and borrowed only during lookup.
    let window = unsafe { FindWindowW(PCWSTR(class.as_ptr()), None)? };
    let mut pid = 0;
    // SAFETY: A stale window fails the query. The PID output is writable.
    unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };
    // SAFETY: Only request image/token query and wait rights. No process mutation.
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )?
    };
    // SAFETY: Successful OpenProcess returns one owned handle.
    let process = unsafe { Owned::new(handle) };
    let mut image = vec![0; 32768];
    let mut len = u32::try_from(image.len())?;
    // SAFETY: len is the full capacity in WCHARs. The process stays open through exit.
    unsafe {
        QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_WIN32,
            PWSTR(image.as_mut_ptr()),
            &raw mut len,
        )?;
    };
    let expected = paths::program_files()?.join(r"Mihomo\mihomo-app.exe");
    if !OsString::from_wide(&image[..len as usize]).eq_ignore_ascii_case(expected.as_os_str())
        || pipe::process_user_sid(*process)? != pipe::current_user_sid()?
    {
        return Err(Error::Denied("desktop identity"));
    }
    let name = maintenance_name(DESKTOP_INSTANCE, pid)?;
    // SAFETY: The verified process's session-local event name is terminated.
    let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr()))? };
    // SAFETY: Transfer the newly opened event handle exactly once.
    let event = unsafe { Owned::new(event) };
    // SAFETY: Live handle with EVENT_MODIFY_STATE.
    unsafe { SetEvent(*event)? };
    // Retry on the same process even after its tray window has disappeared.
    loop {
        // SAFETY: The process handle has SYNCHRONIZE and outlives every wait.
        match unsafe { WaitForSingleObject(*process, 15_000) } {
            WAIT_OBJECT_0 => break,
            WAIT_TIMEOUT if ui.retry() => {}
            WAIT_TIMEOUT => return Err(Error::Timeout("desktop shutdown")),
            _ => return Err(Error::Verification("desktop wait")),
        }
    }
    let mut status = 0;
    // SAFETY: Wait confirmed termination. The exit code destination is writable.
    unsafe { GetExitCodeProcess(*process, &raw mut status)? };
    if status != 0 {
        return Err(Error::Verification("desktop shutdown"));
    }
    Ok(())
}
