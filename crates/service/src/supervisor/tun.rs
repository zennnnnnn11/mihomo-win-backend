//! Pure inspection of a single snapshot. Callers own sampling and the last healthy LUID.

use mihomo_config::EffectiveTun;
use mihomo_platform::network::{
    AdapterSnapshot, AdminStatus, DadState, IpFamily, LocalDnsProbeOutcome, NetworkSnapshot,
    OperStatus, ProbeTransport, RouteCoverage, UnderlyingConnectivity, route_coverage,
    underlying_connectivity,
};
use std::net::IpAddr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunHealth {
    NotApplicable,
    Healthy { luid: u64 },
    Settling,
    WaitingOffline,
    Suppressed,
    SoftStale,
    StructuralBroken { fast_track: bool },
}

/// Use the same unambiguous identity for baseline capture, classification and DNS.
pub(crate) fn operational_adapter<'a>(
    device: &str,
    snapshot: &'a NetworkSnapshot,
) -> Result<&'a AdapterSnapshot, TunHealth> {
    let mut matches = snapshot
        .adapters
        .iter()
        .filter(|adapter| adapter.friendly_name.eq_ignore_ascii_case(device));
    let Some(adapter) = matches.next() else {
        return Err(TunHealth::StructuralBroken { fast_track: true });
    };
    if matches.next().is_some() || adapter.admin == AdminStatus::Down {
        return Err(TunHealth::Suppressed);
    }
    match adapter.oper {
        OperStatus::Down => Err(TunHealth::StructuralBroken { fast_track: true }),
        OperStatus::Other => Err(TunHealth::Settling),
        OperStatus::Up => Ok(adapter),
    }
}

pub(crate) fn initial_luid(device: &str, snapshot: &NetworkSnapshot) -> Option<u64> {
    operational_adapter(device, snapshot)
        .ok()
        .map(|adapter| adapter.luid)
}

/// Classify a candidate against current interfaces. A missing DNS result leaves
/// the structural verdict intact. Never count an inapplicable probe as a failure.
#[must_use]
pub fn classify(
    target: &EffectiveTun,
    baseline_luid: Option<u64>,
    snapshot: &NetworkSnapshot,
    dns: Option<LocalDnsProbeOutcome>,
) -> TunHealth {
    if !target.enabled {
        return TunHealth::NotApplicable;
    }
    let adapter = match operational_adapter(&target.device, snapshot) {
        Ok(adapter) => adapter,
        Err(health) => return health,
    };
    if !addresses_ready(target, adapter) {
        return TunHealth::Settling;
    }
    let luid = adapter.luid;
    let mut missing = false;
    for (family, required) in [
        (IpFamily::Ipv4, target.ipv4_enabled),
        (IpFamily::Ipv6, target.ipv6_enabled),
    ] {
        if target.auto_route && required {
            match route_coverage(snapshot, luid, family, &target.exclusions) {
                Ok(RouteCoverage::Complete) => {}
                Ok(RouteCoverage::Missing) => missing = true,
                Ok(RouteCoverage::CompetingRoutes) | Err(_) => return TunHealth::Suppressed,
            }
        }
    }
    match underlying_connectivity(snapshot, luid) {
        UnderlyingConnectivity::Absent => return TunHealth::WaitingOffline,
        UnderlyingConnectivity::Ambiguous => return TunHealth::Settling,
        UnderlyingConnectivity::Usable => {}
    }
    if missing {
        return TunHealth::StructuralBroken { fast_track: false };
    }
    if let Some(probe) = target.local_dns.and(dns) {
        match (passed(probe.udp), passed(probe.tcp)) {
            (false, false) => return TunHealth::StructuralBroken { fast_track: false },
            (true, false) | (false, true) => return TunHealth::SoftStale,
            (true, true) => {}
        }
    }
    if baseline_luid.is_some_and(|previous| previous != luid) {
        TunHealth::SoftStale
    } else {
        TunHealth::Healthy { luid }
    }
}

fn passed(result: ProbeTransport) -> bool {
    match result {
        ProbeTransport::Ok => true,
        ProbeTransport::Timeout | ProbeTransport::UnexpectedAnswer | ProbeTransport::IoError => {
            false
        }
    }
}

fn addresses_ready(target: &EffectiveTun, adapter: &AdapterSnapshot) -> bool {
    let mut v4 = !target.ipv4_enabled;
    let mut v6 = !target.ipv6_enabled;
    for entry in &adapter.unicast {
        if entry.dad != DadState::Preferred
            || entry.addr.is_unspecified()
            || entry.addr.is_loopback()
            || entry.addr.is_multicast()
        {
            continue;
        }
        match entry.addr {
            IpAddr::V4(ip) => {
                v4 |= adapter.ipv4_connected
                    && !ip.is_link_local()
                    && target.local_dns.is_none_or(|dns| dns.source == entry.addr);
            }
            IpAddr::V6(ip) => v6 |= adapter.ipv6_connected && !ip.is_unicast_link_local(),
        }
    }
    v4 && v6
}

#[cfg(test)]
mod tests;
