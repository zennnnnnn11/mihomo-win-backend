use super::*;
use crate::network::{RouteSnapshot, UnicastAddr};
use std::net::Ipv6Addr;

const TUN: u64 = 7;
const LAN: u64 = 8;
const V4: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
const V6: IpAddr = IpAddr::V6(Ipv6Addr::UNSPECIFIED);
const EXCLUDED_V6: Ipv6Addr = Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0);
const DESKTOP: [(IpAddr, u8); 2] = [
    (IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)), 10),
    (IpAddr::V6(EXCLUDED_V6), 48),
];

fn route(interface_luid: u64, destination: IpAddr, prefix_len: u8) -> RouteSnapshot {
    RouteSnapshot {
        destination,
        prefix_len,
        next_hop: if destination.is_ipv4() { V4 } else { V6 },
        interface_luid,
        metric: 10,
    }
}

fn adapter(luid: u64) -> AdapterSnapshot {
    AdapterSnapshot {
        luid,
        index: 1,
        friendly_name: String::new(),
        description: String::new(),
        if_type: 6,
        oper: OperStatus::Up,
        admin: AdminStatus::Up,
        ipv4_connected: true,
        ipv6_connected: true,
        unicast: vec![UnicastAddr {
            addr: Ipv4Addr::new(192, 0, 2, 1).into(),
            prefix_len: 24,
            dad: DadState::Preferred,
        }],
        dns_servers: Vec::new(),
    }
}

#[test]
fn desktop_ipv4_exact_split_requires_every_prefix() -> Result<()> {
    let mut snapshot = NetworkSnapshot::default();
    for (a, b, len) in [
        (0, 0, 2),
        (64, 0, 3),
        (96, 0, 6),
        (100, 0, 10),
        (100, 128, 9),
        (101, 0, 8),
        (102, 0, 7),
        (104, 0, 5),
        (112, 0, 4),
        (128, 0, 1),
    ] {
        let ip = Ipv4Addr::new(a, b, 0, 0);
        snapshot.routes.push(route(TUN, ip.into(), len));
    }
    check_split(&snapshot, IpFamily::Ipv4)
}

#[test]
fn desktop_ipv6_exact_split_requires_every_sibling() -> Result<()> {
    let mut snapshot = NetworkSnapshot::default();
    // At each level take the sibling of the branch leading to fd7a:115c:a1e0::/48.
    for len in 1..=48 {
        let bit = 1_u128 << (128 - len);
        let sibling = (EXCLUDED_V6.to_bits() ^ bit) & !(bit - 1);
        snapshot
            .routes
            .push(route(TUN, Ipv6Addr::from(sibling).into(), len));
    }
    check_split(&snapshot, IpFamily::Ipv6)
}

fn check_split(snapshot: &NetworkSnapshot, family: IpFamily) -> Result<()> {
    assert_eq!(
        route_coverage(snapshot, TUN, family, &DESKTOP)?,
        RouteCoverage::Complete
    );
    assert_eq!(
        route_coverage(snapshot, TUN, family, &[])?,
        RouteCoverage::Missing
    );
    for i in 0..snapshot.routes.len() {
        let mut partial = snapshot.clone();
        partial.routes.remove(i);
        assert_eq!(
            route_coverage(&partial, TUN, family, &DESKTOP)?,
            RouteCoverage::Missing
        );
    }
    Ok(())
}

#[test]
fn complement_normalizes_overlaps_and_handles_both_extremes() -> Result<()> {
    for (family, zero, max, width) in [
        (IpFamily::Ipv4, V4, IpAddr::V4(Ipv4Addr::BROADCAST), 32),
        (
            IpFamily::Ipv6,
            V6,
            IpAddr::V6(Ipv6Addr::from(u128::MAX)),
            128,
        ),
    ] {
        let end = bounds(max, width)?.1;
        let excluded = [(max, width), (zero, width), (max, width - 1), (zero, width)];
        let ranges = Ranges::expected(family, &excluded)?;
        assert_eq!(ranges.0, BTreeMap::from([(1, end - 2)]));
        assert!(Ranges::expected(family, &[(max, 0)])?.0.is_empty());
        assert!(Ranges::expected(family, &[(zero, width + 1)]).is_err());
    }
    Ok(())
}

#[test]
fn subtraction_matches_all_small_sets_and_intervals() {
    for mask in 0..=255_u8 {
        for first in 0..8 {
            for last in first..8 {
                let mut ranges = Ranges(BTreeMap::from([(0, 7)]));
                for bit in 0..8 {
                    if mask & (1 << bit) == 0 {
                        ranges.subtract((bit, bit));
                    }
                }
                ranges.subtract((first, last));
                for bit in 0..8 {
                    let expected = mask & (1 << bit) != 0 && !(first..=last).contains(&bit);
                    assert_eq!(ranges.overlaps((bit, bit)), expected);
                }
            }
        }
    }
}

#[test]
fn operational_vpn_can_compete_but_cannot_supply_missing_ownership() -> Result<()> {
    for (family, zero, (excluded, len)) in [
        (IpFamily::Ipv4, V4, DESKTOP[0]),
        (IpFamily::Ipv6, V6, DESKTOP[1]),
    ] {
        let mut snapshot = NetworkSnapshot {
            adapters: vec![adapter(LAN)],
            routes: vec![route(TUN, zero, 0), route(LAN, excluded, len)],
        };
        let check = |s: &NetworkSnapshot| route_coverage(s, TUN, family, &DESKTOP);
        assert_eq!(check(&snapshot)?, RouteCoverage::Complete);
        snapshot.routes.push(route(LAN, zero, 2));
        assert_eq!(check(&snapshot)?, RouteCoverage::CompetingRoutes);
        snapshot.adapters[0].oper = OperStatus::Down;
        assert_eq!(check(&snapshot)?, RouteCoverage::Complete);
        snapshot.adapters[0].oper = OperStatus::Up;
        snapshot.routes.push(route(TUN, zero, 2));
        assert_eq!(check(&snapshot)?, RouteCoverage::CompetingRoutes);
        snapshot.routes[2].metric += 1;
        assert_eq!(check(&snapshot)?, RouteCoverage::Complete);
        snapshot.routes[2].prefix_len = 0;
        snapshot.routes[3].prefix_len = 1;
        assert_eq!(check(&snapshot)?, RouteCoverage::Complete);
        snapshot.routes.remove(0);
        assert_eq!(check(&snapshot)?, RouteCoverage::Missing);
    }
    Ok(())
}

#[test]
fn normal_windows_lan_multicast_and_host_routes_do_not_trigger_competing_routes() -> Result<()> {
    let mut snapshot = NetworkSnapshot {
        adapters: vec![adapter(LAN)],
        routes: vec![
            // Healthy TUN split routes (metric 5) covering 0.0.0.0/0 \ 100.64.0.0/10
            RouteSnapshot {
                destination: V4,
                prefix_len: 0,
                next_hop: V4,
                interface_luid: TUN,
                metric: 5,
            },
            // Normal Windows Wi-Fi routes: higher-metric default + LAN/multicast/broadcast/host
            RouteSnapshot {
                destination: V4,
                prefix_len: 0,
                next_hop: Ipv4Addr::new(192, 168, 1, 1).into(),
                interface_luid: LAN,
                metric: 25,
            },
            route(LAN, Ipv4Addr::new(192, 168, 1, 0).into(), 24),
            route(LAN, Ipv4Addr::new(192, 168, 1, 42).into(), 32),
            route(LAN, Ipv4Addr::new(192, 168, 1, 255).into(), 32),
            route(LAN, Ipv4Addr::new(169, 254, 0, 0).into(), 16),
            route(LAN, Ipv4Addr::new(224, 0, 0, 0).into(), 4),
            route(LAN, Ipv4Addr::BROADCAST.into(), 32),
            // Proxy server /32 host bypass route on physical NIC
            route(LAN, Ipv4Addr::new(1, 1, 1, 1).into(), 32),
            // Healthy IPv6 TUN + Windows link-local/multicast routes
            RouteSnapshot {
                destination: V6,
                prefix_len: 0,
                next_hop: V6,
                interface_luid: TUN,
                metric: 5,
            },
            route(LAN, Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0).into(), 64),
            route(LAN, Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0).into(), 8),
        ],
    };
    assert_eq!(
        route_coverage(&snapshot, TUN, IpFamily::Ipv4, &DESKTOP)?,
        RouteCoverage::Complete
    );
    assert_eq!(
        route_coverage(&snapshot, TUN, IpFamily::Ipv6, &DESKTOP)?,
        RouteCoverage::Complete
    );
    // An external VPN claiming global 0.0.0.0/1 still flags CompetingRoutes.
    snapshot.routes.push(route(LAN, V4, 1));
    assert_eq!(
        route_coverage(&snapshot, TUN, IpFamily::Ipv4, &DESKTOP)?,
        RouteCoverage::CompetingRoutes
    );
    Ok(())
}

#[test]
fn default_and_preferred_source_must_share_interface_and_family() {
    let mut snapshot = NetworkSnapshot {
        adapters: vec![adapter(TUN), adapter(LAN)],
        routes: vec![route(TUN, V4, 0), route(LAN, V6, 0)],
    };
    let check = |s: &NetworkSnapshot| underlying_connectivity(s, TUN);
    assert_eq!(check(&snapshot), UnderlyingConnectivity::Ambiguous);
    snapshot.adapters[1].unicast[0].addr = Ipv6Addr::from(1_u128 << 125).into();
    assert_eq!(check(&snapshot), UnderlyingConnectivity::Usable);
    snapshot.adapters[1].unicast[0].dad = DadState::Tentative;
    assert_eq!(check(&snapshot), UnderlyingConnectivity::Ambiguous);
    snapshot.adapters[1].ipv6_connected = false;
    assert_eq!(check(&snapshot), UnderlyingConnectivity::Absent);
    snapshot.routes[1] = route(LAN, V4, 0);
    snapshot.adapters[1] = adapter(LAN);
    assert_eq!(check(&snapshot), UnderlyingConnectivity::Usable);
    snapshot.routes[1].next_hop = ZEROTIER_GATEWAY;
    assert_eq!(check(&snapshot), UnderlyingConnectivity::Ambiguous);
    for kind in [SOFTWARE_LOOPBACK, PROP_VIRTUAL] {
        snapshot.adapters[1].if_type = kind;
        assert_eq!(check(&snapshot), UnderlyingConnectivity::Absent);
    }
    snapshot.adapters[1] = adapter(LAN);
    snapshot.adapters[1].oper = OperStatus::Down;
    assert_eq!(check(&snapshot), UnderlyingConnectivity::Absent);
}
