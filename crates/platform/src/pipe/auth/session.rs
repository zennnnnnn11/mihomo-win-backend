//! WTS always runs as the caller, never under pipe impersonation.
use super::{ClientIdentity, Error, HANDLE, NonZeroU32, Owned, Result, identity};
use windows::{
    Win32::System::RemoteDesktop::{
        WTS_CONNECTSTATE_CLASS, WTSActive, WTSConnectQuery, WTSConnectState, WTSConnected,
        WTSDisconnected, WTSEnumerateSessionsW, WTSFreeMemory, WTSGetActiveConsoleSessionId,
        WTSQuerySessionInformationW, WTSQueryUserToken,
    },
    core::PWSTR,
};

struct WtsBuffer(*mut std::ffi::c_void);

impl Drop for WtsBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Only successful non-Ex WTS allocations enter this sole owner.
            unsafe { WTSFreeMemory(self.0) };
        }
    }
}

fn state(id: NonZeroU32) -> Result<WTS_CONNECTSTATE_CLASS> {
    let mut data = PWSTR::null();
    let mut bytes = 0;
    // SAFETY: Local server, explicit session and live outputs for this synchronous query.
    unsafe {
        WTSQuerySessionInformationW(
            None,
            id.get(),
            WTSConnectState,
            &raw mut data,
            &raw mut bytes,
        )?;
    };
    let _buffer = WtsBuffer(data.0.cast());
    if data.is_null() || bytes as usize != size_of::<WTS_CONNECTSTATE_CLASS>() {
        return Err(Error::Invalid("WTS state buffer"));
    }
    // SAFETY: WTSConnectState returns one binary integer of the checked size, still owned above.
    Ok(unsafe { data.0.cast::<WTS_CONNECTSTATE_CLASS>().read_unaligned() })
}

fn active_ids() -> Result<Vec<NonZeroU32>> {
    let mut data = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: Local server, reserved zero, version one, valid output slots.
    unsafe { WTSEnumerateSessionsW(None, 0, 1, &raw mut data, &raw mut count)? };
    let _buffer = WtsBuffer(data.cast());
    if count == 0 {
        return Ok(Vec::new());
    }
    if data.is_null()
        || !data.is_aligned()
        || (count as usize)
            > isize::MAX as usize
                / size_of::<windows::Win32::System::RemoteDesktop::WTS_SESSION_INFOW>()
    {
        return Err(Error::Invalid("WTS session list"));
    }
    // SAFETY: WTS returned count initialized, aligned records. No borrowed data escapes the guard.
    let sessions = unsafe { std::slice::from_raw_parts(data, count as usize) };
    Ok(sessions
        .iter()
        .filter(|s| s.State == WTSActive)
        .filter_map(|s| super::interactive_id(s.SessionId))
        .collect())
}

type User = (Owned<HANDLE>, ClientIdentity);

fn require_active(value: WTS_CONNECTSTATE_CLASS) -> Result<()> {
    if value == WTSActive {
        Ok(())
    } else if [WTSConnected, WTSConnectQuery, WTSDisconnected].contains(&value) {
        // A reconnect can pass through Connected before the desktop is active.
        Err(Error::InactiveSession)
    } else {
        Err(Error::Denied("inactive session"))
    }
}

fn verified(id: NonZeroU32) -> Result<User> {
    require_active(state(id)?)?;
    let mut token = HANDLE::default();
    // SAFETY: Valid nonzero session, process is no longer impersonating, output is live.
    if let Err(error) = unsafe { WTSQueryUserToken(id.get(), &raw mut token) } {
        // Disconnect can race the first query. Only a confirmed transition
        // may turn a token failure into a retryable transport loss.
        if matches!(
            state(id).and_then(require_active),
            Err(Error::InactiveSession)
        ) {
            return Err(Error::InactiveSession);
        }
        return Err(error.into());
    }
    // SAFETY: Success transferred exactly one CloseHandle obligation.
    let token = unsafe { Owned::new(token) };
    let client = identity(*token, None)?;
    super::super::validate_user_sid(&client.user_sid)?;
    if client.session_id != id.get() {
        return Err(Error::Denied("session token mismatch"));
    }
    require_active(state(id)?)?;
    Ok((token, client))
}

pub(super) fn authorize(id: NonZeroU32, owner: &str) -> Result<()> {
    let (_, client) = verified(id)?;
    if client.user_sid != owner {
        return Err(Error::Denied("different interactive user"));
    }
    Ok(())
}

fn select(
    physical: Option<NonZeroU32>,
    expected: Option<&str>,
    active: &[ClientIdentity],
) -> Result<usize> {
    let mut eligible = active
        .iter()
        .enumerate()
        .filter(|(_, c)| expected.is_none_or(|sid| c.user_sid == sid));
    if let Some((index, _)) = eligible
        .clone()
        .find(|(_, c)| physical.is_some_and(|id| id.get() == c.session_id))
    {
        return Ok(index);
    }
    let first = eligible.next();
    match (expected, first, eligible.next()) {
        (Some(_), Some((index, _)), None) => Ok(index),
        _ => Err(Error::Denied("no unique active user")),
    }
}

fn snapshot(expected: Option<&str>, enrollment: bool) -> Result<User> {
    // SAFETY: Numeric hint only, never authorizes a token by itself.
    let physical = super::interactive_id(unsafe { WTSGetActiveConsoleSessionId() });
    let mut clients = Vec::new();
    let mut tokens = Vec::new();
    for id in active_ids()? {
        let (token, client) = verified(id)?;
        tokens.push(token);
        clients.push(client);
    }
    // A public MSI property may veto enrollment, never choose between principals.
    if enrollment && expected.is_some_and(|sid| clients.iter().any(|c| c.user_sid != sid)) {
        return Err(Error::Denied("conflicting active users"));
    }
    let index = select(physical, expected, &clients)?;
    Ok((tokens.swap_remove(index), clients.swap_remove(index)))
}

pub(super) fn user(expected: Option<&str>, enrollment: bool) -> Result<(Owned<HANDLE>, String)> {
    let (_, first) = snapshot(expected, enrollment)?;
    let (token, current) = snapshot(expected, enrollment)?;
    if current != first {
        return Err(Error::Denied("interactive session changed"));
    }
    Ok((token, current.user_sid))
}

#[cfg(feature = "burn")]
pub(crate) fn current_active() -> Result<NonZeroU32> {
    use windows::Win32::Security::TokenSessionId;
    // SAFETY: Borrowed process pseudo-handle used only to open its primary token.
    let process = unsafe { windows::Win32::System::Threading::GetCurrentProcess() };
    let token = super::primary_token(process)?;
    let id = super::interactive_id(super::Info::dword(*token, TokenSessionId)?)
        .ok_or(Error::Denied("session zero"))?;
    require_active(state(id)?)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_three_session_selections() {
        for mut pattern in 0..27 {
            let mut clients = Vec::new();
            for session_id in 1..=3 {
                let code = pattern % 3;
                pattern /= 3;
                if code != 0 {
                    clients.push(ClientIdentity {
                        session_id,
                        user_sid: if code == 1 { "a" } else { "b" }.into(),
                        logon_sid: "logon".into(),
                        integrity_level: 8192,
                    });
                }
            }
            for physical in 0..=4 {
                for expected in [None, Some("a"), Some("b")] {
                    let matching: Vec<_> = clients
                        .iter()
                        .filter(|c| expected.is_none_or(|sid| sid == c.user_sid))
                        .map(|c| c.session_id)
                        .collect();
                    let wanted = if matching.contains(&physical) {
                        Some(physical)
                    } else if expected.is_some() && matching.len() == 1 {
                        Some(matching[0])
                    } else {
                        None
                    };
                    for _ in 0..2 {
                        clients.reverse();
                        assert_eq!(
                            select(NonZeroU32::new(physical), expected, &clients)
                                .ok()
                                .map(|i| clients[i].session_id),
                            wanted
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn state_gate() {
        for value in -1..=10 {
            let result = require_active(WTS_CONNECTSTATE_CLASS(value));
            assert_eq!(result.is_ok(), value == 0);
            assert_eq!(
                matches!(result, Err(Error::InactiveSession)),
                matches!(value, 1 | 2 | 4)
            );
        }
    }
}
