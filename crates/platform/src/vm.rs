//! Live Windows integration tests. Run exclusively in the isolated VM.

use std::{
    collections::BTreeMap, fs, io::Read, num::NonZeroU32, os::windows::fs::symlink_file,
    path::Path, time::Duration,
};

use mihomo_contract::{config::ConfigName, update::Sha256Digest};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_BINARY, RegSetKeyValueW};
use windows::{
    Win32::Security::{
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SetFileSecurityW,
    },
    core::PCWSTR,
};

use crate::{
    Error, Result,
    autostart::Autostart,
    firewall::Firewall,
    job::JobObject,
    loopback,
    monitor::Monitor,
    native::{security_descriptor, wide},
    paths::{self, ProtectedDirectory},
    pipe::{self, SessionPolicy},
    process::{self, LaunchOptions},
    proxy::{SystemProxyManager, WinInet, WinInetBackend, bypass_for_write},
    single_instance::SingleInstance,
    status::{FirewallRuleState, ProxyOwnership, ProxySettings, StartupApproval},
};

struct Cleanup<F: Fn()>(F);

impl<F: Fn()> Drop for Cleanup<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

fn fixture_acl(path: &Path, owner: &str) -> Result<()> {
    let name = wide(path)?;
    let descriptor = security_descriptor(&format!("O:{owner}D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"))?;
    // SAFETY: Both buffers live through the synchronous call, only on the VM test's own fixture.
    unsafe {
        SetFileSecurityW(
            PCWSTR(name.as_ptr()),
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR(descriptor.0),
        )
    }
    .ok()?;
    Ok(())
}

fn protected_fixture() -> Result<tempfile::TempDir> {
    let data = paths::program_data()?;
    let root = data
        .ancestors()
        .last()
        .ok_or(Error::Invalid("volume root"))?;
    protected_fixture_in(root)
}

fn protected_fixture_in(parent: &Path) -> Result<tempfile::TempDir> {
    let temp = tempfile::Builder::new()
        .prefix("mihomo-vm-")
        .tempdir_in(parent)?;
    fixture_acl(temp.path(), "BA")?;
    Ok(temp)
}

#[test]
#[ignore = "mutates/queries live Windows OS; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn folders_mutex_and_monitor_lifetime() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    assert!(paths::local_app_data()?.is_absolute());
    assert!(paths::program_data()?.is_absolute());
    assert!(paths::user_data()?.is_absolute());
    let name = format!("MihomoVM-{}", std::process::id());
    let guard = SingleInstance::acquire(&name)?.unwrap();
    assert!(SingleInstance::acquire(&name)?.is_none());
    drop(guard);
    assert!(SingleInstance::acquire(&name)?.is_some());
    for _ in 0..3 {
        let (monitor, mut events) = Monitor::register()?;
        drop(monitor);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while events.next().await.is_some() {}
            })
            .await
            .unwrap();
        });
    }
    Ok(())
}

#[test]
#[ignore = "mutates/queries live Windows OS; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn program_data_pinning_and_inbox() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    // Leave the real ProgramData ACL intact. Protect only our new child.
    let dir = protected_fixture_in(&paths::program_data()?)?;
    let pinned = ProtectedDirectory::pin(dir.path())?;
    let owner = pipe::current_user_sid()?;
    let name: ConfigName = "work.yaml".parse().unwrap();
    let candidate = pinned.path().join(&name);
    fs::write(&candidate, b"vm-config")?;
    fixture_acl(&candidate, &owner)?;
    let mut file = paths::open_inbox(pinned.path(), &owner, &name)?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    assert_eq!(text, "vm-config");
    Ok(())
}

#[test]
#[ignore = "mutates/queries live Windows OS; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn inbox_owner_links_and_sharing() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    let dir = protected_fixture()?;
    let owner = pipe::current_user_sid()?;
    let name: ConfigName = "work.yaml".parse().unwrap();
    let candidate = dir.path().join(&name);
    fs::write(&candidate, b"test")?;
    fixture_acl(&candidate, &owner)?;
    let open = || paths::open_inbox(dir.path(), &owner, &name);
    let mut file = open()?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    assert_eq!(text, "test");
    assert!(fs::OpenOptions::new().write(true).open(&candidate).is_err());
    assert!(fs::remove_file(&candidate).is_err());
    drop(file);
    assert!(paths::open_inbox(dir.path(), "S-1-5-18", &name).is_err());
    let other = dir.path().join("second.yaml");
    fs::hard_link(&candidate, &other)?;
    assert!(open().is_err());
    fs::remove_file(&candidate)?;
    symlink_file(&other, &candidate)?;
    assert!(open().is_err());
    fs::remove_file(&candidate)?;
    fs::create_dir(&candidate)?;
    assert!(open().is_err());
    Ok(())
}

#[test]
#[ignore = "mutates/queries live Windows OS; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn atomic_job_launch_capture_and_exit() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    if let Ok(mode) = std::env::var("MIHOMO_TEST_CHILD") {
        assert_eq!(
            std::env::var("LISTEN_NAMEDPIPE_SDDL").as_deref(),
            Ok(pipe::MIHOMO_SDDL)
        );
        assert!(std::env::var_os("USERPROFILE").is_none());
        println!("child-out");
        eprintln!("child-err");
        if mode == "wait" {
            std::thread::sleep(Duration::from_secs(60));
        }
        return Ok(());
    }
    // The copied test harness is the entire fixture. No installed core is used.
    let dir = protected_fixture()?;
    let path = dir.path().join("mihomo.exe");
    fs::copy(std::env::current_exe()?, &path)?;
    fixture_acl(&path, "BA")?;
    let digest = Sha256Digest(Sha256::digest(fs::read(&path)?).into());
    let install = ProtectedDirectory::pin(dir.path())?;
    assert!(matches!(
        install.verify_binary(Sha256Digest([0; 32])),
        Err(Error::Verification(_))
    ));
    let launch = |job: &JobObject, mode: &str, capture| {
        let binary = install.verify_binary(digest)?;
        assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
        let options = LaunchOptions {
            args: [
                "--ignored",
                "--exact",
                "vm::atomic_job_launch_capture_and_exit",
                "--nocapture",
            ]
            .map(Into::into)
            .into(),
            environment: BTreeMap::from([
                ("MIHOMO_VM_OS_TESTS".into(), "1".into()),
                ("MIHOMO_TEST_CHILD".into(), mode.into()),
            ]),
            capture_output: capture,
        };
        process::spawn(job, binary, &install, &options)
    };
    let timeout = Duration::from_secs(15);
    let job = JobObject::new()?;
    let mut child = launch(&job, "exit", true)?;
    assert_eq!(child.wait(timeout)?, Some(0));
    job.wait_empty(timeout)?;
    let mut out = String::new();
    let mut err = String::new();
    child.stdout.take().unwrap().read_to_string(&mut out)?;
    child.stderr.take().unwrap().read_to_string(&mut err)?;
    assert!(out.contains("child-out") && err.contains("child-err"));
    let child = launch(&job, "wait", false)?;
    assert_eq!(job.active_processes()?, 1);
    assert!(matches!(
        job.wait_empty(Duration::ZERO),
        Err(Error::Timeout(_))
    ));
    child.terminate(259)?;
    assert_eq!(child.wait(timeout)?, Some(259));
    job.wait_empty(timeout)?;
    let child = launch(&job, "wait", false)?;
    job.terminate(37)?;
    assert_eq!(child.wait(timeout)?, Some(37));
    job.wait_empty(timeout)?;
    let job = JobObject::new()?;
    let child = launch(&job, "wait", true)?;
    assert_eq!(child.wait(Duration::ZERO)?, None);
    drop(job);
    assert!(child.wait(timeout)?.is_some());
    Ok(())
}

#[test]
#[ignore = "mutates/queries live Windows OS; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn local_pipe_identity_and_server_pid() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    let sid = pipe::current_user_sid()?;
    let name = format!(r"\\.\pipe\mihomo-vm-{}", std::process::id());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut listener = pipe::Listener::bind(&name, &sid)?;
            assert!(pipe::Listener::bind(&name, &sid).is_err());
            for _ in 0..2 {
                let mut client = pipe::open(&name)?;
                let mut server = listener.accept().await?;
                pipe::verify_server(&client, std::process::id())?;
                assert!(pipe::verify_server(&client, 0).is_err());
                let mut previous = None;
                for _ in 0..2 {
                    client.write_u8(42).await?;
                    assert_eq!(server.read_u8().await?, 42);
                    let identity = pipe::authenticate(&server)?;
                    assert_ne!(identity.logon_sid, "");
                    let exact = SessionPolicy::Exact(identity.session_id);
                    identity.authorize(&sid, exact, previous.as_deref())?;
                    assert!(
                        identity
                            .authorize("S-1-5-18", exact, Some(&identity.logon_sid))
                            .is_err()
                    );
                    assert!(
                        identity
                            .authorize(&sid, exact, Some("wrong-logon"))
                            .is_err()
                    );
                    assert!(
                        identity
                            .authorize(&sid, SessionPolicy::Exact(identity.session_id ^ 1), None)
                            .is_err()
                    );
                    if let Some(active) = pipe::active_console_session_id() {
                        let result = identity.authorize(
                            &sid,
                            SessionPolicy::Interactive(active),
                            previous.as_deref(),
                        );
                        assert_eq!(result.is_ok(), identity.session_id == active.get());
                    }
                    // Also exercise the Session 0 rejection when run from an interactive desktop.
                    let mut session_zero = identity.clone();
                    session_zero.session_id = 0;
                    assert!(
                        session_zero
                            .authorize(
                                &sid,
                                SessionPolicy::Interactive(NonZeroU32::MIN),
                                previous.as_deref()
                            )
                            .is_err()
                    );
                    previous = Some(identity.logon_sid);
                    server.write_u8(7).await?;
                    assert_eq!(client.read_u8().await?, 7);
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::Timeout("pipe exchange"))?
    })
}

#[test]
#[ignore = "installs Windows service / launches real mihomo.exe; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn scm_running_own_process_only() {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    assert!(pipe::service_pid("MihomoVmNonexistentService").is_err());
    assert!(
        ["Spooler", "WinDefend", "WSearch", "vmms"]
            .iter()
            .any(|name| pipe::service_pid(name).is_ok_and(|pid| pid > 0))
    );
}

fn wininet_fixture() -> Result<(SystemProxyManager<WinInet>, ProxySettings)> {
    let path = paths::local_app_data()?.join("mihomo-platform-vm-proxy.json");
    let mut manager = SystemProxyManager::new(WinInet, path, None)?;
    if manager.ownership() != ProxyOwnership::Unowned {
        manager.recover()?;
        return Err(Error::Conflict("recovered previous VM test, rerun"));
    }
    let initial = WinInet.query(None)?;
    if bypass_for_write(initial.bypass.as_deref())?.as_deref() != initial.bypass.as_deref() {
        return Err(Error::Conflict("VM bypass cannot be replayed verbatim"));
    }
    Ok((manager, initial))
}

#[test]
#[ignore = "mutates/queries live Windows OS; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn wininet_lan_round_trip() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    let (mut manager, initial) = wininet_fixture()?;
    let intended = ProxySettings {
        flags: 3,
        server: Some("127.0.0.1:17890".into()),
        ..initial.clone()
    };
    manager.enable(intended.clone())?;
    assert_eq!(manager.status()?.current, intended);
    assert_eq!(manager.disable()?, ProxyOwnership::Unowned);
    assert_eq!(WinInet.query(None)?, initial);
    Ok(())
}

#[test]
#[ignore = "changes WinINet LAN proxy; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn wininet_ipv6_and_trailing_slash_bypass_round_trip() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    let (mut manager, initial) = wininet_fixture()?;
    let settings = |bypass: &str| ProxySettings {
        flags: 3,
        server: Some("127.0.0.1:17890".into()),
        bypass: Some(bypass.into()),
        auto_config_url: initial.auto_config_url.clone(),
    };
    manager.enable(settings("localhost;::1;fe80::1;fe80::1%1;<local>"))?;
    assert_eq!(
        WinInet.query(None)?,
        settings("localhost;[::1];[fe80::1];[fe80::1%1];<local>")
    );
    for (input, expected) in [
        ("example.test/;/", "example.test"),
        ("http://example.test/", "http://example.test"),
        ("http://[::1]:80", "http://[::1]:80"),
        ("ftp://example.test", "ftp://example.test"),
        ("*://example.test", "*://example.test"),
        ("*.例子.test", "*.例子.test"),
    ] {
        manager.replace_owned(settings(&format!("localhost;{input};<local>")))?;
        assert_eq!(
            WinInet.query(None)?,
            settings(&format!("localhost;{expected};<local>"))
        );
    }
    let owned = WinInet.query(None)?;
    for invalid in [
        "\u{feff}",
        "foo\u{feff}bar",
        "foo\u{ad}bar",
        "foo\u{200b}bar",
        "foo\u{200c}bar",
        "foo\u{200d}bar",
        "foo\u{2060}bar",
        "foo\u{200e}bar",
        "foo\u{202e}bar",
        "10.0.0.0/8",
        "2001:db8::/32",
        "[2001:db8::]/32",
        "https://host/path",
        "http://",
        "http:///example.test",
        "//example.test",
        "/example.test",
        "foo/bar",
    ] {
        assert!(matches!(
            manager.replace_owned(settings(&format!("localhost;{invalid};<local>"))),
            Err(Error::Invalid(_))
        ));
        assert_eq!(WinInet.query(None)?, owned);
    }
    assert_eq!(manager.status()?.ownership, ProxyOwnership::Owned);
    assert_eq!(manager.disable()?, ProxyOwnership::Unowned);
    assert_eq!(WinInet.query(None)?, initial);
    Ok(())
}

#[test]
#[ignore = "changes WinINet LAN proxy; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn wininet_bypass_separators_and_null_round_trip() -> Result<()> {
    assert_eq!(std::env::var("MIHOMO_VM_OS_TESTS").as_deref(), Ok("1"));
    let (mut manager, initial) = wininet_fixture()?;
    let settings = |bypass: Option<&str>| ProxySettings {
        flags: 3,
        server: Some("127.0.0.1:17890".into()),
        bypass: bypass.map(str::to_owned),
        auto_config_url: initial.auto_config_url.clone(),
    };
    manager.enable(settings(Some(" ,;; ")))?;
    assert_eq!(WinInet.query(None)?, settings(None));
    for (input, expected) in [
        (
            ";localhost, 127.0.0.1;;<local>;",
            Some("localhost;127.0.0.1;<local>"),
        ),
        ("", None),
        (
            "foo\r\nbar\t::1\u{b}a\u{c}b\u{a0}c\u{3000}d/",
            Some("foo;bar;[::1];a;b;c;d"),
        ),
        (
            "LocalHost;LocalHost;<LOCAL>;<-loopback>",
            Some("LocalHost;LocalHost;<LOCAL>;<-loopback>"),
        ),
        (";;,", None),
    ] {
        manager.replace_owned(settings(Some(input)))?;
        assert_eq!(manager.status()?.ownership, ProxyOwnership::Owned);
        assert_eq!(WinInet.query(None)?, settings(expected));
    }
    for bad in ["x\x01", "x\x1f", "x\x7f", "x\u{85}"] {
        assert!(matches!(
            manager.replace_owned(settings(Some(bad))),
            Err(Error::Invalid(_))
        ));
        assert_eq!(WinInet.query(None)?, settings(None));
    }
    // Exercise the selective native rollback with the original bypass and
    // PAC already in place. The real manager still guards the test endpoint.
    let current = settings(initial.bypass.as_deref());
    manager.replace_owned(current.clone())?;
    assert_eq!(WinInet.query(None)?, current);
    WinInet.apply_changes(None, &current, &initial)?;
    assert_eq!(WinInet.query(None)?, initial);
    manager.disable()?;
    assert_eq!(WinInet.query(None)?, initial);
    Ok(())
}

#[test]
#[ignore = "mutates/queries live Windows OS; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn hkcu_run_round_trip() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    let name = format!("MihomoVmTest-{}", std::process::id());
    let exe = std::env::current_exe()?;
    let entry = Autostart::with_args(&name, &exe, &["--silent", "--minimized"])?;
    assert!(!entry.query()?.run_entry_matches);
    assert_eq!(entry.query()?.approval, StartupApproval::Unset);
    let _reset = Cleanup(|| {
        let _ = entry.disable();
    });
    assert!(entry.enable()?.run_entry_matches);
    assert!(!Autostart::new(&name, &exe)?.query()?.run_entry_matches);
    let value_name = wide(&name)?;
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run")?;
    let disabled = [3u32, 0, 0];
    // SAFETY: This VM-only value is scoped to the test name. Both strings are terminated,
    // and the disabled record contains exactly three initialized DWORDs.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            REG_BINARY.0,
            Some(disabled.as_ptr().cast()),
            size_of_val(&disabled).try_into()?,
        )
    }
    .ok()?;
    assert_eq!(entry.query()?.approval, StartupApproval::Disabled);
    assert!(entry.enable()?.run_entry_matches);
    assert_ne!(entry.query()?.approval, StartupApproval::Disabled);
    assert_eq!(entry.disable()?.approval, StartupApproval::Unset);
    assert!(!entry.disable()?.run_entry_matches);
    Ok(())
}

#[test]
#[ignore = "mutates/queries live Windows OS; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn firewall_scope_collision_and_removal() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    let prefix = format!("Mihomo VM Test {}", std::process::id());
    let exe = std::env::current_exe()?;
    let rules = Firewall::for_application(&exe, &prefix)?;
    let initial = rules.query()?;
    assert_eq!(initial.inbound_tcp, FirewallRuleState::Missing);
    assert_eq!(initial.inbound_udp, FirewallRuleState::Missing);
    let _reset = Cleanup(|| {
        let _ = rules.remove();
    });
    assert_eq!(rules.apply()?.inbound_tcp, FirewallRuleState::Enabled);
    assert_eq!(rules.apply()?.inbound_udp, FirewallRuleState::Enabled);
    let other = Firewall::for_application(&exe.with_file_name("unrelated.exe"), &prefix)?;
    assert_eq!(other.query()?.inbound_tcp, FirewallRuleState::Conflicting);
    assert!(other.remove().is_err());
    assert_eq!(rules.remove()?, initial);
    assert_eq!(rules.remove()?, initial);
    Ok(())
}

#[test]
#[ignore = "mutates/queries live Windows OS; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn app_container_toggle_and_restore() -> Result<()> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only OS test"
    );
    let apps = loopback::list()?;
    let target = apps
        .iter()
        .find(|app| app.app_container_sid.starts_with("S-1-15-2-"))
        .ok_or(Error::Invalid("VM needs an installed AppContainer"))?;
    let sid = &target.app_container_sid;
    let _reset = Cleanup(|| {
        let _ = loopback::set_exempt(sid, target.exempt);
    });
    loopback::set_exempt(sid, !target.exempt)?;
    loopback::set_exempt(sid, !target.exempt)?;
    assert!(
        loopback::list()?
            .iter()
            .any(|app| app.app_container_sid == *sid && app.exempt != target.exempt)
    );
    loopback::set_exempt(sid, target.exempt)?;
    assert!(
        loopback::list()?
            .iter()
            .any(|app| app.app_container_sid == *sid && app.exempt == target.exempt)
    );
    Ok(())
}
