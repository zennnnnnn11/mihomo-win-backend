use super::*;
use clap::CommandFactory;

fn parse(s: &str) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(std::iter::once("ctl").chain(s.split_whitespace()))
}

#[test]
fn all_command_paths() {
    Cli::command().debug_assert();
    for s in [
        "--silent",
        "status",
        "profile list",
        "profile import a.yaml title raw.yml",
        "profile show a.yaml",
        "profile rename a.yaml updated",
        "profile delete a.yaml",
        "profile compile a.yaml",
        "settings show",
        "settings set-override overrides.yml",
        "settings set-override --clear",
        "core validate a.yaml",
        "core start",
        "core start a.yaml",
        "core reload",
        "core reload a.yaml",
        "core restart",
        "core stop",
        "core version",
        "proxy list",
        "proxy groups",
        "proxy select a b",
        "proxy unfix a",
        "proxy delay a",
        "proxy group-delay a --keep-fixed",
        "proxy group-delay a",
        "proxy mode rule",
        "proxy mode global",
        "proxy mode direct",
        "rules list",
        "rules set-disabled 1:true 4:false",
        "connections list",
        "connections close 12345678-1234-1234-1234-123456789abc",
        "connections close-all",
        "dns query example.com AAAA",
        "dns flush",
        "dns flush-fakeip",
        "stream traffic --count 1",
        "stream memory --count 1",
        "stream connections --interval 100",
        "stream --count 2 logs --level warning",
        "stream lifecycle",
        "sysproxy status",
        "sysproxy enable",
        "sysproxy disable",
        "sysproxy recover",
        "autostart status",
        "autostart enable",
        "autostart disable",
        "firewall status",
        "firewall apply",
        "firewall remove",
        "uwp list",
        "uwp set S-1-15-2-1 true",
        "update status",
        "update trigger core",
        "update trigger geo-ip",
        "update trigger geo-site",
        "update trigger country-mmdb",
        "update trigger asn-mmdb",
        "update trigger mrs:Key_1",
    ] {
        if let Err(e) = parse(s) {
            panic!("{s} failed: {e}");
        }
    }
}

#[test]
fn global_options_and_patch_are_typed() {
    let cli = parse(r"--service-name test --pipe-name \\.\pipe\test settings set --data-dir data --inbox-dir inbox --json
        --mixed-port 9999 --primary-dns 1.0.0.1 --additional-dns 8.8.8.8,::1 --mode global
        --log-level debug --find-process-mode off --allow-lan true --ipv6 false
        --tun-enable true --tun-stack mips --tun-auto-route true --tun-strict-route false
        --tun-mtu 1400 --proxy-bypass localhost").unwrap();
    assert!(cli.json);
    assert_eq!(cli.service_name.as_deref(), Some("test"));
    let Some(Command::Settings(Settings::Set(patch))) = cli.command else {
        panic!()
    };
    let mut s = mihomo_backend::Settings::default();
    patch.apply(&mut s.runtime, &mut s.system_proxy_bypass);
    assert_eq!(s.runtime.mixed_port.get(), 9999);
    assert_eq!(s.runtime.additional_dns.len(), 2);
    assert_eq!(s.runtime.mode, RoutingMode::Global);
    assert!(s.runtime.tun.enable && s.runtime.tun.auto_route && !s.runtime.tun.strict_route);
    assert_eq!(s.runtime.tun.mtu.unwrap().get(), 1400);
    assert_eq!(s.system_proxy_bypass, "localhost");
}

#[test]
fn tun_mtu_is_preserved_until_explicitly_cleared() {
    let mut s = mihomo_backend::Settings::default();
    for (args, expected) in [
        ("--tun-mtu 1400", Some(1400)),
        ("--tun-enable false", Some(1400)),
        ("--clear-tun-mtu", None),
    ] {
        let cli = parse(&format!("settings set {args}")).unwrap();
        let Some(Command::Settings(Settings::Set(patch))) = cli.command else {
            panic!()
        };
        patch.apply(&mut s.runtime, &mut s.system_proxy_bypass);
        assert_eq!(s.runtime.tun.mtu.map(NonZeroU16::get), expected);
    }
    assert_eq!(
        parse("settings set --tun-mtu 1400 --clear-tun-mtu")
            .err()
            .unwrap()
            .kind(),
        clap::error::ErrorKind::ArgumentConflict
    );
}

#[test]
fn rejects_ambiguous_or_invalid_arguments() {
    for s in [
        "settings set-override",
        "settings set-override path --clear",
        "core start ../x.yaml",
        "settings set --tun-stack typo",
        "settings set --mixed-port 0",
        "rules set-disabled",
        "rules set-disabled 7:maybe",
        "connections close bad",
        "stream connections --interval 99",
        "stream traffic --count 0",
        "dns query example.com ANY",
        "proxy mode auto",
        "update trigger mrs:../bad",
        "uwp set 1",
    ] {
        assert!(parse(s).is_err(), "{s}");
    }
}
