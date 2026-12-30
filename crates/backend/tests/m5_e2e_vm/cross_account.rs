//! The guest administrator knows the random controller name. Give the probe that
//! name explicitly so the test measures the DACL even if the name is disclosed.
use super::{Guest, ROOT, Result, checked, pid, powershell};
use granit_parser::{Event, Parser};
use mihomo_backend::Backend;
use mihomo_platform::{paths, pipe};
use std::{env, fs, io, num::NonZeroU32, os::windows::fs::OpenOptionsExt, path::Path};
use tokio::net::windows::named_pipe::ClientOptions;

const DIRECTORIES: [&str; 3] = ["inbox", "runtime", "install"];
const SENTINEL: &str = "m6-sentinel.yaml";
const CONTENT: &[u8] = b"rules: ['MATCH,DIRECT']\n";
// Both invocations use the same SID checks and revoke-before-delete path.
const PROBE: &str = concat!(
    "$batchLogonSource = @'\n",
    include_str!("BatchLogon.cs"),
    "\n'@\n",
    include_str!("probe.ps1"),
);

fn controller_pipe(active: &str) -> Result<String> {
    let mut events = Parser::new_from_str(active);
    while let Some(event) = events.next() {
        if let Event::Scalar(key, ..) = event?.0
            && key == "external-controller-pipe"
            && let Some((Event::Scalar(name, ..), _)) = events.next().transpose()?
            && name.starts_with(r"\\.\pipe\mihomo-")
        {
            return Ok(name.into_owned());
        }
    }
    Err("missing controller pipe in the active fixture".into())
}

// Arm cleanup before starting PowerShell, including a timeout after New-LocalUser.
// Match both the random name and this fixture's marker before removing by SID.
struct Account<'a> {
    name: String,
    fixture: &'a str,
    removed: bool,
}

impl Account<'_> {
    fn run(&self, action: &str) -> Result<()> {
        checked(
            powershell(PROBE)
                .env("M6_ACTION", action)
                .env("M6_ACCOUNT", &self.name)
                .env("M6_FIXTURE", self.fixture)
                .env("M6_HOME", Path::new(ROOT).join(self.fixture)),
        )?;
        Ok(())
    }

    fn remove(&mut self) -> Result<()> {
        self.run("cleanup")?;
        self.removed = true;
        Ok(())
    }
}

impl Drop for Account<'_> {
    fn drop(&mut self) {
        if self.removed {
            return;
        }
        // A hard timeout in checked() could kill PowerShell before its finally.
        if let Err(e) = self.remove() {
            eprintln!("failed to clean up guest probe {} ({e})", self.name);
        }
    }
}

pub(super) async fn verify(guest: &Guest, backend: &Backend, core: NonZeroU32) -> Result<()> {
    let home = guest.dir.path();
    let active = fs::read_to_string(home.join("runtime/live/active.yaml"))?;
    let controller = controller_pipe(&active)?;
    let client = ClientOptions::new().open(&controller)?;
    pipe::verify_server(&client, core.get())?;
    drop(client);
    let service = pipe::service_pid(&guest.config.service_name)?;

    // Use an actual owner-published inbox leaf and unlocked, disposable files
    // elsewhere. A live image lock must never stand in for an ACL denial.
    paths::publish_inbox(&guest.config.inbox_dir, &SENTINEL.parse()?, CONTENT)?;
    for dir in ["runtime", "install"] {
        fs::write(home.join(dir).join(SENTINEL), CONTENT)?;
    }
    fs::copy(env::current_exe()?, home.join("probe.exe"))?;
    // Task Scheduler does not inherit the launching process's environment.
    // Keep both pipe names out of the task definition and command lines.
    fs::write(
        home.join("probe.json"),
        serde_json::to_vec(&[&guest.config.pipe_name, &controller])?,
    )?;
    fs::create_dir(home.join("scratch"))?;
    let mut account = Account {
        name: format!("M6{:016x}", getrandom::u64().map_err(io::Error::other)?),
        fixture: &guest.config.service_name,
        removed: false,
    };
    account.run("probe")?;
    account.remove()?;
    for dir in DIRECTORIES {
        assert_eq!(fs::read(home.join(dir).join(SENTINEL))?, CONTENT);
    }
    assert_eq!(pipe::service_pid(&guest.config.service_name)?, service);
    assert_eq!(pid(backend.service_status().await?)?, core);
    assert_eq!(backend.core_version().await?.version, "v1.19.36");
    println!(
        "cross-account access denied (5) on both pipes and all three directories, user removed"
    );
    Ok(())
}

fn denied<T>(operation: &str, result: io::Result<T>) -> Result<()> {
    match result {
        Err(e) if e.raw_os_error() == Some(5) => Ok(()),
        Err(e) => Err(format!("{operation}: expected ERROR_ACCESS_DENIED, got {e}").into()),
        Ok(_) => Err(format!("{operation}: unexpected access").into()),
    }
}

#[test]
fn probe_requires_the_injected_pipe() -> Result<()> {
    let injection = mihomo_config::ControllerInjection::named_pipe()?;
    let yaml = mihomo_config::compile_for_service(
        super::PROFILE.as_bytes(),
        &injection,
        mihomo_config::Policy::default(),
    )?;
    assert_eq!(
        Some(controller_pipe(&yaml)?.as_str()),
        injection.pipe_name()
    );
    assert!(controller_pipe(super::PROFILE).is_err());
    Ok(())
}

#[test]
fn only_windows_access_denied_passes() {
    assert!(denied("probe", Ok(())).is_err());
    for code in [2, 3, 5, 32, 80, 231] {
        assert_eq!(
            denied::<()>("probe", Err(io::Error::from_raw_os_error(code))).is_ok(),
            code == 5
        );
    }
}

pub(super) fn standard_user_probe() -> Result<()> {
    assert_eq!(pipe::current_user_sid()?, env::var("M6_SID")?);
    let exe = env::current_exe()?;
    let home = exe.parent().ok_or("missing probe directory")?;
    assert_eq!(home.parent(), Some(Path::new(ROOT)));
    assert!(
        home.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("MihomoM5-"))
    );
    // Prove traversal, read and scratch access before counting any denials.
    fs::File::open(&exe)?;
    let [service, core]: [String; 2] = serde_json::from_slice(&fs::read(home.join("probe.json"))?)?;
    let scratch = home.join("scratch");
    let source = scratch.join("source");
    let replacement = scratch.join("replacement");
    fs::write(&source, b"changed")?;
    fs::write(&replacement, CONTENT)?;
    fs::rename(&source, &replacement)?;

    for (key, name) in [("service pipe", service), ("controller pipe", core)] {
        assert!(name.starts_with(r"\\.\pipe\"));
        // Match the real client's ReadData | WriteData | Synchronize. Generic
        // write also asks for instance creation and could give a false pass.
        denied(
            key,
            fs::File::options()
                .access_mode(0x0010_0083)
                .share_mode(0)
                .open(name),
        )?;
    }
    for dir in DIRECTORIES {
        let parent = home.join(dir);
        let file = parent.join(SENTINEL);
        denied(
            &format!("{dir} create"),
            fs::File::create_new(parent.join("m6-new.yaml")),
        )?;
        denied(
            &format!("{dir} write"),
            fs::File::options().access_mode(2).open(&file),
        )?;
        denied(&format!("{dir} overwrite"), fs::write(&file, b"changed"))?;
        denied(&format!("{dir} replace"), fs::rename(&replacement, &file))?;
        denied(&format!("{dir} delete"), fs::remove_file(file))?;
    }
    fs::remove_file(replacement)?;
    println!("M6_PROBE_PASSED");
    Ok(())
}
