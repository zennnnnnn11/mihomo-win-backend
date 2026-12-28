use std::{
    ffi::OsStr,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::Path,
};

use windows::{
    Win32::{
        Foundation::{HANDLE, HLOCAL},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                ConvertStringSidToSidW, SDDL_REVISION_1,
            },
            PSECURITY_DESCRIPTOR, PSID,
        },
    },
    core::{Owned, PCWSTR, PWSTR},
};

use crate::{Error, Result};

pub(crate) fn wide(value: impl AsRef<OsStr>) -> Result<Vec<u16>> {
    let mut units: Vec<_> = value.as_ref().encode_wide().collect();
    if units.contains(&0) {
        return Err(Error::Invalid("embedded NUL"));
    }
    units.push(0);
    Ok(units)
}

/// Quote each argument for the Windows CRT. The limit includes the terminating NUL.
pub(crate) fn command_line(
    exe: &Path,
    args: &[impl AsRef<OsStr>],
    limit: usize,
) -> Result<Vec<u16>> {
    let mut command = Vec::new();
    let quote = u16::from(b'"');
    let slash = u16::from(b'\\');
    for arg in std::iter::once(exe.as_os_str()).chain(args.iter().map(AsRef::as_ref)) {
        if !command.is_empty() {
            command.push(u16::from(b' '));
        }
        command.push(quote);
        let mut slashes = 0;
        for ch in arg.encode_wide() {
            if ch == 0 {
                return Err(Error::Invalid("argument NUL"));
            }
            if ch == slash {
                slashes += 1;
                continue;
            }
            // Double backslashes before a quote, then escape a literal quote.
            if ch == quote {
                slashes = 2 * slashes + 1;
            }
            command.extend(std::iter::repeat_n(slash, slashes));
            slashes = 0;
            command.push(ch);
        }
        command.extend(std::iter::repeat_n(slash, 2 * slashes));
        command.push(quote);
        if command.len() >= limit {
            return Err(Error::Invalid("command line length"));
        }
    }
    command.push(0);
    Ok(command)
}

pub(crate) fn handle(object: &impl AsRawHandle) -> HANDLE {
    HANDLE(object.as_raw_handle())
}

pub(crate) fn bytes<T>() -> Result<u32> {
    Ok(size_of::<T>().try_into()?)
}

/// The SID and its backing storage must be valid for this call.
pub(crate) unsafe fn sid_string(sid: PSID) -> Result<String> {
    if sid.is_invalid() {
        return Err(Error::Invalid("null SID"));
    }
    let mut out = PWSTR::null();
    // SAFETY: Caller supplies a live SID. The output receives a new LocalAlloc string.
    unsafe { ConvertSidToStringSidW(sid, &raw mut out)? };
    // SAFETY: This is the sole owner of the returned string. HLOCAL uses LocalFree.
    let _storage = unsafe { Owned::new(HLOCAL(out.0.cast())) };
    // SAFETY: The conversion succeeded and the terminated string is still owned here.
    unsafe { out.to_string() }.map_err(|_| Error::Invalid("SID encoding"))
}

pub(crate) fn parse_sid(value: &str) -> Result<Owned<HLOCAL>> {
    let text = wide(value)?;
    let mut sid = PSID::default();
    // SAFETY: Input is terminated, output is writable and does not alias the input.
    unsafe { ConvertStringSidToSidW(PCWSTR(text.as_ptr()), &raw mut sid)? };
    // SAFETY: ConvertStringSidToSidW transferred one LocalAlloc allocation to us.
    Ok(unsafe { Owned::new(HLOCAL(sid.0)) })
}

pub(crate) fn security_descriptor(sddl: &str) -> Result<Owned<HLOCAL>> {
    let text = wide(sddl)?;
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: Input is terminated and descriptor is a fresh output slot.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(text.as_ptr()),
            SDDL_REVISION_1,
            &raw mut descriptor,
            None,
        )?;
    }
    // SAFETY: The conversion returned one LocalAlloc block, released by HLOCAL::free.
    Ok(unsafe { Owned::new(HLOCAL(descriptor.0)) })
}
