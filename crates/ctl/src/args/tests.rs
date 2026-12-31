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
        "core gc",
        "proxy providers",
        "proxy update-provider 配置",
        "proxy healthcheck-provider work",
        "rules providers",
        "rules update-provider cn",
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
    patch.apply(
        &mut s.runtime,
        &mut s.system_proxy_bypass,
        &mut s.delay_probe,
    );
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
        patch.apply(
            &mut s.runtime,
            &mut s.system_proxy_bypass,
            &mut s.delay_probe,
        );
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

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn profile_command(s: &str) -> TestResult<Profile> {
    let cli = parse(&format!("profile {s} --json"))?;
    assert!(cli.json);
    let Some(Command::Profile(command)) = cli.command else {
        return Err("expected profile command".into());
    };
    Ok(command)
}

#[test]
fn import_url_and_inspection_commands() -> TestResult {
    let Profile::ImportUrl {
        name,
        url,
        display_name,
        options,
    } = profile_command("import-url a.yaml https://example.test/sub?key=abcd")?
    else {
        return Err("expected URL import".into());
    };
    assert_eq!(name.as_str(), "a.yaml");
    assert_eq!(url, "https://example.test/sub?key=abcd");
    assert_eq!(display_name, None);
    let defaults = SubscriptionImportOptions::from(options);
    assert_eq!(defaults.proxy_strategy, ProxyStrategy::Auto);
    assert_eq!(defaults.timeout_secs, 20);
    assert!(defaults.auto_update && !defaults.accept_invalid_certs);
    assert_eq!(defaults.user_agent, None);
    assert_eq!(defaults.update_interval_minutes, None);
    assert!(matches!(
        profile_command("subscriptions")?,
        Profile::Subscriptions
    ));
    assert!(
        matches!(profile_command("subscription a.yaml")?, Profile::Subscription { name: n } if n == name)
    );
    Ok(())
}

#[test]
fn import_options_map_each_route_and_explicit_booleans() -> TestResult {
    for (flag, expected) in [
        ("auto", ProxyStrategy::Auto),
        ("direct", ProxyStrategy::Direct),
        ("local", ProxyStrategy::LocalCore),
        ("system", ProxyStrategy::System),
    ] {
        let cli = Cli::try_parse_from([
            "ctl",
            "--json",
            "profile",
            "import-url",
            "a.yaml",
            "https://example.test",
            "--display-name",
            "Work nodes",
            "--proxy",
            flag,
            "--user-agent",
            "My Agent",
            "--timeout-secs",
            "300",
            "--auto-update",
            "false",
            "--interval-minutes",
            "45",
            "--insecure",
        ])?;
        let Some(Command::Profile(Profile::ImportUrl {
            display_name,
            options,
            ..
        })) = cli.command
        else {
            return Err("expected URL import".into());
        };
        assert_eq!(display_name.as_deref(), Some("Work nodes"));
        let options = SubscriptionImportOptions::from(options);
        assert_eq!(options.proxy_strategy, expected);
        assert_eq!(options.timeout_secs, 300);
        assert_eq!(options.user_agent.as_deref(), Some("My Agent"));
        assert_eq!(options.update_interval_minutes, Some(45));
        assert!(!options.auto_update && options.accept_invalid_certs);
    }
    Ok(())
}

fn subscription_patch(flags: &str) -> TestResult<SubscriptionOptionsPatch> {
    let Profile::SetSubscription { name, patch } =
        profile_command(&format!("set-subscription a.yaml {flags}"))?
    else {
        return Err("expected subscription patch".into());
    };
    assert_eq!(name.as_str(), "a.yaml");
    Ok(patch.into())
}

#[test]
fn patch_distinguishes_omitted_set_and_cleared_values() -> TestResult {
    let patch = subscription_patch(
        "--url https://example.test/new --proxy local --user-agent client \
        --timeout-secs 1 --auto-update false --interval-minutes 90 --insecure true",
    )?;
    assert_eq!(patch.url.as_deref(), Some("https://example.test/new"));
    assert_eq!(patch.proxy_strategy, Some(ProxyStrategy::LocalCore));
    assert_eq!(patch.user_agent, Some(Some("client".into())));
    assert_eq!(patch.timeout_secs, Some(1));
    assert_eq!(patch.auto_update, Some(false));
    assert_eq!(patch.update_interval_minutes, Some(Some(90)));
    assert_eq!(patch.accept_invalid_certs, Some(true));

    let patch = subscription_patch("--clear-user-agent --clear-interval")?;
    assert_eq!(patch.user_agent, Some(None));
    assert_eq!(patch.update_interval_minutes, Some(None));
    assert_eq!(patch.url, None);
    assert_eq!(patch.timeout_secs, None);
    assert_eq!(patch.proxy_strategy, None);
    assert_eq!(patch.auto_update, None);
    assert_eq!(patch.accept_invalid_certs, None);

    let patch = subscription_patch("--insecure false --auto-update true")?;
    assert_eq!(patch.accept_invalid_certs, Some(false));
    assert_eq!(patch.auto_update, Some(true));
    assert_eq!(patch.user_agent, None);
    assert_eq!(patch.update_interval_minutes, None);
    Ok(())
}

#[test]
fn update_requires_exactly_one_target() -> TestResult {
    for (flag, expected) in [
        ("a.yaml", (Some("a.yaml"), false, false)),
        ("--all", (None, true, false)),
        ("--due", (None, false, true)),
    ] {
        let Profile::Update(target) = profile_command(&format!("update {flag}"))? else {
            return Err("expected profile update".into());
        };
        assert_eq!(
            (
                target.name.as_ref().map(ConfigName::as_str),
                target.all,
                target.due
            ),
            expected
        );
    }
    for flags in [
        "",
        "--all --due",
        "a.yaml --all",
        "--due a.yaml",
        "a.yaml b.yaml",
    ] {
        assert!(
            parse(&format!("profile update {flags} --json")).is_err(),
            "{flags}"
        );
    }
    Ok(())
}

#[test]
fn reject_empty_or_conflicting_patches_and_invalid_subscription_options() {
    for args in [
        "set-subscription a.yaml",
        "set-subscription a.yaml --user-agent agent --clear-user-agent",
        "set-subscription a.yaml --clear-interval --interval-minutes 20",
        "set-subscription a.yaml --auto-update",
        "set-subscription a.yaml --auto-update 1",
        "set-subscription a.yaml --insecure",
        "set-subscription a.yaml --insecure yes",
        "set-subscription a.yaml --timeout-secs 301",
        "set-subscription a.yaml --proxy local-core",
        "set-subscription a.yaml --interval-minutes -1",
        "import-url a.yaml",
        "import-url a.yaml https://example.test --timeout-secs 0",
        "import-url a.yaml https://example.test --proxy unknown",
        "import-url a.yaml https://example.test --auto-update",
        "import-url a.yaml https://example.test --auto-update yes",
        "import-url a.yaml https://example.test --insecure false",
        "subscription",
        "subscriptions a.yaml",
        "update ../bad.yaml",
    ] {
        assert!(parse(&format!("--json profile {args}")).is_err(), "{args}");
    }
}
#[test]
fn probe_fields_clear_independently_and_sniffer_switches_are_explicit() {
    let mut settings = mihomo_backend::Settings::default();
    let mut apply = |args: &str| {
        let Some(Command::Settings(Settings::Set(patch))) =
            parse(&format!("settings set {args}")).unwrap().command
        else {
            panic!()
        };
        patch.apply(
            &mut settings.runtime,
            &mut settings.system_proxy_bypass,
            &mut settings.delay_probe,
        );
        settings.clone()
    };
    let initial = apply(
        "--sniffer-enable true --sniffer-override-destination true --sniffer-parse-pure-ip false --sniffer-force-dns-mapping false --delay-url https://probe.example --delay-timeout-ms 2500",
    );
    let sniffer = initial.runtime.sniffer;
    assert!(sniffer.enable && sniffer.override_destination);
    assert!(!sniffer.force_dns_mapping && !sniffer.parse_pure_ip);
    assert_eq!(
        initial.delay_probe.url.as_deref(),
        Some("https://probe.example")
    );
    let cleared = apply("--clear-delay-url");
    assert_eq!(cleared.delay_probe.url, None);
    assert_eq!(cleared.delay_probe.timeout_ms, Some(2500));
    assert!(apply("--clear-delay-timeout").delay_probe.is_empty());
    for invalid in [
        "--delay-timeout-ms 499",
        "--delay-timeout-ms 30001",
        "--delay-url https://x --clear-delay-url",
    ] {
        assert!(parse(&format!("settings set {invalid}")).is_err());
    }
}

#[test]
fn profile_modes_apply_to_both_imports_and_offline_edits() -> TestResult {
    use mihomo_backend::ProfileMode;
    assert!(matches!(
        profile_command("import a.yaml A file.yaml")?,
        Profile::Import {
            mode: Compilation::ExtractNodes,
            ..
        }
    ));
    assert!(matches!(
        profile_command("import a.yaml A file.yaml --mode preserve")?,
        Profile::Import {
            mode: Compilation::Preserve,
            ..
        }
    ));
    let Profile::ImportUrl { options, .. } =
        profile_command("import-url a.yaml https://example.org")?
    else {
        return Err("expected URL import".into());
    };
    assert_eq!(
        SubscriptionImportOptions::from(options).mode,
        ProfileMode::ExtractNodes
    );
    let Profile::ImportUrl { options, .. } =
        profile_command("import-url a.yaml https://example.org --mode preserve")?
    else {
        return Err("expected URL import".into());
    };
    assert_eq!(
        SubscriptionImportOptions::from(options).mode,
        ProfileMode::Preserve
    );
    assert!(matches!(
        profile_command("set-mode a.yaml preserve")?,
        Profile::SetMode {
            mode: Compilation::Preserve,
            ..
        }
    ));
    assert!(profile_command("set-mode a.yaml global").is_err());
    Ok(())
}
