use super::{WinInetBackend, normalize_bypass};
use crate::{
    Error, Result,
    native::{bytes, wide},
    status::ProxySettings,
};
use windows::{
    Win32::{
        Foundation::HGLOBAL,
        Networking::WinInet::{
            INTERNET_OPTION_PER_CONNECTION_OPTION, INTERNET_OPTION_REFRESH,
            INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_PER_CONN, INTERNET_PER_CONN_AUTOCONFIG_URL,
            INTERNET_PER_CONN_FLAGS, INTERNET_PER_CONN_FLAGS_UI, INTERNET_PER_CONN_OPTION_LISTW,
            INTERNET_PER_CONN_OPTIONW, INTERNET_PER_CONN_PROXY_BYPASS,
            INTERNET_PER_CONN_PROXY_SERVER, InternetQueryOptionW, InternetSetOptionW,
        },
    },
    core::{Owned, PWSTR},
};

/// Current user's `WinINet` settings. Never use from the service.
#[derive(Clone, Copy)]
pub struct WinInet;

fn options(flags: INTERNET_PER_CONN) -> [INTERNET_PER_CONN_OPTIONW; 4] {
    [
        flags,
        INTERNET_PER_CONN_PROXY_SERVER,
        INTERNET_PER_CONN_PROXY_BYPASS,
        INTERNET_PER_CONN_AUTOCONFIG_URL,
    ]
    .map(|option| INTERNET_PER_CONN_OPTIONW {
        dwOption: option,
        ..Default::default()
    })
}

fn pointer(value: &mut Option<Vec<u16>>) -> PWSTR {
    value
        .as_mut()
        .map_or(PWSTR::null(), |v| PWSTR(v.as_mut_ptr()))
}

fn list(
    connection: &mut Option<Vec<u16>>,
    fields: &mut [INTERNET_PER_CONN_OPTIONW; 4],
) -> Result<INTERNET_PER_CONN_OPTION_LISTW> {
    Ok(INTERNET_PER_CONN_OPTION_LISTW {
        dwSize: bytes::<INTERNET_PER_CONN_OPTION_LISTW>()?,
        pszConnection: pointer(connection),
        dwOptionCount: 4,
        dwOptionError: 0,
        pOptions: fields.as_mut_ptr(),
    })
}

struct QueryOptions([INTERNET_PER_CONN_OPTIONW; 4]);

impl Drop for QueryOptions {
    fn drop(&mut self) {
        // Free even partial query results before attempting the legacy flags fallback.
        for option in &self.0[1..] {
            // SAFETY: Only these three string options use pszValue, initialized to null.
            let value = unsafe { option.Value.pszValue };
            if !value.is_null() {
                // SAFETY: WinINet allocates each string separately and requires GlobalFree.
                let _allocation = unsafe { Owned::new(HGLOBAL(value.0.cast())) };
            }
        }
    }
}

impl QueryOptions {
    fn string(&self, index: usize) -> Result<Option<String>> {
        // SAFETY: Callers pass a string option index after a successful query.
        let ptr = unsafe { self.0[index].Value.pszValue };
        if ptr.is_null() {
            return Ok(None);
        }
        // SAFETY: The returned string is terminated and remains owned by self during the copy.
        unsafe { ptr.to_string() }
            .map(Some)
            .map_err(|_| Error::Invalid("proxy UTF-16"))
    }
}

fn query(connection: Option<&str>, flags: INTERNET_PER_CONN) -> Result<ProxySettings> {
    let mut name = connection.map(wide).transpose()?;
    let mut fields = QueryOptions(options(flags));
    let mut request = list(&mut name, &mut fields.0)?;
    let mut size = request.dwSize;
    // SAFETY: The list, its connection string, and all four writable option slots remain live.
    unsafe {
        InternetQueryOptionW(
            None,
            INTERNET_OPTION_PER_CONNECTION_OPTION,
            Some((&raw mut request).cast()),
            &raw mut size,
        )?;
    };
    Ok(ProxySettings {
        // SAFETY: The first option is the successfully queried DWORD flags field.
        flags: unsafe { fields.0[0].Value.dwValue },
        server: fields.string(1)?,
        bypass: fields.string(2)?,
        auto_config_url: fields.string(3)?,
    })
}

impl WinInetBackend for WinInet {
    fn query(&self, connection: Option<&str>) -> Result<ProxySettings> {
        match query(connection, INTERNET_PER_CONN(INTERNET_PER_CONN_FLAGS_UI)) {
            Err(Error::Windows(_)) => query(connection, INTERNET_PER_CONN_FLAGS),
            result => result,
        }
    }

    fn apply(&mut self, connection: Option<&str>, settings: &ProxySettings) -> Result<()> {
        let mut name = connection.map(wide).transpose()?;
        let mut fields = options(INTERNET_PER_CONN_FLAGS);
        fields[0].Value.dwValue = settings.flags;
        // Direct callers of the native adapter can bypass SystemProxyManager.
        let bypass = settings
            .bypass
            .as_deref()
            .map(normalize_bypass)
            .transpose()?;
        let mut strings = [
            settings.server.as_deref(),
            bypass.as_deref(),
            settings.auto_config_url.as_deref(),
        ]
        .map(|v| v.map(wide).transpose());
        for (option, value) in fields[1..].iter_mut().zip(&mut strings) {
            option.Value.pszValue =
                pointer(value.as_mut().map_err(|_| Error::Invalid("proxy string"))?);
        }
        let mut request = list(&mut name, &mut fields)?;
        // SAFETY: The list (including dwOptionError) is writable. The field
        // array and all backing UTF-16 buffers live through the synchronous set.
        unsafe {
            InternetSetOptionW(
                None,
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                Some((&raw mut request).cast()),
                request.dwSize,
            )?;
        };
        // SAFETY: Global settings-changed notification takes no buffer.
        let changed =
            unsafe { InternetSetOptionW(None, INTERNET_OPTION_SETTINGS_CHANGED, None, 0) };
        // SAFETY: Global refresh takes no buffer. Attempt it even if the previous notification failed.
        let refresh = unsafe { InternetSetOptionW(None, INTERNET_OPTION_REFRESH, None, 0) };
        changed?;
        refresh?;
        Ok(())
    }
}
