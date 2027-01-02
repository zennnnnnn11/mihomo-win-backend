//! Manage a single, quoted HKCU Run entry and its matching Explorer approval.

use crate::{
    Error, Result,
    native::{command_line, wide},
    status::{AutostartStatus, StartupApproval},
};
use std::path::Path;
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_ROUTINE_FLAGS, REG_SZ,
            RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegOpenCurrentUser,
            RegSetKeyValueW,
        },
    },
    core::{Owned, PCWSTR, w},
};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const APPROVED: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const MAX_RUN_UNITS: usize = 1024;

fn read(
    root: HKEY,
    key: PCWSTR,
    name: PCWSTR,
    kind: REG_ROUTINE_FLAGS,
) -> Result<Option<Vec<u16>>> {
    let mut size = 0;
    // SAFETY: The static key and borrowed name are terminated. Null data requests the size.
    let result = unsafe { RegGetValueW(root, key, name, kind, None, None, Some(&raw mut size)) };
    if matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    result.ok()?;
    if size > 65536 {
        return Err(Error::Invalid("registry value size"));
    }
    let mut words = vec![0u16; (size as usize).div_ceil(2) + 1];
    size = size_of_val(words.as_slice()).try_into()?;
    // SAFETY: Buffer is UTF-16 aligned with spare NUL capacity. Size is in bytes.
    unsafe {
        RegGetValueW(
            root,
            key,
            name,
            kind,
            None,
            Some(words.as_mut_ptr().cast()),
            Some(&raw mut size),
        )
    }
    .ok()?;
    if !size.is_multiple_of(2) {
        return Err(Error::Invalid("registry value length"));
    }
    words.truncate(size as usize / 2);
    Ok(Some(words))
}

fn clear(root: HKEY, key: PCWSTR, name: PCWSTR) -> Result<()> {
    // SAFETY: These are terminated subkey and nonempty value names under HKCU.
    let result = unsafe { RegDeleteKeyValueW(root, key, name) };
    if !matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        result.ok()?;
    }
    Ok(())
}

fn approval(value: Option<&[u16]>) -> StartupApproval {
    match value {
        None => StartupApproval::Unset,
        Some([2 | 6, 0, _, _, _, _]) => StartupApproval::Enabled,
        Some([3 | 7, 0, _, _, _, _]) => StartupApproval::Disabled,
        _ => StartupApproval::Unknown,
    }
}

pub struct Autostart {
    name: Vec<u16>,
    command: Vec<u16>,
}

impl Autostart {
    /// # Errors
    /// Returns the same validation errors as the argument-taking constructor.
    pub fn new(name: &str, exe: &Path) -> Result<Self> {
        Self::with_args(name, exe, &[])
    }

    /// Supply individual unquoted arguments. The registry value may contain up to
    /// 1,024 UTF-16 units including NUL. Windows documents 260 characters for Run
    /// processing, so a longer value may round-trip without launching at sign-in.
    ///
    /// # Errors
    /// Rejects empty names, relative or quoted paths, embedded NULs and overlong commands.
    pub fn with_args(name: &str, exe: &Path, args: &[&str]) -> Result<Self> {
        if name.is_empty()
            || !exe.is_absolute()
            || exe.as_os_str().as_encoded_bytes().contains(&b'"')
        {
            return Err(Error::Invalid("autostart name or executable"));
        }
        Ok(Self {
            name: wide(name)?,
            command: command_line(exe, args, MAX_RUN_UNITS)?,
        })
    }

    fn name(&self) -> PCWSTR {
        PCWSTR(self.name.as_ptr())
    }

    fn entry(&self) -> Result<Option<Vec<u16>>> {
        read(HKEY_CURRENT_USER, RUN, self.name(), RRF_RT_REG_SZ)
    }

    fn owns(&self, value: Option<&[u16]>) -> bool {
        value == Some(self.command.as_slice())
    }

    pub(crate) fn remove_owned(&self) -> Result<()> {
        let mut key = HKEY::default();
        // SAFETY: The calling thread impersonates the verified interactive user.
        // Unlike predefined HKCU, this handle is resolved for that thread.
        unsafe { RegOpenCurrentUser((KEY_READ | KEY_WRITE).0, &raw mut key) }.ok()?;
        // SAFETY: A successful open transfers one RegCloseKey obligation.
        let root = unsafe { Owned::new(key) };
        if self.owns(read(*root, RUN, self.name(), RRF_RT_REG_SZ)?.as_deref()) {
            clear(*root, RUN, self.name())?;
            clear(*root, APPROVED, self.name())?;
        }
        Ok(())
    }

    /// # Errors
    /// Returns registry access and type errors.
    pub fn query(&self) -> Result<AutostartStatus> {
        Ok(AutostartStatus {
            run_entry_matches: self.owns(self.entry()?.as_deref()),
            approval: approval(
                read(HKEY_CURRENT_USER, APPROVED, self.name(), RRF_RT_REG_BINARY)?.as_deref(),
            ),
        })
    }

    fn check_name(&self) -> Result<()> {
        if self.entry()?.is_some_and(|entry| entry != self.command) {
            return Err(Error::Conflict("unrelated Run entry"));
        }
        Ok(())
    }

    /// Explicit user opt-in resets any previous disabled flag.
    ///
    /// # Errors
    /// Fails on collisions, denied access or failed read-back.
    pub fn enable(&self) -> Result<AutostartStatus> {
        self.check_name()?;
        let size = size_of_val(self.command.as_slice()).try_into()?;
        // SAFETY: The name and quoted command are terminated, size includes the final UTF-16 NUL.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                self.name(),
                REG_SZ.0,
                Some(self.command.as_ptr().cast()),
                size,
            )
        }
        .ok()?;
        clear(HKEY_CURRENT_USER, APPROVED, self.name())?;
        let status = self.query()?;
        if !status.run_entry_matches
            || !matches!(
                status.approval,
                StartupApproval::Unset | StartupApproval::Enabled
            )
        {
            return Err(Error::Verification("autostart enable"));
        }
        Ok(status)
    }

    /// # Errors
    /// Refuses to remove a different command. Propagates registry errors.
    pub fn disable(&self) -> Result<AutostartStatus> {
        self.check_name()?;
        clear(HKEY_CURRENT_USER, RUN, self.name())?;
        clear(HKEY_CURRENT_USER, APPROVED, self.name())?;
        let status = self.query()?;
        if status.run_entry_matches || status.approval != StartupApproval::Unset {
            return Err(Error::Verification("autostart disable"));
        }
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_requires_the_exact_desktop_command() {
        let app = Path::new(r"C:\Program Files\Mihomo\mihomo-app.exe");
        let startup = Autostart::with_args("Mihomo", app, &["--silent"]).unwrap();
        let other = Autostart::new("Mihomo", app).unwrap();
        assert!(startup.owns(Some(&startup.command)));
        assert!(!startup.owns(Some(&other.command)));
        assert!(!startup.owns(None));
    }

    #[test]
    fn startup_approval_is_distinct_from_presence() {
        assert_eq!(approval(None), StartupApproval::Unset);
        assert_eq!(
            approval(Some(&[2, 0, 0, 0, 0, 0])),
            StartupApproval::Enabled
        );
        assert_eq!(
            approval(Some(&[3, 0, 1, 2, 3, 4])),
            StartupApproval::Disabled
        );
        assert_eq!(approval(Some(&[2])), StartupApproval::Unknown);
        assert_eq!(
            approval(Some(&[9, 0, 0, 0, 0, 0])),
            StartupApproval::Unknown
        );
    }

    #[test]
    fn command_is_one_quoted_absolute_path() {
        let entry = Autostart::new("Mihomo", Path::new(r"C:\Program Files\app.exe")).unwrap();
        assert_eq!(
            String::from_utf16(&entry.command).unwrap(),
            "\"C:\\Program Files\\app.exe\"\0"
        );
        assert!(Autostart::new("x", Path::new("relative.exe")).is_err());
    }

    #[test]
    fn flags_and_arguments_keep_their_boundaries() {
        let exe = Path::new(r"C:\Program Files\app.exe");
        let args = [
            "--silent",
            "--minimized",
            "",
            "two words",
            "q\"z",
            r"C:\dir\",
        ];
        let entry = Autostart::with_args("Mihomo", exe, &args).unwrap();
        assert_eq!(
            String::from_utf16(&entry.command).unwrap(),
            "\"C:\\Program Files\\app.exe\" \"--silent\" \"--minimized\" \"\" \"two words\" \"q\\\"z\" \"C:\\dir\\\\\"\0"
        );
        assert!(Autostart::with_args("Mihomo", exe, &["a\0b"]).is_err());
        assert!(Autostart::with_args("Mihomo", Path::new("C:\\app\".exe"), &[]).is_err());
    }

    #[test]
    fn run_limit_counts_encoded_quotes_surrogates_and_nul() {
        let exe = Path::new(r"C:\app.exe");
        let overhead = Autostart::with_args("app", exe, &[""])
            .unwrap()
            .command
            .len();
        let mut argument = "x".repeat(1024 - overhead - 2);
        argument.push('🚀');
        let entry = Autostart::with_args("app", exe, &[&argument]).unwrap();
        assert_eq!(entry.command.len(), 1024);
        argument.push('x');
        assert!(Autostart::with_args("app", exe, &[&argument]).is_err());
    }
}
