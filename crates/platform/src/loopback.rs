//! `AppContainer` enumeration and serialized read-modify-write of the exemption list.

use std::{collections::HashSet, sync::Mutex};
use windows::Win32::{
    Foundation::{HANDLE, WIN32_ERROR},
    NetworkManagement::WindowsFirewall::{
        INET_FIREWALL_APP_CONTAINER, NetworkIsolationEnumAppContainers,
        NetworkIsolationFreeAppContainers, NetworkIsolationGetAppContainerConfig,
        NetworkIsolationSetAppContainerConfig,
    },
    Security::{PSID, SID_AND_ATTRIBUTES},
    System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapFree},
};

use crate::{
    Error, Result,
    native::{parse_sid, sid_string},
    status::LoopbackStatus,
};

static WRITER: Mutex<()> = Mutex::new(());

struct Containers {
    data: *mut INET_FIREWALL_APP_CONTAINER,
    count: u32,
}

impl Containers {
    fn enumerate() -> Result<Self> {
        let mut data = std::ptr::null_mut();
        let mut count = 0;
        // SAFETY: Both outputs are distinct writable slots, no callbacks are registered.
        let result = unsafe { NetworkIsolationEnumAppContainers(0, &raw mut count, &raw mut data) };
        WIN32_ERROR(result).ok()?;
        Ok(Self { data, count })
    }

    fn entries(&self) -> Result<&[INET_FIREWALL_APP_CONTAINER]> {
        if self.count == 0 {
            return Ok(&[]);
        }
        if self.data.is_null() {
            return Err(Error::Invalid("container array"));
        }
        // SAFETY: The API returned count initialized entries, kept alive by this guard.
        Ok(unsafe { std::slice::from_raw_parts(self.data, self.count as usize) })
    }

    fn contains(&self, sid: &str) -> Result<bool> {
        for item in self.entries()? {
            // SAFETY: The enumeration owns the SID for the duration of the comparison.
            if unsafe { sid_string(PSID(item.appContainerSid.cast()))? } == sid {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Drop for Containers {
    fn drop(&mut self) {
        if !self.data.is_null() {
            // SAFETY: This is the original enumeration allocation, including nested members.
            let _ = unsafe { NetworkIsolationFreeAppContainers(self.data) };
        }
    }
}

struct Config {
    heap: HANDLE,
    data: *mut SID_AND_ATTRIBUTES,
    count: u32,
}

impl Config {
    fn get() -> Result<Self> {
        // SAFETY: This borrowed process heap handle is used for deallocation only.
        let heap = unsafe { GetProcessHeap()? };
        let mut data = std::ptr::null_mut();
        let mut count = 0;
        // SAFETY: Distinct output slots receive a caller-owned allocation and its count.
        let result =
            unsafe { NetworkIsolationGetAppContainerConfig(&raw mut count, &raw mut data) };
        WIN32_ERROR(result).ok()?;
        if count > 0 && data.is_null() {
            return Err(Error::Invalid("exemption array"));
        }
        Ok(Self { heap, data, count })
    }

    fn entries(&self) -> &[SID_AND_ATTRIBUTES] {
        if self.count == 0 {
            return &[];
        }
        // SAFETY: Count and non-null array come from the successful API call, owned by self.
        unsafe { std::slice::from_raw_parts(self.data, self.count as usize) }
    }

    fn sids(&self) -> Result<Vec<String>> {
        self.entries()
            .iter()
            .map(|entry| {
                // SAFETY: Each SID is a separate live allocation owned by this Config.
                unsafe { sid_string(entry.Sid) }
            })
            .collect()
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        for entry in self.entries() {
            // SAFETY: NetworkIsolationGetAppContainerConfig allocates each SID on the process heap.
            let _ = unsafe { HeapFree(self.heap, HEAP_FLAGS::default(), Some(entry.Sid.0)) };
        }
        if !self.data.is_null() {
            // SAFETY: After freeing nested SIDs the array needs one independent HeapFree.
            let _ = unsafe { HeapFree(self.heap, HEAP_FLAGS::default(), Some(self.data.cast())) };
        }
    }
}

/// # Errors
/// Propagates enumeration, configuration, string conversion and SID errors.
pub fn list() -> Result<Vec<LoopbackStatus>> {
    let containers = Containers::enumerate()?;
    let exempt: HashSet<_> = Config::get()?.sids()?.into_iter().collect();
    containers
        .entries()?
        .iter()
        .map(|item| {
            // SAFETY: The SID belongs to the held enumeration.
            let sid = unsafe { sid_string(PSID(item.appContainerSid.cast()))? };
            let name = if item.displayName.is_null() {
                item.appContainerName
            } else {
                item.displayName
            };
            let display_name = if name.is_null() {
                sid.clone()
            } else {
                // SAFETY: The name is a terminated string valid for the enumeration lifetime.
                unsafe { name.to_string() }.map_err(|_| Error::Invalid("container name"))?
            };
            Ok(LoopbackStatus {
                exempt: exempt.contains(&sid),
                app_container_sid: sid,
                display_name,
            })
        })
        .collect()
}

/// Re-enumerate before mutation. Keep unrelated entries, attributes and orphaned SIDs intact.
///
/// # Errors
/// Rejects stale or noncanonical SIDs, API errors and failed verification.
pub fn set_exempt(sid: &str, enabled: bool) -> Result<()> {
    let _lock = WRITER
        .lock()
        .map_err(|_| Error::Invalid("loopback writer state"))?;
    let parsed = parse_sid(sid)?;
    if !sid.starts_with("S-1-15-2-") || !Containers::enumerate()?.contains(sid)? {
        return Err(Error::Denied("unknown AppContainer"));
    }
    let config = Config::get()?;
    let names = config.sids()?;
    if names.iter().any(|name| name == sid) == enabled {
        return Ok(());
    }
    let mut updated: Vec<_> = config
        .entries()
        .iter()
        .copied()
        .zip(&names)
        .filter_map(|(entry, name)| (name != sid).then_some(entry))
        .collect();
    if enabled {
        updated.push(SID_AND_ATTRIBUTES {
            Sid: PSID(parsed.0),
            Attributes: 0,
        });
    }
    u32::try_from(updated.len())?;
    // SAFETY: Config and parsed own every SID in this array until the synchronous setter returns.
    let result = unsafe { NetworkIsolationSetAppContainerConfig(&updated) };
    WIN32_ERROR(result).ok()?;
    if Config::get()?.sids()?.iter().any(|name| name == sid) != enabled {
        return Err(Error::Verification("loopback exemption"));
    }
    Ok(())
}
