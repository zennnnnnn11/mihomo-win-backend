//! Atomic job assignment with an explicit executable and environment.

mod startup;

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::File,
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{FromRawHandle, OwnedHandle},
    },
    path::Path,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW},
            Threading::{
                CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
                EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, PROCESS_INFORMATION,
                STARTUPINFOEXW, TerminateProcess, WaitForSingleObject,
            },
        },
    },
    core::{PCWSTR, PWSTR},
};

use crate::{
    Error, Result,
    job::JobObject,
    native::{bytes, command_line, handle, wide},
    paths::{ProtectedDirectory, VerifiedBinary},
    pipe::MIHOMO_SDDL,
};

const COMMAND_LINE_UNITS: usize = 32_767; // CreateProcessW includes the terminator.
const DIRECTORY_BUFFER_UNITS: usize = 32_768;

/// Service-supplied arguments and variables only. Never deserialize from IPC.
#[derive(Default)]
pub struct LaunchOptions {
    pub args: Vec<OsString>,
    pub environment: BTreeMap<String, String>,
    pub capture_output: bool,
}

/// Drain both streams concurrently when capture is enabled. Dropping the job kills the tree.
pub struct Child {
    process: OwnedHandle,
    pid: u32,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
}

impl Child {
    #[must_use]
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// # Errors
    /// Propagates an unsuccessful termination request.
    pub fn terminate(&self, code: u32) -> Result<()> {
        // SAFETY: The retained process handle belongs to this child.
        unsafe { TerminateProcess(handle(&self.process), code)? };
        Ok(())
    }

    /// Block until exit or deadline. A signaled process may legitimately return 259.
    ///
    /// # Errors
    /// Propagates failed waits and exit-code queries. Returns None on timeout.
    pub fn wait(&self, timeout: Duration) -> Result<Option<u32>> {
        let ms = u32::try_from(timeout.as_millis())?;
        if ms == INFINITE {
            return Err(Error::Invalid("infinite wait"));
        }
        let process = handle(&self.process);
        // SAFETY: The owned process handle cannot be closed during this wait.
        match unsafe { WaitForSingleObject(process, ms) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                // SAFETY: The process has exited, the handle is live, and code is writable.
                unsafe { GetExitCodeProcess(process, &raw mut code)? };
                Ok(Some(code))
            }
            WAIT_TIMEOUT => Ok(None),
            WAIT_FAILED => Err(io::Error::last_os_error().into()),
            _ => Err(Error::Invalid("process wait result")),
        }
    }
}

fn environment(
    custom: &BTreeMap<String, String>,
    root: &OsStr,
    system: &OsStr,
) -> Result<Vec<u16>> {
    let mut vars = BTreeMap::from([
        ("SYSTEMROOT", root),
        ("WINDIR", root),
        ("PATH", system),
        ("LISTEN_NAMEDPIPE_SDDL", OsStr::new(MIHOMO_SDDL)),
    ]);
    for (key, value) in custom {
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            || vars
                .insert(key, OsStr::new(value))
                .is_some_and(|p| key != "LISTEN_NAMEDPIPE_SDDL" || p != OsStr::new(value))
        {
            return Err(Error::Invalid("reserved or malformed environment key"));
        }
    }
    let mut block = Vec::new();
    for (key, value) in vars {
        block.extend(key.encode_utf16());
        block.push(u16::from(b'='));
        block.extend(wide(value)?);
    }
    block.push(0);
    Ok(block)
}

fn system_dir(windows: bool) -> Result<OsString> {
    let mut path = vec![0; DIRECTORY_BUFFER_UNITS];
    let count = if windows {
        // SAFETY: The binding takes the actual writable slice length.
        unsafe { GetWindowsDirectoryW(Some(&mut path)) }
    } else {
        // SAFETY: The output slice is writable, with length supplied by the binding.
        unsafe { GetSystemDirectoryW(Some(&mut path)) }
    } as usize;
    if count == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if count >= path.len() {
        return Err(Error::Invalid("system directory length"));
    }
    Ok(OsString::from_wide(&path[..count]))
}

/// # Errors
/// Fails closed on invalid input, pipe setup, attribute setup or process creation.
pub fn spawn(
    job: &JobObject,
    binary: VerifiedBinary<'_>,
    cwd: &ProtectedDirectory,
    options: &LaunchOptions,
) -> Result<Child> {
    let result = create(
        job,
        &binary.path(),
        cwd.path(),
        &options.args,
        &options.environment,
        options
            .capture_output
            .then(startup::Capture::both)
            .transpose()?,
    );
    drop(binary);
    result
}

/// Relaunch this image for a fixed internal command. Only stdout is piped.
/// The protected image directory also serves as the working directory.
///
/// # Errors
/// Rejects unsafe image paths, untrusted ACLs and any failure to launch in the job.
pub fn spawn_worker(
    job: &JobObject,
    command: &'static str,
    environment: &BTreeMap<String, String>,
) -> Result<Child> {
    let exe = std::env::current_exe()?;
    let dir = ProtectedDirectory::pin(exe.parent().ok_or(Error::Invalid("image directory"))?)?;
    let leaf = exe
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or(Error::Invalid("image name"))?;
    // Deny writes and replacement through CreateProcessW, including for run-console.
    let _image = dir.open_file(leaf)?;
    create(
        job,
        &exe,
        dir.path(),
        &[command.into()],
        environment,
        Some(startup::Capture::stdout_only()?),
    )
}

fn create(
    job: &JobObject,
    exe: &Path,
    cwd: &Path,
    args: &[OsString],
    custom: &BTreeMap<String, String>,
    pipes: Option<startup::Capture>,
) -> Result<Child> {
    let application = wide(exe)?;
    let directory = wide(cwd)?;
    let mut command = command_line(exe, args, COMMAND_LINE_UNITS)?;
    let env = environment(custom, &system_dir(true)?, &system_dir(false)?)?;
    let handles = pipes.as_ref().map(startup::Capture::handles);
    let jobs = [job.raw()];
    let attributes = startup::Attributes::new(&jobs, handles.as_ref())?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = bytes::<STARTUPINFOEXW>()?;
    startup.lpAttributeList = attributes.raw();
    if let Some([input, out, err]) = handles {
        startup.StartupInfo.dwFlags = windows::Win32::System::Threading::STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = input;
        startup.StartupInfo.hStdOutput = out;
        startup.StartupInfo.hStdError = err;
    }
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: The buffers are terminated (env doubly), command is writable, and the extended
    // startup structure, job, exact inheritance list and all referenced handles outlive the call.
    unsafe {
        CreateProcessW(
            PCWSTR(application.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            pipes.is_some(),
            CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            Some(env.as_ptr().cast()),
            PCWSTR(directory.as_ptr()),
            &raw const startup.StartupInfo,
            &raw mut info,
        )?;
    };
    // SAFETY: Successful creation transfers one primary thread handle to us.
    let _thread = unsafe { OwnedHandle::from_raw_handle(info.hThread.0) };
    // SAFETY: This distinct process handle is now owned solely by Child.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess.0) };
    drop(attributes);
    let (stdout, stderr) = pipes.map_or((None, None), startup::Capture::readers);
    Ok(Child {
        process,
        pid: info.dwProcessId,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_arguments_preserve_quotes_empty_and_trailing_slashes() {
        let args = ["", "x y", "q\"z", r"C:\dir\"].map(OsString::from);
        let cmd = command_line(Path::new(r"C:\x y.exe"), &args, 32_767).unwrap();
        assert_eq!(
            String::from_utf16(&cmd).unwrap(),
            "\"C:\\x y.exe\" \"\" \"x y\" \"q\\\"z\" \"C:\\dir\\\\\"\0"
        );
        assert!(command_line(Path::new("x"), &["bad\0arg"], 32_767).is_err());
    }

    #[test]
    fn minimal_sorted_environment_locks_search_path_and_controller() {
        let build = |key: &str, v: &str| {
            environment(
                &BTreeMap::from([(key.into(), v.into())]),
                OsStr::new("root"),
                OsStr::new("system"),
            )
        };
        let block = String::from_utf16(&build("APP", "value").unwrap()).unwrap();
        assert_eq!(
            block,
            format!(
                "APP=value\0LISTEN_NAMEDPIPE_SDDL={MIHOMO_SDDL}\0PATH=system\0SYSTEMROOT=root\0WINDIR=root\0\0"
            )
        );
        for key in [
            "PATH",
            "Path",
            "SYSTEMROOT",
            "A=B",
            "LISTEN_NAMEDPIPE_SDDL",
            "",
        ] {
            assert!(build(key, "bad").is_err());
        }
        assert!(build("A", "a\0X=1").is_err());
    }
}
