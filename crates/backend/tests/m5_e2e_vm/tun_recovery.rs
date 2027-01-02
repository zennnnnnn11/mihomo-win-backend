//! Live Hyper-V Windows 11 guest experiments for P0 TUN recovery, P1 bypass, and YAML short-id.
use super::{Guest, Result, adapter, no_cores, pid, ps};
use mihomo_backend::{
    Backend,
    config::TunStack,
    lifecycle::CoreState,
    windows::{ProxyOwnership, ProxySettings},
};
use mihomo_config::effective_tun;
use mihomo_platform::{
    network::{
        IpFamily, LocalDnsProbe, OperStatus, ProbeTransport, RouteCoverage, UnderlyingConnectivity,
        capture_snapshot, probe_local_tun_dns, route_coverage, underlying_connectivity,
    },
    proxy::{WinInet, WinInetBackend},
};
use std::time::{Duration, Instant};
use tokio::time::sleep;

// Includes unquoted scientific-notation REALITY short-id (`48e5`) via YAML alias
// and numeric node name (`101`) to prove live mihomo v1.19.36 accepts preserved strings.
const TUN_EXP_PROFILE: &str = r"
x-id: &sid 48e5
proxies:
  - name: 101
    type: vless
    server: 198.51.100.10
    port: 443
    uuid: 11111111-2222-3333-4444-555555555555
    tls: true
    network: tcp
    reality-opts:
      public-key: 5A7J4m9vN8pQ2rT6wX1yZ3bC4dF7gH8jK9lM0nP2qR4
      short-id: *sid
proxy-groups:
  - name: vm-select
    type: select
    proxies: [DIRECT, REJECT, 101]
dns:
  enable: true
  use-hosts: true
  enhanced-mode: fake-ip
  fake-ip-range: 198.18.0.1/16
  fake-ip-filter:
    - '+.localhost'
  nameserver: ['1.1.1.1']
tun:
  device: MihomoM5
  auto-detect-interface: true
  dns-hijack: ['any:53', 'tcp://any:53']
  route-exclude-address: ['100.64.0.0/10', 'fd7a:115c:a1e0::/48']
rules: ['MATCH,vm-select']
";

async fn snapshot_and_probe(
    exclusions: &[(std::net::IpAddr, u8)],
    target: mihomo_config::LocalDnsTarget,
) -> Result<(
    u64,
    u32,
    RouteCoverage,
    UnderlyingConnectivity,
    mihomo_platform::network::LocalDnsProbeOutcome,
    Duration,
)> {
    let snap = capture_snapshot()?;
    let nic = snap
        .adapters
        .iter()
        .find(|a| a.friendly_name.eq_ignore_ascii_case("MihomoM5"))
        .ok_or("MihomoM5 missing from capture_snapshot")?;
    assert_eq!(nic.oper, OperStatus::Up, "MihomoM5 not Up: {nic:?}");
    let cov = route_coverage(&snap, nic.luid, IpFamily::Ipv4, exclusions)?;
    let under = underlying_connectivity(&snap, nic.luid);
    let t0 = Instant::now();
    let dns = probe_local_tun_dns(LocalDnsProbe {
        source: target.source,
        target: target.peer,
        if_index: nic.index,
    })
    .await;
    Ok((nic.luid, nic.index, cov, under, dns, t0.elapsed()))
}

async fn run_mips_fault_experiments(
    b: &Backend<WinInet>,
    initial: &ProxySettings,
    started: std::num::NonZeroU32,
    luid: u64,
    idx: u32,
    eff: &mihomo_config::EffectiveTun,
    target: mihomo_config::LocalDnsTarget,
) -> Result<()> {
    // P1 live WinINet check
    let status = b.enable_system_proxy().await?;
    assert_eq!(status.ownership, ProxyOwnership::Owned);
    let live_bypass = WinInet.query(None)?.bypass.unwrap_or_default();
    println!("[VM-EXP] live WinINet bypass = {live_bypass}");
    assert!(
        live_bypass.split(';').any(|s| s == "*.local"),
        "live WinINet bypass missing *.local"
    );
    b.disable_system_proxy()?;
    assert_eq!(&WinInet.query(None)?, initial);

    // Experiment 3: healthy non-TUN route event -> 0 restarts (same PID)!
    ps(r"
        $phys = Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and $_.Name -ne 'MihomoM5' } | Select-Object -First 1
        if ($phys) {
            New-NetRoute -DestinationPrefix '198.51.100.200/32' -InterfaceIndex $phys.ifIndex -NextHop '0.0.0.0' -PolicyStore ActiveStore | Out-Null
            Remove-NetRoute -DestinationPrefix '198.51.100.200/32' -InterfaceIndex $phys.ifIndex -Confirm:$false
        }
        ")?;
    sleep(Duration::from_secs(5)).await;
    let after_healthy_event = pid(b.service_status().await?)?;
    println!("[VM-EXP] healthy route churn: pid {started} -> {after_healthy_event}");
    assert_eq!(
        after_healthy_event, started,
        "healthy TUN must NOT restart on benign route event"
    );

    // Experiment 4: delete TUN route -> service detects Missing -> auto-restarts!
    let del_out = ps(&format!(
        r"
        $r = Get-NetRoute -InterfaceIndex {idx} -AddressFamily IPv4 | Where-Object {{ $_.DestinationPrefix -eq '128.0.0.0/1' }} | Select-Object -First 1
        if (-not $r) {{ throw 'expected 128.0.0.0/1 route on MihomoM5' }}
        Remove-NetRoute -InterfaceIndex {idx} -DestinationPrefix '128.0.0.0/1' -Confirm:$false
        'deleted 128.0.0.0/1'
        "
    ))?;
    println!("[VM-EXP] fault injection #1: {}", del_out.trim());
    let snap_broken = capture_snapshot()?;
    let broken_cov = route_coverage(&snap_broken, luid, IpFamily::Ipv4, &eff.exclusions)?;
    println!("[VM-EXP] immediately after route deletion: route={broken_cov:?}");
    assert_eq!(broken_cov, RouteCoverage::Missing);

    let wait_start = Instant::now();
    let recovered_pid = loop {
        if wait_start.elapsed() > Duration::from_secs(25) {
            return Err("TUN route-loss auto-recovery timed out after 25s".into());
        }
        if let Some(CoreState::Running { pid: current, .. }) = b.service_status().await?.core
            && current != started
        {
            break current;
        }
        sleep(Duration::from_millis(250)).await;
    };
    let recover_s = wait_start.elapsed().as_secs_f64();
    adapter(true)?;
    sleep(Duration::from_millis(600)).await;
    let (new_luid, new_idx, new_cov, new_under, new_dns, new_dt) =
        snapshot_and_probe(&eff.exclusions, target).await?;
    println!(
        "[VM-EXP] auto-recovered in {recover_s:.2}s! pid {started} -> {recovered_pid}, luid={new_luid} idx={new_idx} route={new_cov:?} underlying={new_under:?} dns=({:?},{:?}) probe_ms={:.2}",
        new_dns.udp,
        new_dns.tcp,
        new_dt.as_secs_f64() * 1000.0
    );
    assert_eq!(new_cov, RouteCoverage::Complete);
    assert_eq!(new_dns.udp, ProbeTransport::Ok);
    assert_eq!(new_dns.tcp, ProbeTransport::Ok);

    // Confirm stability after recovery (no self-triggered restart loop!).
    sleep(Duration::from_secs(5)).await;
    let stable_pid = pid(b.service_status().await?)?;
    assert_eq!(
        stable_pid, recovered_pid,
        "post-recovery PID must remain stable (no self-triggered restart loop)"
    );
    verify_suppression_guards(b, recovered_pid, new_luid, new_idx, &eff.exclusions).await
}

async fn verify_suppression_guards(
    b: &Backend<WinInet>,
    recovered_pid: std::num::NonZeroU32,
    new_luid: u64,
    new_idx: u32,
    exclusions: &[(std::net::IpAddr, u8)],
) -> Result<()> {
    // Experiment 5: Competing external VPN global route (1.0.0.0/8 on physical NIC) ->
    // verify CompetingRoutes classification and 0 restarts (service must not fight another VPN).
    ps(r"
        $phys = Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and $_.Name -ne 'MihomoM5' } | Select-Object -First 1
        if (-not $phys) { throw 'missing physical adapter' }
        New-NetRoute -DestinationPrefix '1.0.0.0/8' -InterfaceIndex $phys.ifIndex -NextHop '0.0.0.0' -RouteMetric 0 -PolicyStore ActiveStore | Out-Null
        ")?;
    let snap_vpn = capture_snapshot()?;
    let vpn_cov = route_coverage(&snap_vpn, new_luid, IpFamily::Ipv4, exclusions)?;
    println!("[VM-EXP] competing external VPN route (1.0.0.0/8): route={vpn_cov:?}");
    assert_eq!(vpn_cov, RouteCoverage::CompetingRoutes);
    sleep(Duration::from_secs(5)).await;
    let after_vpn_pid = pid(b.service_status().await?)?;
    assert_eq!(
        after_vpn_pid, recovered_pid,
        "service must NOT restart when an external VPN owns competing routes"
    );
    ps(r"
        $phys = Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and $_.Name -ne 'MihomoM5' } | Select-Object -First 1
        if ($phys) {
            Remove-NetRoute -DestinationPrefix '1.0.0.0/8' -InterfaceIndex $phys.ifIndex -Confirm:$false
        }
        ")?;

    // Experiment 6: Cooldown guard (120s) -> deleting a TUN route a second time within
    // cooldown must NOT trigger a rapid restart storm!
    ps(&format!(
        r"
        Remove-NetRoute -InterfaceIndex {new_idx} -DestinationPrefix '128.0.0.0/1' -Confirm:$false
        "
    ))?;
    sleep(Duration::from_secs(6)).await;
    let during_cooldown_pid = pid(b.service_status().await?)?;
    println!(
        "[VM-EXP] second route-loss within 120s cooldown: pid {recovered_pid} -> {during_cooldown_pid}"
    );
    assert_eq!(
        during_cooldown_pid, recovered_pid,
        "120s cooldown must suppress rapid back-to-back automatic restarts"
    );

    // Experiment 7: Admin-disabled Wintun adapter -> AdminStatus::Down -> Suppressed (0 restarts).
    ps("Disable-NetAdapter -Name 'MihomoM5' -Confirm:$false")?;
    sleep(Duration::from_millis(500)).await;
    let snap_disabled = capture_snapshot()?;
    let disabled_info = snap_disabled
        .adapters
        .iter()
        .find(|a| a.friendly_name.eq_ignore_ascii_case("MihomoM5"))
        .map(|a| (a.oper, a.admin, a.ipv4_connected));
    println!("[VM-EXP] after Disable-NetAdapter: MihomoM5={disabled_info:?}");
    assert_eq!(
        disabled_info,
        Some((
            OperStatus::Down,
            mihomo_platform::network::AdminStatus::Down,
            false
        ))
    );
    sleep(Duration::from_secs(5)).await;
    let after_disable_pid = pid(b.service_status().await?)?;
    println!(
        "[VM-EXP] admin-disabled suppression (5s): pid {recovered_pid} -> {after_disable_pid}"
    );
    assert_eq!(
        after_disable_pid, recovered_pid,
        "service must NOT fight deliberate admin Disable-NetAdapter"
    );
    if let Err(err) = ps("Enable-NetAdapter -Name 'MihomoM5' -Confirm:$false") {
        println!("[VM-EXP] Enable-NetAdapter returned: {err}");
    }
    Ok(())
}

pub(super) async fn run(guest: &Guest, initial: &ProxySettings) -> Result<()> {
    let b = Backend::open(guest.config.clone()).await?;
    let name = "tun-exp.yaml".parse()?;
    b.import_profile(&name, "TUN-Exp", TUN_EXP_PROFILE.as_bytes())?;

    // Experiment 6 (P1): verify default bypass includes *.local and reaches live WinINet.
    let default_bypass = b.settings()?.system_proxy_bypass;
    assert!(
        default_bypass.split(';').any(|s| s == "*.local"),
        "default bypass missing *.local: {default_bypass}"
    );

    // Verify all 4 TUN stacks on real Windows 11 + real mihomo v1.19.36 + short-id: 48e5!
    for stack in [
        TunStack::Mips,
        TunStack::Gvisor,
        TunStack::Mixed,
        TunStack::System,
    ] {
        b.update_settings(|r, _| {
            r.tun.enable = true;
            r.tun.stack = stack;
            r.tun.auto_route = true;
        })?;
        let started = pid(b
            .start_profile(&name)
            .await
            .map_err(|e| format!("TUN stack {stack:?} start: {e}"))?)?;
        adapter(true)?;
        // Give Windows a brief moment for routes/DAD to settle.
        sleep(Duration::from_millis(600)).await;
        let compiled = std::fs::read(guest.config.inbox_dir.join(&name))?;
        let eff = effective_tun(&compiled)?;
        let target = eff.local_dns.ok_or("expected local_dns target")?;
        let (luid, idx, cov, under, dns, dt) = snapshot_and_probe(&eff.exclusions, target).await?;
        println!(
            "[VM-EXP] stack={stack:?} pid={started} luid={luid} idx={idx} route={cov:?} underlying={under:?} dns=({:?},{:?}) probe_ms={:.2}",
            dns.udp,
            dns.tcp,
            dt.as_secs_f64() * 1000.0
        );
        assert_eq!(
            cov,
            RouteCoverage::Complete,
            "stack {stack:?} route coverage"
        );
        assert_eq!(
            dns.udp,
            ProbeTransport::Ok,
            "stack {stack:?} UDP local TUN DNS failed"
        );
        assert_eq!(
            dns.tcp,
            ProbeTransport::Ok,
            "stack {stack:?} TCP local TUN DNS failed"
        );

        if stack == TunStack::Mips {
            run_mips_fault_experiments(&b, initial, started, luid, idx, &eff, target).await?;
        }

        assert_eq!(b.stop_core().await?.core, Some(CoreState::Stopped));
        no_cores()?;
        adapter(false)?;
    }
    Ok(())
}
