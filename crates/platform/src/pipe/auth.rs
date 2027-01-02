use std::{marker::PhantomData, num::NonZeroU32, rc::Rc};

use tokio::net::windows::named_pipe::NamedPipeServer;
use windows::{
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE},
        Security::{
            GetTokenInformation, ImpersonateLoggedOnUser, RevertToSelf,
            TOKEN_APPCONTAINER_INFORMATION, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS,
            TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenAppContainerSid,
            TokenImpersonationLevel, TokenIntegrityLevel, TokenIsAppContainer, TokenLogonSid,
            TokenSessionId, TokenUser,
        },
        System::{
            Pipes::{GetNamedPipeClientProcessId, ImpersonateNamedPipeClient},
            SystemServices::{SE_GROUP_LOGON_ID, SECURITY_MANDATORY_MEDIUM_RID},
            Threading::{
                GetCurrentProcess, GetCurrentThread, OpenProcess, OpenProcessToken,
                OpenThreadToken, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
    },
    core::Owned,
};

use crate::{
    Error, Result,
    native::{handle, sid_string},
};

struct ImpersonationGuard(PhantomData<Rc<()>>);

impl ImpersonationGuard {
    fn enter(server: &NamedPipeServer) -> Result<Self> {
        // SAFETY: Server handle is live. Success immediately installs a synchronous !Send guard.
        unsafe { ImpersonateNamedPipeClient(handle(server))? };
        Ok(Self(PhantomData))
    }
}

impl Drop for ImpersonationGuard {
    fn drop(&mut self) {
        // SAFETY: Only the impersonating thread can own this guard. Never continue if revert fails.
        if unsafe { RevertToSelf() }.is_err() {
            std::process::abort();
        }
    }
}

struct Info(Vec<usize>);

impl Info {
    fn query(token: HANDLE, class: TOKEN_INFORMATION_CLASS, minimum: usize) -> Result<Self> {
        let mut size = 0;
        // SAFETY: A null buffer and zero length are the documented size probe.
        let probe = unsafe { GetTokenInformation(token, class, None, 0, &raw mut size) };
        match probe {
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() => (),
            Err(e) => return Err(e.into()),
            Ok(()) => return Err(Error::Invalid("token size probe")),
        }
        let mut data = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        let mut written = 0;
        // SAFETY: The pointer-aligned buffer spans at least size bytes and is not moved during use.
        unsafe {
            GetTokenInformation(
                token,
                class,
                Some(data.as_mut_ptr().cast()),
                size,
                &raw mut written,
            )?;
        };
        if (written as usize) < minimum || written > size {
            return Err(Error::Invalid("token data length"));
        }
        Ok(Self(data))
    }

    fn dword(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<u32> {
        let info = Self::query(token, class, size_of::<u32>())?;
        // SAFETY: The result has at least one aligned initialized DWORD.
        Ok(unsafe { info.0.as_ptr().cast::<u32>().read() })
    }
}

fn user(token: HANDLE) -> Result<String> {
    let data = Info::query(token, TokenUser, size_of::<TOKEN_USER>())?;
    // SAFETY: This query returned an aligned TOKEN_USER with an inline SID allocation.
    let info = unsafe { &*data.0.as_ptr().cast::<TOKEN_USER>() };
    // SAFETY: The user SID is borrowed only while data is live.
    unsafe { sid_string(info.User.Sid) }
}

fn logon(token: HANDLE) -> Result<String> {
    let data = Info::query(token, TokenLogonSid, size_of::<TOKEN_GROUPS>())?;
    // SAFETY: TokenLogonSid returns TOKEN_GROUPS. We require exactly one inline entry.
    let groups = unsafe { &*data.0.as_ptr().cast::<TOKEN_GROUPS>() };
    let flag = SE_GROUP_LOGON_ID.cast_unsigned();
    if groups.GroupCount != 1 || groups.Groups[0].Attributes & flag != flag {
        return Err(Error::Denied("missing logon SID"));
    }
    // SAFETY: The group SID references the live token buffer.
    unsafe { sid_string(groups.Groups[0].Sid) }
}

fn integrity(token: HANDLE) -> Result<u32> {
    let data = Info::query(
        token,
        TokenIntegrityLevel,
        size_of::<TOKEN_MANDATORY_LABEL>(),
    )?;
    // SAFETY: The checked buffer contains a TOKEN_MANDATORY_LABEL for this class.
    let label = unsafe { &*data.0.as_ptr().cast::<TOKEN_MANDATORY_LABEL>() };
    // SAFETY: The label SID belongs to data and is copied before data drops.
    let sid = unsafe { sid_string(label.Label.Sid)? };
    sid.strip_prefix("S-1-16-")
        .and_then(|rid| rid.parse().ok())
        .ok_or(Error::Denied("integrity SID"))
}

/// # Errors
/// Fails if the process token or its user SID is unavailable.
pub fn current_user_sid() -> Result<String> {
    // SAFETY: The pseudo-handle remains valid and must not be closed.
    let process = unsafe { GetCurrentProcess() };
    process_user_sid(process)
}

pub(crate) fn process_user_sid(process: HANDLE) -> Result<String> {
    user(*primary_token(process)?)
}

fn primary_token(process: HANDLE) -> Result<Owned<HANDLE>> {
    let mut token = HANDLE::default();
    // SAFETY: Query-only token requested into fresh storage.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token)? };
    // SAFETY: The successful call transfers one closable token handle.
    Ok(unsafe { Owned::new(token) })
}

fn interactive_id(raw: u32) -> Option<NonZeroU32> {
    NonZeroU32::new(raw).filter(|id| id.get() != u32::MAX)
}

mod session;
#[cfg(feature = "burn")]
pub(crate) use session::current_active;

/// # Errors
/// Requires a verified active owner. Empty direct MSI enrollment requires the physical console.
pub fn interactive_user_sid(expected: Option<&str>) -> Result<String> {
    session::user(expected, true).map(|(_, sid)| sid)
}

// Retention can skip HKCU. Purge must prove whose data it erases.
fn enrolled<T>(expected: &str, purge: bool, candidate: Result<(T, String)>) -> Result<Option<T>> {
    match candidate {
        Ok((token, sid)) if sid == expected => Ok(Some(token)),
        _ if !purge => Ok(None),
        Ok(_) => Err(Error::Denied("different interactive session user")),
        Err(error) => Err(error),
    }
}

fn with_interactive_user(
    expected: &str,
    purge: bool,
    action: impl FnOnce(HANDLE) -> Result<()>,
) -> Result<()> {
    let Some(token) = enrolled(expected, purge, session::user(Some(expected), false))? else {
        return Ok(());
    };
    // SAFETY: The verified WTS primary token stays live until after the thread
    // reverts. Only synchronous internal operations run inside this scope.
    unsafe { ImpersonateLoggedOnUser(*token)? };
    let _guard = ImpersonationGuard(PhantomData);
    action(*token)
}

/// Refuse purge while the enrolled user still needs the proxy recovery client.
///
/// # Errors
/// Fails on an interactive session mismatch, inaccessible profile or outstanding journal.
pub fn verify_uninstall_user(expected: &str) -> Result<()> {
    with_interactive_user(expected, true, crate::paths::verify_proxy_recovered)
}

/// Remove only the enrolled desktop's matching startup entry and optional local data.
///
/// # Errors
/// Purge requires the enrolled interactive session. Both modes reject unsafe impersonation.
pub fn cleanup_interactive_user(expected: &str, app: &std::path::Path, purge: bool) -> Result<()> {
    with_interactive_user(expected, purge, |token| {
        if purge {
            crate::paths::verify_proxy_recovered(token)?;
        }
        crate::autostart::Autostart::with_args("Mihomo", app, &["--silent"])?.remove_owned()?;
        if purge {
            crate::paths::purge_local_data(token)?;
        }
        Ok(())
    })
}

/// Selected by trusted service policy independently of the client's claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPolicy {
    /// Require an active local desktop or remote session owned by the enrolled user.
    Interactive,
    /// Require a specific provisioned session, including zero for explicit headless use.
    Exact(u32),
}

/// Returned by [`authenticate`] after screening and matching both Windows tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIdentity {
    pub user_sid: String,
    pub logon_sid: String,
    pub session_id: u32,
    pub integrity_level: u32,
}

impl ClientIdentity {
    /// Pass `None` only on the first frame, then bind the returned identity's logon SID.
    ///
    /// # Errors
    /// Rejects an untrusted user, mismatched session or changed logon.
    pub fn authorize(
        &self,
        owner: &str,
        policy: SessionPolicy,
        bound_logon: Option<&str>,
    ) -> Result<()> {
        if !trusted_user(&self.user_sid, self.integrity_level)
            || self.user_sid != owner
            || bound_logon.is_some_and(|sid| self.logon_sid != sid)
        {
            return Err(Error::Denied("pipe identity mismatch"));
        }
        match policy {
            SessionPolicy::Interactive => session::authorize(
                interactive_id(self.session_id).ok_or(Error::Denied("invalid session"))?,
                owner,
            ),
            SessionPolicy::Exact(id) if id == self.session_id => Ok(()),
            SessionPolicy::Exact(_) => Err(Error::Denied("wrong session")),
        }
    }
}

fn trusted_user(user: &str, integrity: u32) -> bool {
    user != "S-1-5-7" && integrity >= SECURITY_MANDATORY_MEDIUM_RID.cast_unsigned()
}

fn screen(level: Option<u32>, app_container: u32, rid: u32, user: &str) -> Result<()> {
    if level == Some(0) || app_container != 0 || !trusted_user(user, rid) {
        return Err(Error::Denied("untrusted pipe token"));
    }
    Ok(())
}

fn identity(token: HANDLE, level: Option<u32>) -> Result<ClientIdentity> {
    let user_sid = user(token)?;
    let integrity_level = integrity(token)?;
    screen(
        level,
        Info::dword(token, TokenIsAppContainer)?,
        integrity_level,
        &user_sid,
    )?;
    let data = Info::query(
        token,
        TokenAppContainerSid,
        size_of::<TOKEN_APPCONTAINER_INFORMATION>(),
    )?;
    // SAFETY: This class returns an aligned TOKEN_APPCONTAINER_INFORMATION, checked above.
    let container = unsafe { &*data.0.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>() };
    if !container.TokenAppContainer.is_invalid() {
        return Err(Error::Denied("AppContainer SID"));
    }
    Ok(ClientIdentity {
        user_sid,
        logon_sid: logon(token)?,
        session_id: Info::dword(token, TokenSessionId)?,
        integrity_level,
    })
}

fn request_identity(server: &NamedPipeServer) -> Result<ClientIdentity> {
    let _guard = ImpersonationGuard::enter(server)?;
    // SAFETY: This thread pseudo-handle is used synchronously and never closed.
    let thread = unsafe { GetCurrentThread() };
    let mut raw = HANDLE::default();
    // SAFETY: OpenAsSelf permits querying identification-level clients without delegation.
    unsafe { OpenThreadToken(thread, TOKEN_QUERY, true, &raw mut raw)? };
    // SAFETY: Successful token open transfers a handle needing one CloseHandle.
    let token = unsafe { Owned::new(raw) };
    identity(*token, Some(Info::dword(*token, TokenImpersonationLevel)?))
}

/// Call synchronously after reading a full request, before dispatch or any await.
/// Compare the result with the enrolled SID, session policy and previous logon.
///
/// # Errors
/// Fails closed on impersonation, identity or trust failures. Reversion failure aborts.
pub fn authenticate(server: &NamedPipeServer) -> Result<ClientIdentity> {
    let request = request_identity(server)?;
    // Never rely solely on TokenIsAppContainer=0 for an identification-level token.
    // Reversion has completed. The primary token can only veto the request identity.
    let mut pid = 0;
    // SAFETY: The server remains connected and the PID output is writable.
    unsafe { GetNamedPipeClientProcessId(handle(server), &raw mut pid)? };
    // SAFETY: Only limited query access is requested, without inheritance.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)? };
    // SAFETY: OpenProcess returned a fresh handle needing one CloseHandle.
    let process = unsafe { Owned::new(raw) };
    let token = primary_token(*process)?;
    if identity(*token, None)? != request {
        return Err(Error::Denied("pipe client process identity mismatch"));
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_skips_an_unavailable_owner_but_purge_requires_one() -> Result<()> {
        for purge in [false, true] {
            assert_eq!(enrolled("owner", purge, Ok((7, "owner".into())))?, Some(7));
        }
        for console in [Ok((7, "other".into())), Err(Error::Denied("no console"))] {
            assert_eq!(enrolled("owner", false, console)?, None);
        }
        assert!(enrolled("owner", true, Ok((7, "other".into()))).is_err());
        assert!(enrolled::<u32>("owner", true, Err(Error::Denied("no console"))).is_err());
        Ok(())
    }

    #[test]
    fn interactive_id_excludes_service_and_detached_sessions() {
        assert_eq!(interactive_id(0), None);
        assert_eq!(interactive_id(u32::MAX), None);
        assert_eq!(interactive_id(42), NonZeroU32::new(42));
    }

    #[test]
    fn reject_untrusted_tokens_before_session_policy() {
        assert!(screen(Some(1), 0, 8192, "owner").is_ok());
        assert!(screen(Some(1), 0, 8191, "owner").is_err());
        assert!(screen(Some(0), 0, 8192, "owner").is_err());
        assert!(screen(Some(1), 1, 8192, "owner").is_err());
        assert!(screen(None, 1, 8192, "owner").is_err());
        assert!(screen(Some(1), 0, 8192, "S-1-5-7").is_err());
    }

    #[test]
    fn exact_session_zero_still_requires_a_trusted_bound_user() {
        let mut id = ClientIdentity {
            user_sid: "owner".into(),
            logon_sid: "logon".into(),
            session_id: 0,
            integrity_level: 8192,
        };
        let interactive = SessionPolicy::Interactive;
        let headless = SessionPolicy::Exact(0);
        assert!(id.authorize("owner", interactive, None).is_err());
        assert!(id.authorize("owner", headless, None).is_ok());
        assert!(id.authorize("owner", headless, Some("logon")).is_ok());
        assert!(id.authorize("other", headless, Some("logon")).is_err());
        assert!(id.authorize("owner", headless, Some("old")).is_err());
        assert!(
            id.authorize("owner", SessionPolicy::Exact(1), None)
                .is_err()
        );
        id.integrity_level = 8191;
        assert!(id.authorize("owner", headless, None).is_err());
        id.integrity_level = 8192;
        id.user_sid = "S-1-5-7".into();
        assert!(id.authorize("S-1-5-7", headless, None).is_err());
    }

    #[test]
    fn interactive_rejects_wrong_owner_or_logon_before_wts() {
        let id = ClientIdentity {
            user_sid: "owner".into(),
            logon_sid: "logon".into(),
            session_id: 1,
            integrity_level: 8192,
        };
        let policy = SessionPolicy::Interactive;

        assert!(id.authorize("other", policy, None).is_err());
        assert!(id.authorize("owner", policy, Some("old")).is_err());
    }
}
