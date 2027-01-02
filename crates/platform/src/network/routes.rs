//! Coverage is per family. Only TUN-owned routes can fill a gap.

use super::{AdapterSnapshot, AdminStatus, DadState, NetworkSnapshot, OperStatus};
use crate::{Error, Result};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

const SOFTWARE_LOOPBACK: u32 = 24;
const PROP_VIRTUAL: u32 = 53;
const ZEROTIER_GATEWAY: IpAddr = IpAddr::V4(Ipv4Addr::new(25, 255, 255, 254));

// Local, private, link-local, multicast and reserved ranges that Windows always
// keeps on physical LAN/Wi-Fi adapters alongside a healthy TUN. Exclude these
// only from the external-competitor check, never from TUN ownership coverage.
const NON_GLOBAL_V4: [(Ipv4Addr, u8); 9] = [
    (Ipv4Addr::UNSPECIFIED, 8),
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];
const NON_GLOBAL_V6: [(Ipv6Addr, u8); 5] = [
    (Ipv6Addr::UNSPECIFIED, 128),
    (Ipv6Addr::LOCALHOST, 128),
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpFamily {
    Ipv4,
    Ipv6,
}

impl IpFamily {
    fn matches(self, ip: IpAddr) -> bool {
        ip.is_ipv4() == (self == Self::Ipv4)
    }

    fn connected(self, adapter: &AdapterSnapshot) -> bool {
        match self {
            Self::Ipv4 => adapter.ipv4_connected,
            Self::Ipv6 => adapter.ipv6_connected,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteCoverage {
    Complete,
    /// Ownership is complete, but another interface wins or ties somewhere.
    CompetingRoutes,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnderlyingConnectivity {
    Absent,
    Usable,
    /// Partial evidence only, such as a default route while DAD is pending.
    Ambiguous,
}

// Inclusive endpoints allow ::/0 without needing a 129-bit sentinel.
// Normalize host bits in the original width before widening IPv4.
fn bounds(ip: IpAddr, len: u8) -> Result<(u128, u128)> {
    let shift = u32::from(len);
    match ip {
        IpAddr::V4(addr) if len <= 32 => {
            let host = u32::MAX.unbounded_shr(shift);
            let bits = addr.to_bits();
            Ok((u128::from(bits & !host), u128::from(bits | host)))
        }
        IpAddr::V6(addr) if len <= 128 => {
            let host = u128::MAX.unbounded_shr(shift);
            let bits = addr.to_bits();
            Ok((bits & !host, bits | host))
        }
        _ => Err(Error::Invalid("IP prefix length")),
    }
}

/// Disjoint inclusive ranges keyed by their first address.
struct Ranges(BTreeMap<u128, u128>);

impl Ranges {
    fn expected(family: IpFamily, exclusions: &[(IpAddr, u8)]) -> Result<Self> {
        let end = match family {
            IpFamily::Ipv4 => u128::from(u32::MAX),
            IpFamily::Ipv6 => u128::MAX,
        };
        let mut ranges = Self(BTreeMap::from([(0, end)]));
        for &(ip, len) in exclusions {
            if family.matches(ip) {
                ranges.subtract(bounds(ip, len)?);
            }
        }
        Ok(ranges)
    }

    fn overlaps(&self, (first, last): (u128, u128)) -> bool {
        self.0
            .range(..=last)
            .next_back()
            .is_some_and(|(_, &end)| end >= first)
    }

    fn subtract(&mut self, (first, last): (u128, u128)) {
        while let Some((&start, &end)) = self.0.range(..=last).next_back() {
            if end < first {
                break;
            }
            self.0.remove(&start);
            if start < first {
                self.0.insert(start, first - 1);
            }
            if last < end {
                self.0.insert(last + 1, end);
            }
        }
    }
}

fn operational(adapter: &AdapterSnapshot, tun_luid: u64) -> bool {
    adapter.luid != tun_luid
        && adapter.if_type != SOFTWARE_LOOPBACK
        && adapter.oper == OperStatus::Up
        && adapter.admin != AdminStatus::Down
}

/// Check the complement of the configured exclusions for one enabled TUN family.
/// A genuine hole takes precedence over competition elsewhere.
///
/// # Errors
/// Rejects prefix lengths outside the selected family's address width.
pub fn route_coverage(
    snapshot: &NetworkSnapshot,
    tun_luid: u64,
    family: IpFamily,
    exclusions: &[(IpAddr, u8)],
) -> Result<RouteCoverage> {
    let mut needed = Ranges::expected(family, exclusions)?;
    let mut global_needed = Ranges::expected(family, exclusions)?;
    match family {
        IpFamily::Ipv4 => {
            for (ip, len) in NON_GLOBAL_V4 {
                global_needed.subtract(bounds(ip.into(), len)?);
            }
        }
        IpFamily::Ipv6 => {
            for (ip, len) in NON_GLOBAL_V6 {
                global_needed.subtract(bounds(ip.into(), len)?);
            }
        }
    }
    let host_prefix = match family {
        IpFamily::Ipv4 => 32,
        IpFamily::Ipv6 => 128,
    };
    let competitors: BTreeSet<_> = snapshot
        .adapters
        .iter()
        .filter(|a| operational(a, tun_luid) && family.connected(a))
        .map(|a| a.luid)
        .collect();
    let mut routes = Vec::new();
    for route in &snapshot.routes {
        let owned = route.interface_luid == tun_luid;
        if family.matches(route.destination)
            && (owned || competitors.contains(&route.interface_luid))
        {
            let span = bounds(route.destination, route.prefix_len)?;
            routes.push((Reverse(route.prefix_len), route.metric, owned, span));
        }
    }

    // Longest prefix, then lowest cost. A tied competitor sorts before the TUN.
    // Only stronger TUN routes have been removed when inspecting a competitor.
    // Ignore physical-adapter /32 or /128 host routes (e.g. proxy server bypass)
    // and non-global LAN/multicast/link-local prefixes when checking competition.
    routes.sort_unstable();
    let mut competing = false;
    for (Reverse(prefix_len), _, owned, span) in routes {
        if owned {
            needed.subtract(span);
            global_needed.subtract(span);
        } else if prefix_len < host_prefix && global_needed.overlaps(span) {
            competing = true;
        }
    }
    Ok(if !needed.0.is_empty() {
        RouteCoverage::Missing
    } else if competing {
        RouteCoverage::CompetingRoutes
    } else {
        RouteCoverage::Complete
    })
}

fn usable_source(ip: IpAddr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && match ip {
            IpAddr::V4(addr) => !addr.is_link_local() && !addr.is_broadcast(),
            IpAddr::V6(addr) => !addr.is_unicast_link_local(),
        }
}

/// Require connected state, a preferred source and a default on the same interface
/// and family. As in `sing-tun`, skip virtual TUNs, loopback and the `ZeroTier` fake gateway.
#[must_use]
pub fn underlying_connectivity(
    snapshot: &NetworkSnapshot,
    tun_luid: u64,
) -> UnderlyingConnectivity {
    let mut result = UnderlyingConnectivity::Absent;
    for adapter in &snapshot.adapters {
        if !operational(adapter, tun_luid) || adapter.if_type == PROP_VIRTUAL {
            continue;
        }
        for family in [IpFamily::Ipv4, IpFamily::Ipv6] {
            if !family.connected(adapter) {
                continue;
            }
            let preferred = adapter.unicast.iter().any(|addr| {
                addr.dad == DadState::Preferred
                    && family.matches(addr.addr)
                    && usable_source(addr.addr)
            });
            let default = snapshot.routes.iter().any(|route| {
                route.interface_luid == adapter.luid
                    && route.prefix_len == 0
                    && family.matches(route.destination)
                    && route.next_hop != ZEROTIER_GATEWAY
            });
            if preferred && default {
                return UnderlyingConnectivity::Usable;
            }
            if preferred || default {
                result = UnderlyingConnectivity::Ambiguous;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests;
