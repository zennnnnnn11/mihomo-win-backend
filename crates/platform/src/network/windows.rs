//! IP Helper owns the three MIB allocations. Adapter addresses use caller-owned storage.

use super::{
    AdapterSnapshot, AdminStatus, DadState, NetworkSnapshot, OperStatus, RouteSnapshot, UnicastAddr,
};
use crate::{Error, Result};
use std::{
    collections::BTreeMap,
    mem::offset_of,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ptr::{self, NonNull},
    slice,
};
use windows::Win32::{
    Foundation::{
        ERROR_BUFFER_OVERFLOW, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_NOT_FOUND,
        ERROR_NOT_SUPPORTED, WIN32_ERROR,
    },
    NetworkManagement::{
        IpHelper::{
            FreeMibTable, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST,
            GetAdaptersAddresses, GetIfTable2, GetIpForwardTable2, GetIpInterfaceEntry,
            GetUnicastIpAddressTable, IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2, MIB_IF_TABLE2,
            MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2, MIB_IPINTERFACE_ROW,
            MIB_UNICASTIPADDRESS_ROW, MIB_UNICASTIPADDRESS_TABLE,
        },
        Ndis::{
            IfOperStatusDown, IfOperStatusUp, NET_IF_ADMIN_STATUS_DOWN, NET_IF_ADMIN_STATUS_UP,
            NET_LUID_LH,
        },
    },
    Networking::WinSock::{
        ADDRESS_FAMILY, AF_INET, AF_INET6, AF_UNSPEC, IpDadStatePreferred, IpDadStateTentative,
        SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_INET,
    },
};

/// Constructed only from a successful IP Helper allocation of the matching table type.
struct MibTable<T>(NonNull<T>);

impl<T> Drop for MibTable<T> {
    fn drop(&mut self) {
        // SAFETY: We own the original table pointer and release it exactly once.
        unsafe { FreeMibTable(self.0.as_ptr().cast()) };
    }
}

// The bindings model a flexible array as [Row; 1]. Never borrow a whole table
// (it may contain zero rows), or derive the slice from a one-element reference.
macro_rules! table_rows {
    ($table:ty, $row:ty) => {
        impl MibTable<$table> {
            fn rows(&self) -> &[$row] {
                let base = self.0.as_ptr();
                // SAFETY: Even an empty IP Helper table has an initialized count.
                let count = unsafe { (*base).NumEntries };
                let start = base
                    .wrapping_byte_add(offset_of!($table, Table))
                    .cast::<$row>();
                // SAFETY: The ABI offset includes alignment padding. IP Helper allocated
                // and initialized count adjacent rows, borrowed only for this guard's life.
                unsafe { slice::from_raw_parts(start, count as usize) }
            }
        }
    };
}

table_rows!(MIB_IF_TABLE2, MIB_IF_ROW2);
table_rows!(MIB_UNICASTIPADDRESS_TABLE, MIB_UNICASTIPADDRESS_ROW);
table_rows!(MIB_IPFORWARD_TABLE2, MIB_IPFORWARD_ROW2);

struct Interface {
    adapter: AdapterSnapshot,
    ipv4_metric: u32,
    ipv6_metric: u32,
}

type Interfaces = BTreeMap<u64, Interface>;

/// Capture both families synchronously. Tables are sampled in sequence, joined by LUID.
///
/// # Errors
/// Returns an error for failed queries or malformed native address records.
pub fn capture_snapshot() -> Result<NetworkSnapshot> {
    let mut interfaces = interfaces()?;
    add_unicast(&mut interfaces)?;
    add_dns(&mut interfaces)?;
    let routes = routes(&interfaces)?;
    Ok(NetworkSnapshot {
        adapters: interfaces
            .into_values()
            .map(|entry| entry.adapter)
            .collect(),
        routes,
    })
}

fn interfaces() -> Result<Interfaces> {
    let mut raw = ptr::null_mut();
    // SAFETY: The writable output receives a newly allocated interface table on success.
    unsafe { GetIfTable2(&raw mut raw) }.ok()?;
    let table = MibTable(NonNull::new(raw).ok_or(Error::Invalid("interface table"))?);
    let mut result = Interfaces::new();
    for row in table.rows() {
        let luid = luid_value(row.InterfaceLuid);
        let (ipv4_connected, ipv4_metric) = ip_interface(row.InterfaceLuid, AF_INET)?;
        let (ipv6_connected, ipv6_metric) = ip_interface(row.InterfaceLuid, AF_INET6)?;
        let adapter = AdapterSnapshot {
            luid,
            index: row.InterfaceIndex,
            friendly_name: text(&row.Alias),
            description: text(&row.Description),
            if_type: row.Type,
            oper: if row.OperStatus == IfOperStatusUp {
                OperStatus::Up
            } else if row.OperStatus == IfOperStatusDown {
                OperStatus::Down
            } else {
                OperStatus::Other
            },
            admin: match row.AdminStatus {
                NET_IF_ADMIN_STATUS_UP => AdminStatus::Up,
                NET_IF_ADMIN_STATUS_DOWN => AdminStatus::Down,
                _ => AdminStatus::Other,
            },
            ipv4_connected,
            ipv6_connected,
            unicast: Vec::new(),
            dns_servers: Vec::new(),
        };
        result.insert(
            luid,
            Interface {
                adapter,
                ipv4_metric,
                ipv6_metric,
            },
        );
    }
    Ok(result)
}

fn text(units: &[u16]) -> String {
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn luid_value(luid: NET_LUID_LH) -> u64 {
    // SAFETY: Every IP Helper LUID initializes the full 64-bit union value.
    unsafe { luid.Value }
}

fn ip_interface(luid: NET_LUID_LH, family: ADDRESS_FAMILY) -> Result<(bool, u32)> {
    let mut row = MIB_IPINTERFACE_ROW {
        Family: family,
        InterfaceLuid: luid,
        ..MIB_IPINTERFACE_ROW::default()
    };
    // SAFETY: The row supplies a family and LUID and remains writable until return.
    let status = unsafe { GetIpInterfaceEntry(&raw mut row) };
    // A family can be unbound, or an interface can disappear between queries.
    if matches!(
        status,
        ERROR_NOT_FOUND | ERROR_FILE_NOT_FOUND | ERROR_NOT_SUPPORTED
    ) {
        return Ok((false, 0));
    }
    status.ok()?;
    Ok((row.Connected, row.Metric))
}

fn address(socket: &SOCKADDR_INET) -> Result<IpAddr> {
    // SAFETY: Both variants start with the initialized address family.
    match unsafe { socket.si_family } {
        AF_INET => {
            // SAFETY: AF_INET selects the IPv4 socket layout.
            let addr = unsafe { socket.Ipv4 }.sin_addr;
            // SAFETY: S_addr reads the four initialized network-order address bytes.
            let bytes = unsafe { addr.S_un.S_addr }.to_ne_bytes();
            Ok(Ipv4Addr::from(bytes).into())
        }
        AF_INET6 => {
            // SAFETY: AF_INET6 selects the IPv6 socket layout.
            let addr = unsafe { socket.Ipv6 }.sin6_addr;
            // SAFETY: Byte spans exactly the initialized IPv6 address.
            let bytes = unsafe { addr.u.Byte };
            Ok(Ipv6Addr::from(bytes).into())
        }
        _ => Err(Error::Invalid("socket address family")),
    }
}

fn add_unicast(interfaces: &mut Interfaces) -> Result<()> {
    let mut raw = ptr::null_mut();
    // SAFETY: The writable output receives a new dual-stack unicast table on success.
    unsafe { GetUnicastIpAddressTable(AF_UNSPEC, &raw mut raw) }.ok()?;
    let table = MibTable(NonNull::new(raw).ok_or(Error::Invalid("unicast table"))?);
    for row in table.rows() {
        if let Some(entry) = interfaces.get_mut(&luid_value(row.InterfaceLuid)) {
            entry.adapter.unicast.push(UnicastAddr {
                addr: address(&row.Address)?,
                prefix_len: row.OnLinkPrefixLength,
                dad: if row.DadState == IpDadStatePreferred {
                    DadState::Preferred
                } else if row.DadState == IpDadStateTentative {
                    DadState::Tentative
                } else {
                    DadState::Other
                },
            });
        }
    }
    Ok(())
}

fn routes(interfaces: &Interfaces) -> Result<Vec<RouteSnapshot>> {
    let mut raw = ptr::null_mut();
    // SAFETY: The writable output receives a new dual-stack forwarding table on success.
    unsafe { GetIpForwardTable2(AF_UNSPEC, &raw mut raw) }.ok()?;
    let table = MibTable(NonNull::new(raw).ok_or(Error::Invalid("forwarding table"))?);
    let mut result = Vec::with_capacity(table.rows().len());
    for row in table.rows() {
        let interface_luid = luid_value(row.InterfaceLuid);
        let destination = address(&row.DestinationPrefix.Prefix)?;
        let cost = interfaces.get(&interface_luid).map_or(0, |entry| {
            if destination.is_ipv4() {
                entry.ipv4_metric
            } else {
                entry.ipv6_metric
            }
        });
        result.push(RouteSnapshot {
            destination,
            prefix_len: row.DestinationPrefix.PrefixLength,
            next_hop: address(&row.NextHop)?,
            interface_luid,
            metric: row.Metric.saturating_add(cost),
        });
    }
    Ok(result)
}

fn add_dns(interfaces: &mut Interfaces) -> Result<()> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_UNICAST;
    let mut size = 15 * 1024_u32;
    let mut retries = 2;
    loop {
        let slots = (size as usize).div_ceil(size_of::<IP_ADAPTER_ADDRESSES_LH>());
        let mut buffer = Box::<[IP_ADAPTER_ADDRESSES_LH]>::new_uninit_slice(slots);
        let mut current = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: The aligned allocation spans at least size bytes and stays fixed while
        // Windows fills it and while we walk its linked records. No pointer escapes.
        let status = WIN32_ERROR(unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC.0),
                flags,
                None,
                Some(current),
                &raw mut size,
            )
        });
        match status {
            ERROR_BUFFER_OVERFLOW if retries > 0 => {
                retries -= 1;
                continue;
            }
            ERROR_NO_DATA => return Ok(()),
            _ => status.ok()?,
        }
        // SAFETY: On success the first record and each non-null Next belong to buffer.
        while let Some(native) = unsafe { current.as_ref() } {
            if let Some(entry) = interfaces.get_mut(&luid_value(native.Luid)) {
                let adapter = &mut entry.adapter;
                if adapter.friendly_name.is_empty() && !native.FriendlyName.is_null() {
                    // SAFETY: The checked pointer names a terminated string in the live buffer.
                    let name = unsafe { native.FriendlyName.as_wide() };
                    adapter.friendly_name = String::from_utf16_lossy(name);
                }
                let mut server = native.FirstDnsServerAddress;
                // SAFETY: IP Helper provides a null-terminated DNS list in the same buffer.
                while let Some(dns) = unsafe { server.as_ref() } {
                    let socket = dns.Address;
                    let len = usize::try_from(socket.iSockaddrLength)?;
                    if socket.lpSockaddr.is_null()
                        || !(size_of::<SOCKADDR_IN>()..=size_of::<SOCKADDR_IN6>()).contains(&len)
                    {
                        return Err(Error::Invalid("DNS socket address"));
                    }
                    let mut storage = SOCKADDR_INET::default();
                    // SAFETY: The live DNS record supplies len readable bytes. The separate
                    // zeroed union fits either family, including shorter IPv4 records.
                    unsafe {
                        ptr::copy_nonoverlapping(
                            socket.lpSockaddr.cast::<u8>(),
                            (&raw mut storage).cast::<u8>(),
                            len,
                        );
                    }
                    let ip = address(&storage)?;
                    if ip.is_ipv6() && len < size_of::<SOCKADDR_IN6>() {
                        return Err(Error::Invalid("short IPv6 DNS socket address"));
                    }
                    adapter.dns_servers.push(ip);
                    server = dns.Next;
                }
            }
            current = native.Next;
        }
        return Ok(());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn snapshot_includes_interfaces() -> crate::Result<()> {
        let snapshot = super::capture_snapshot()?;
        assert_ne!(snapshot.adapters.len(), 0);
        Ok(())
    }
}
