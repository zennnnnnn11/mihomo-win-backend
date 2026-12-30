//! Local byte pipes. Verify the server before Hello and authenticate every complete request.

mod auth;
#[cfg(feature = "burn")]
pub(crate) use auth::process_user_sid;
pub use auth::{
    ClientIdentity, SessionPolicy, active_console_session_id, authenticate, cleanup_console_user,
    console_user_sid, current_user_sid, verify_uninstall_user,
};

use std::{io, time::Duration};

use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, PipeMode, ServerOptions};
use windows::{
    Win32::{
        Foundation::{
            ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_PIPE_BUSY,
            ERROR_PIPE_NOT_CONNECTED, WIN32_ERROR,
        },
        Security::SECURITY_ATTRIBUTES,
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
            FILE_SHARE_NONE, FILE_WRITE_DATA, OPEN_EXISTING, SECURITY_IDENTIFICATION,
            SECURITY_SQOS_PRESENT, SYNCHRONIZE,
        },
        System::{
            Pipes::GetNamedPipeServerProcessId,
            Services::{
                OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
                SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
                SERVICE_STATUS_PROCESS, SERVICE_WIN32_OWN_PROCESS,
            },
        },
    },
    core::{Owned, PCWSTR},
};

use crate::{
    Error, Result,
    native::{bytes, handle, wide},
    process::Child,
};

pub const SERVICE_PIPE: &str = r"\\.\pipe\mihomo-win-control";
pub const MAX_INSTANCES: usize = 8;
pub const MIHOMO_SDDL: &str = "D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)";
// CreateFileW checks attribute access even on an explicit data-only open.
// FILE_APPEND_DATA would also grant FILE_CREATE_PIPE_INSTANCE.
const CLIENT_ACCESS: u32 =
    SYNCHRONIZE.0 | FILE_READ_ATTRIBUTES.0 | FILE_READ_DATA.0 | FILE_WRITE_DATA.0;
const MAX_PIPE_NAME_UNITS: usize = 256;

/// Disconnects that can race a pending server accept.
#[must_use]
pub fn disconnected(error: &io::Error) -> bool {
    matches!(
        error
            .raw_os_error()
            .map(|code| WIN32_ERROR(code.cast_unsigned())),
        Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED)
    )
}

/// The service is listening but all instances are in use.
#[must_use]
pub fn busy(error: &Error) -> bool {
    matches!(error, Error::Windows(e) if e.code() == ERROR_PIPE_BUSY.to_hresult())
}

/// Retry only transient opens while the child brings up its controller.
#[must_use]
pub fn not_ready(error: &Error) -> bool {
    busy(error)
        || matches!(error, Error::Windows(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult())
}

/// # Errors
/// Rejects noncanonical or non-user SID forms before SDDL interpolation.
pub fn validate_user_sid(owner_sid: &str) -> Result<()> {
    let rest = owner_sid
        .strip_prefix("S-1-5-21-")
        .or_else(|| owner_sid.strip_prefix("S-1-12-1-"))
        .ok_or(Error::Invalid("owner SID authority"))?;
    let mut fields = rest.split('-');
    for _ in 0..4 {
        let part = fields.next().ok_or(Error::Invalid("owner SID length"))?;
        if !part.bytes().all(|b| b.is_ascii_digit())
            || part.parse::<u32>().is_err()
            || (part.len() > 1 && part.starts_with('0'))
        {
            return Err(Error::Invalid("owner SID subauthority"));
        }
    }
    if fields.next().is_some() {
        return Err(Error::Invalid("owner SID length"));
    }
    Ok(())
}

/// # Errors
/// Only canonical numeric Windows user SIDs can be interpolated into the DACL.
pub fn service_sddl(owner_sid: &str) -> Result<String> {
    validate_user_sid(owner_sid)?;
    Ok(format!(
        "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x{CLIENT_ACCESS:08X};;;{owner_sid})"
    ))
}

fn validate_name(name: &str) -> Result<()> {
    let leaf = name
        .strip_prefix(r"\\.\pipe\")
        .ok_or(Error::Invalid("local pipe path"))?;
    if leaf.is_empty()
        || leaf.contains(['\0', '/', '\\', ':'])
        || name.encode_utf16().count() > MAX_PIPE_NAME_UNITS
    {
        return Err(Error::Invalid("pipe leaf"));
    }
    Ok(())
}

fn server(name: &str, sddl: &str, first: bool) -> Result<NamedPipeServer> {
    let descriptor = crate::native::security_descriptor(sddl)?;
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: bytes::<SECURITY_ATTRIBUTES>()?,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .max_instances(MAX_INSTANCES)
        .pipe_mode(PipeMode::Byte);
    // SAFETY: Both the attributes and their self-relative descriptor live until CreateNamedPipeW returns.
    Ok(unsafe { options.create_with_security_attributes_raw(name, (&raw mut attributes).cast())? })
}

/// Keep a live instance across accepts so the name cannot be reclaimed in between.
pub struct Listener {
    name: String,
    sddl: String,
    pending: Option<NamedPipeServer>,
}

impl Listener {
    /// Call within a Tokio I/O runtime.
    ///
    /// # Errors
    /// Fails on invalid input, name collision or Windows/driver failure.
    pub fn bind(name: &str, owner_sid: &str) -> Result<Self> {
        validate_name(name)?;
        let sddl = service_sddl(owner_sid)?;
        let pending = server(name, &sddl, true)?;
        Ok(Self {
            name: name.to_owned(),
            sddl,
            pending: Some(pending),
        })
    }

    /// # Errors
    /// Fails on connect or replacement error. Reserve capacity for the next listener.
    pub async fn accept(&mut self) -> Result<NamedPipeServer> {
        self.accept_with_capacity(true).await
    }

    /// At the kernel instance limit, hand out the last listener without
    /// creating a ninth. Call replenish while other instances are held.
    ///
    /// # Errors
    /// Fails on an exhausted listener or a Windows connection/creation error.
    pub async fn accept_with_capacity(&mut self, spare: bool) -> Result<NamedPipeServer> {
        let pending = self
            .pending
            .as_ref()
            .ok_or(Error::Invalid("listener capacity"))?;
        if let Err(e) = pending.connect().await {
            // A client can vanish before ConnectNamedPipe. Keep ownership
            // of the name while resetting this disconnected instance.
            if disconnected(&e) {
                let _ = pending.disconnect();
            }
            return Err(e.into());
        }
        let next = spare
            .then(|| server(&self.name, &self.sddl, false))
            .transpose()?;
        std::mem::replace(&mut self.pending, next).ok_or(Error::Invalid("listener state"))
    }

    /// # Errors
    /// Fails if there is no free kernel slot for the next listener.
    pub fn replenish(&mut self) -> Result<()> {
        if self.pending.is_none() {
            self.pending = Some(server(&self.name, &self.sddl, false)?);
        }
        Ok(())
    }
}

pub(crate) fn open(name: &str) -> Result<NamedPipeClient> {
    validate_name(name)?;
    let name = wide(name)?;
    // SAFETY: Null-terminated local path. This opens an overlapped handle with no inherited security.
    let pipe = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            CLIENT_ACCESS,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            None,
        )?
    };
    // SAFETY: Tokio takes sole ownership of the fresh overlapped pipe, even on registration failure.
    Ok(unsafe { NamedPipeClient::from_raw_handle(pipe.0)? })
}

/// # Errors
/// Rejects an unavailable, zero or mismatched server PID.
pub fn verify_server(client: &NamedPipeClient, expected: u32) -> Result<()> {
    let mut pid = 0;
    // SAFETY: The connected handle remains borrowed and pid is writable.
    unsafe { GetNamedPipeServerProcessId(handle(client), &raw mut pid)? };
    if pid == 0 || pid != expected {
        return Err(Error::Denied("pipe server PID"));
    }
    Ok(())
}

/// # Errors
/// Only a running, dedicated SCM service with a usable PID is accepted.
pub fn service_pid(name: &str) -> Result<u32> {
    let name = wide(name)?;
    // SAFETY: Null parameters select the local active service database.
    let scm = unsafe { OpenSCManagerW(None, None, SC_MANAGER_CONNECT)? };
    // SAFETY: The returned SCM handle requires exactly one CloseServiceHandle.
    let scm = unsafe { Owned::new(scm) };
    // SAFETY: Manager is live and name is terminated.
    let service = unsafe { OpenServiceW(*scm, PCWSTR(name.as_ptr()), SERVICE_QUERY_STATUS)? };
    // SAFETY: The distinct service handle is now owned until scope exit.
    let service = unsafe { Owned::new(service) };
    let mut status = SERVICE_STATUS_PROCESS::default();
    // SAFETY: This repr(C) struct contains only nine initialized DWORDs. No other access during query.
    let buffer = unsafe {
        std::slice::from_raw_parts_mut(
            (&raw mut status).cast::<u8>(),
            size_of::<SERVICE_STATUS_PROCESS>(),
        )
    };
    let mut needed = 0;
    // SAFETY: Buffer layout matches the requested class. Both output areas are disjoint.
    unsafe {
        QueryServiceStatusEx(
            *service,
            SC_STATUS_PROCESS_INFO,
            Some(buffer),
            &raw mut needed,
        )?;
    };
    if status.dwServiceType != SERVICE_WIN32_OWN_PROCESS
        || status.dwCurrentState != SERVICE_RUNNING
        || status.dwProcessId == 0
    {
        return Err(Error::Denied("service is not running in its own process"));
    }
    Ok(status.dwProcessId)
}

/// # Errors
/// Returns no transport until the running service and pipe server agree.
pub fn connect_service(service_name: &str) -> Result<NamedPipeClient> {
    connect_service_at(service_name, SERVICE_PIPE)
}

/// # Errors
/// Rejects invalid pipe names, unavailable services and mismatched server PIDs.
pub fn connect_service_at(service_name: &str, pipe_name: &str) -> Result<NamedPipeClient> {
    let client = open(pipe_name)?;
    verify_server(&client, service_pid(service_name)?)?;
    Ok(client)
}

/// # Errors
/// Rejects an exited child or a server that does not belong to it.
pub fn connect_child(name: &str, child: &Child) -> Result<NamedPipeClient> {
    let client = open(name)?;
    verify_server(&client, child.id())?;
    if child.wait(Duration::ZERO)?.is_some() {
        return Err(Error::Denied("controller exited"));
    }
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_retry_the_documented_pipe_failures() {
        use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
        for code in [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED] {
            assert!(disconnected(&io::Error::from_raw_os_error(
                code.0.cast_signed()
            )));
        }
        for code in [ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_ACCESS_DENIED] {
            let error = Error::Windows(windows::core::Error::from_hresult(code.to_hresult()));
            assert_eq!(busy(&error), code == ERROR_PIPE_BUSY);
            assert_eq!(not_ready(&error), code != ERROR_ACCESS_DENIED);
            assert!(!disconnected(&io::Error::from_raw_os_error(
                code.0.cast_signed()
            )));
        }
        assert!(!disconnected(&io::Error::other("disconnected")));
        assert!(!not_ready(&Error::Denied("controller PID")));
        // Same status bits, different facility.
        let other = windows::core::HRESULT(ERROR_PIPE_BUSY.to_hresult().0 ^ (1 << 16));
        let error = Error::Windows(windows::core::Error::from_hresult(other));
        assert!(!busy(&error));
        assert!(!not_ready(&error));
    }

    #[test]
    fn descriptors_grant_exact_rights() {
        assert_eq!(
            service_sddl("S-1-5-21-11-22-33-1001").unwrap(),
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100083;;;S-1-5-21-11-22-33-1001)"
        );
        assert_eq!(MIHOMO_SDDL, "D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)");
        assert_eq!(CLIENT_ACCESS, 0x0010_0083);
        assert!(service_sddl("S-1-12-1-1-2-3-4").is_ok());
        for sid in [
            "WD",
            "S-1-1-0",
            "S-1-5-21-1-2-3-4)(A;;GA;;;WD",
            "S-1-5-21-1-2-3-4\0",
            "S-1-5-21-1-2-3-4294967296",
        ] {
            assert!(service_sddl(sid).is_err());
        }
    }

    #[test]
    fn local_pipes_only() {
        assert!(validate_name(SERVICE_PIPE).is_ok());
        for path in [
            r"\\host\pipe\test",
            r"\\.\pipe\",
            r"\\.\pipe\foo\bar",
            "\\\\.\\pipe\\x\0y",
        ] {
            assert!(validate_name(path).is_err());
        }
    }
}
