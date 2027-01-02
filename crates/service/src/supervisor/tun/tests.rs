use super::*;
use crate::{core::inspect_snapshot, supervisor::RecoveryOutcome};
use mihomo_config::effective_tun;
use mihomo_platform::network::{LocalDnsProbe, RouteSnapshot, UnicastAddr};
use std::net::{Ipv6Addr, SocketAddr};

const TUN: u64 = 10;
const LAN: u64 = 20;

fn target() -> mihomo_config::Result<EffectiveTun> {
    effective_tun(b"ipv6: false\ntun: {enable: true, dns-hijack: ['any:53']}\ndns: {enable: true}")
}

fn adapter(luid: u64, name: &str, addr: IpAddr) -> AdapterSnapshot {
    AdapterSnapshot {
        luid,
        index: 1,
        friendly_name: name.into(),
        description: String::new(),
        if_type: if luid == TUN { 53 } else { 6 },
        oper: OperStatus::Up,
        admin: AdminStatus::Up,
        ipv4_connected: true,
        ipv6_connected: false,
        unicast: vec![UnicastAddr {
            addr,
            prefix_len: 30,
            dad: DadState::Preferred,
        }],
        dns_servers: Vec::new(),
    }
}

fn network() -> NetworkSnapshot {
    let default = RouteSnapshot {
        destination: [0; 4].into(),
        prefix_len: 0,
        next_hop: [0; 4].into(),
        interface_luid: TUN,
        metric: 1,
    };
    NetworkSnapshot {
        adapters: vec![
            adapter(TUN, "meta", [198, 18, 0, 1].into()),
            adapter(LAN, "Wi-Fi", [192, 168, 0, 4].into()),
        ],
        routes: vec![
            default,
            RouteSnapshot {
                metric: 20,
                interface_luid: LAN,
                ..default
            },
        ],
    }
}

#[test]
fn startup_identity_requires_one_operational_match() {
    let mut net = network();
    let lookup = |net: &NetworkSnapshot| initial_luid("Meta", net);
    assert_eq!(lookup(&net), Some(TUN));
    net.adapters[0].oper = OperStatus::Other;
    assert_eq!(lookup(&net), None);
    net.adapters[0].oper = OperStatus::Down;
    assert_eq!(lookup(&net), None);
    net.adapters[0].oper = OperStatus::Up;
    net.adapters[0].admin = AdminStatus::Down;
    assert_eq!(lookup(&net), None);
    net.adapters[0].admin = AdminStatus::Up;
    net.adapters[1].friendly_name = "META".into();
    assert_eq!(lookup(&net), None);
    net.adapters.clear();
    assert_eq!(lookup(&net), None);
}

const ANSWER: LocalDnsProbeOutcome = LocalDnsProbeOutcome {
    udp: ProbeTransport::Ok,
    tcp: ProbeTransport::Ok,
};

#[tokio::test]
async fn inspection_scopes_dns_and_only_learns_healthy_identity() -> mihomo_config::Result<()> {
    let target = target()?;
    let mut net = network();
    net.adapters[0].index = 37;
    let mut baseline = None;
    let mut observed = None;
    let outcome = inspect_snapshot(&target, &mut baseline, &net, async |params| {
        observed = Some(params);
        ANSWER
    })
    .await;
    assert_eq!(
        observed,
        Some(LocalDnsProbe {
            source: [198, 18, 0, 1].into(),
            target: SocketAddr::from(([198, 18, 0, 2], 53)),
            if_index: 37,
        })
    );
    assert_eq!(outcome, RecoveryOutcome::Healthy);
    assert_eq!(baseline, Some(TUN));

    // A replacement LUID is stale even with good DNS. Both failed transports
    // must still override that structural verdict and request confirmation.
    baseline = Some(9);
    let outcome = inspect_snapshot(&target, &mut baseline, &net, async |_| ANSWER).await;
    assert_eq!(outcome, RecoveryOutcome::Reload);
    assert_eq!(baseline, Some(9));
    let outcome = inspect_snapshot(&target, &mut baseline, &net, async |_| {
        LocalDnsProbeOutcome {
            udp: ProbeTransport::Timeout,
            tcp: ProbeTransport::IoError,
        }
    })
    .await;
    assert_eq!(outcome, RecoveryOutcome::Restart { fast_track: false });
    assert_eq!(baseline, Some(9));

    baseline = None;
    let outcome = inspect_snapshot(&target, &mut baseline, &net, async |_| {
        LocalDnsProbeOutcome {
            tcp: ProbeTransport::UnexpectedAnswer,
            ..ANSWER
        }
    })
    .await;
    assert_eq!(outcome, RecoveryOutcome::Reload);
    assert_eq!(baseline, None);
    Ok(())
}

async fn without_dns(target: &EffectiveTun, net: &NetworkSnapshot, expected: RecoveryOutcome) {
    let mut baseline = Some(TUN);
    let mut called = false;
    let outcome = inspect_snapshot(target, &mut baseline, net, async |_| {
        called = true;
        ANSWER
    })
    .await;
    assert!(!called);
    assert_eq!(outcome, expected);
    assert_eq!(baseline, Some(TUN));
}

#[tokio::test]
async fn inspection_skips_inapplicable_or_unsafe_probes() -> mihomo_config::Result<()> {
    let mut target = target()?;
    let mut net = network();
    net.adapters[0].index = 0;
    without_dns(&target, &net, RecoveryOutcome::Healthy).await;
    net.adapters[0].index = 1;
    net.adapters[0].unicast[0].dad = DadState::Tentative;
    without_dns(&target, &net, RecoveryOutcome::WaitOffline).await;
    net.adapters[0].unicast[0].dad = DadState::Preferred;
    net.adapters[1].oper = OperStatus::Down;
    without_dns(&target, &net, RecoveryOutcome::WaitOffline).await;
    net.adapters[1].oper = OperStatus::Up;
    net.adapters[0].oper = OperStatus::Down;
    without_dns(&target, &net, RecoveryOutcome::Restart { fast_track: true }).await;
    net.adapters[0].oper = OperStatus::Up;
    net.adapters[0].admin = AdminStatus::Down;
    without_dns(&target, &net, RecoveryOutcome::Suppressed).await;
    net.adapters[0].admin = AdminStatus::Up;
    net.routes.push(RouteSnapshot {
        destination: [8, 8, 0, 0].into(),
        prefix_len: 16,
        ..net.routes[1]
    });
    without_dns(&target, &net, RecoveryOutcome::Suppressed).await;
    net = network();
    net.routes.remove(0);
    without_dns(
        &target,
        &net,
        RecoveryOutcome::Restart { fast_track: false },
    )
    .await;
    net.adapters.remove(0);
    without_dns(&target, &net, RecoveryOutcome::Restart { fast_track: true }).await;
    target.local_dns = None;
    without_dns(&target, &network(), RecoveryOutcome::Healthy).await;
    target.interface.enabled = false;
    without_dns(&target, &net, RecoveryOutcome::Healthy).await;
    Ok(())
}

#[test]
fn identity_and_administrative_intent() -> mihomo_config::Result<()> {
    let mut target = target()?;
    let mut net = network();
    let check = |net: &NetworkSnapshot| classify(&target, None, net, None);
    let fast = TunHealth::StructuralBroken { fast_track: true };
    assert_eq!(check(&net), TunHealth::Healthy { luid: TUN });
    assert_eq!(classify(&target, Some(9), &net, None), TunHealth::SoftStale);
    net.adapters[0].oper = OperStatus::Down;
    assert_eq!(check(&net), fast);
    net.adapters[0].admin = AdminStatus::Down;
    assert_eq!(check(&net), TunHealth::Suppressed);
    net.adapters[0].admin = AdminStatus::Up;
    net.adapters[1].friendly_name = "META".into();
    assert_eq!(check(&net), TunHealth::Suppressed);
    net.adapters.clear();
    assert_eq!(check(&net), fast);
    target.interface.enabled = false;
    assert_eq!(
        classify(&target, None, &net, None),
        TunHealth::NotApplicable
    );
    Ok(())
}

#[test]
fn incomplete_connectivity_and_competition_preempt_intervention() -> mihomo_config::Result<()> {
    let mut target = target()?;
    let mut net = network();
    let check = |net: &NetworkSnapshot| classify(&target, Some(TUN), net, None);
    net.adapters[0].unicast[0].dad = DadState::Tentative;
    assert_eq!(check(&net), TunHealth::Settling);
    net.adapters[0].unicast[0].dad = DadState::Preferred;
    net.adapters[1].oper = OperStatus::Down;
    assert_eq!(check(&net), TunHealth::WaitingOffline);
    net.adapters[1].oper = OperStatus::Up;
    net.adapters[1].unicast.clear();
    assert_eq!(check(&net), TunHealth::Settling);
    net = network();
    net.routes.push(RouteSnapshot {
        destination: [8, 8, 0, 0].into(),
        prefix_len: 16,
        ..net.routes[1]
    });
    assert_eq!(check(&net), TunHealth::Suppressed);
    net = network();
    net.routes.remove(0);
    assert_eq!(
        check(&net),
        TunHealth::StructuralBroken { fast_track: false }
    );
    target.auto_route = false;
    assert_eq!(
        classify(&target, None, &net, None),
        TunHealth::Healthy { luid: TUN }
    );
    Ok(())
}

#[test]
fn dual_stack_requires_both_enabled_families() -> mihomo_config::Result<()> {
    let mut target = target()?;
    target.interface.ipv6_enabled = true;
    let mut net = network();
    let check = |net: &NetworkSnapshot| classify(&target, None, net, None);
    assert_eq!(check(&net), TunHealth::Settling);
    net.adapters[0].ipv6_connected = true;
    net.adapters[0].unicast.push(UnicastAddr {
        addr: Ipv6Addr::new(0xfdfe, 0xdcba, 0x9876, 0, 0, 0, 0, 1).into(),
        prefix_len: 126,
        dad: DadState::Preferred,
    });
    assert_eq!(
        check(&net),
        TunHealth::StructuralBroken { fast_track: false }
    );
    net.routes.push(RouteSnapshot {
        destination: Ipv6Addr::UNSPECIFIED.into(),
        next_hop: Ipv6Addr::UNSPECIFIED.into(),
        ..net.routes[0]
    });
    assert_eq!(check(&net), TunHealth::Healthy { luid: TUN });
    Ok(())
}

#[test]
fn all_transport_pairs_and_inapplicable_probes() -> mihomo_config::Result<()> {
    let target = target()?;
    let net = network();
    let transports = [
        ProbeTransport::Ok,
        ProbeTransport::Timeout,
        ProbeTransport::IoError,
        ProbeTransport::UnexpectedAnswer,
    ];
    for udp in transports {
        for tcp in transports {
            let result = Some(LocalDnsProbeOutcome { udp, tcp });
            let healthy = TunHealth::Healthy { luid: TUN };
            let expected = if udp == ProbeTransport::Ok && tcp == ProbeTransport::Ok {
                healthy
            } else if udp == ProbeTransport::Ok || tcp == ProbeTransport::Ok {
                TunHealth::SoftStale
            } else {
                TunHealth::StructuralBroken { fast_track: false }
            };
            assert_eq!(classify(&target, None, &net, result), expected);
            let mut structural = target.clone();
            structural.local_dns = None;
            assert_eq!(classify(&structural, None, &net, result), healthy);
        }
    }
    Ok(())
}
