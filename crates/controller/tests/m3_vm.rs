//! Run only inside the isolated, elevated Hyper-V guest.

#![cfg(windows)]
#![forbid(unsafe_code)]

use std::{error::Error, io, path::Path, sync::Arc, time::Duration};

use mihomo_config::{
    ControllerInjection, Policy, RuntimeSettings, compile, compile_for_service, write_atomic,
};
use mihomo_contract::{config::RoutingMode, update::Sha256Digest};
use mihomo_controller::{Client, Connector, Timeouts};
use mihomo_platform::{
    job::JobObject,
    paths::ProtectedDirectory,
    pipe,
    process::{self, Child, LaunchOptions},
};
use tokio::{
    net::windows::named_pipe::NamedPipeClient,
    time::{sleep, timeout},
};

const PIN: &str = "34b3b52480a079e496e44b0058ad0b29b6e5f3c873970b2764a429837494028a";
const DEADLINE: Duration = Duration::from_secs(15);

struct ChildPipe {
    name: String,
    child: Arc<Child>,
}

impl Connector for ChildPipe {
    type Stream = NamedPipeClient;

    async fn connect(&self) -> io::Result<Self::Stream> {
        // An instance may be briefly busy while the Go listener accepts the
        // previous stream. Retry only opening, never replay a request.
        loop {
            match pipe::connect_child(&self.name, &self.child) {
                Ok(pipe) => return Ok(pipe),
                Err(mihomo_platform::Error::Windows(err))
                    if matches!(err.code().0 & 0xffff, 2 | 231) =>
                {
                    if self
                        .child
                        .wait(Duration::ZERO)
                        .map_err(io::Error::other)?
                        .is_some()
                    {
                        return Err(io::Error::other("child exited before pipe readiness"));
                    }
                    sleep(Duration::from_millis(25)).await;
                }
                Err(err) => return Err(io::Error::other(err)),
            }
        }
    }
}

fn launch(
    job: &JobObject,
    install: &ProtectedDirectory,
    work: &ProtectedDirectory,
    stage: &Path,
    test: bool,
) -> Result<Child, Box<dyn Error>> {
    let mut digest = [0; 32];
    hex::decode_to_slice(PIN, &mut digest)?;
    let binary = install.verify_binary(Sha256Digest(digest))?;
    let mut options = LaunchOptions::default();
    if test {
        options.args.push("-t".into());
    }
    options
        .args
        .extend(["-d".into(), work.path().into(), "-f".into(), stage.into()]);
    // process::spawn also reserves this exact value against replacement.
    options
        .environment
        .insert("LISTEN_NAMEDPIPE_SDDL".into(), pipe::MIHOMO_SDDL.into());
    Ok(process::spawn(job, binary, work, &options)?)
}

async fn verify(client: Client<ChildPipe>, stage: &Path) -> Result<(), Box<dyn Error>> {
    assert_eq!(client.version().await?.version, "v1.19.36");
    assert!(client.proxies().await?.iter().any(|p| p.name == "DIRECT"));
    assert!(client.groups().await?.iter().any(|g| g.name == "vm-select"));
    assert!(
        client
            .rules()
            .await?
            .iter()
            .any(|r| r.target == "vm-select")
    );
    client.set_routing_mode(RoutingMode::Direct).await?;
    client.reload_config(stage).await?;
    client.flush_dns_cache().await?;
    client.connections().await?;

    let mut traffic = client.stream_traffic();
    let mut memory = client.stream_memory();
    let mut connections = client.stream_connections(250.try_into()?);
    let (_, sample, _) = timeout(DEADLINE, async {
        tokio::try_join!(traffic.recv(), memory.recv(), connections.recv())
    })
    .await??;
    assert!(sample.in_use_bytes > 0);
    drop((traffic, memory, connections));
    tokio::task::yield_now().await;
    Ok(())
}

#[test]
#[ignore = "installs Windows service / launches real mihomo.exe; run inside Hyper-V VM with MIHOMO_VM_OS_TESTS=1"]
fn live_controller_over_verified_pipe() -> Result<(), Box<dyn Error>> {
    assert!(
        std::env::var("MIHOMO_VM_OS_TESTS").as_deref() == Ok("1"),
        "VM-only live controller test"
    );
    let install = ProtectedDirectory::pin(Path::new(r"C:\mihomo-test"))?;
    let tmp = tempfile::tempdir_in(install.path())?;
    let work = ProtectedDirectory::pin(tmp.path())?;
    let check_tmp = tempfile::tempdir_in(install.path())?;
    let check = ProtectedDirectory::pin(check_tmp.path())?;
    let settings: RuntimeSettings =
        serde_json::from_str(r#"{"mixed_port":27890,"primary_dns":"1.1.1.1"}"#)?;
    let raw = br"
x-selector: &selector {type: select, proxies: [DIRECT, REJECT]}
proxy-groups:
  - <<: *selector
    name: vm-select
dns:
  nameserver: ['https://1.1.1.1/dns-query#h3=true', 'tls://1.1.1.1:853']
rules: ['MATCH,vm-select']
";
    let candidate = compile(raw, &settings, None)?;
    let controller = ControllerInjection::named_pipe()?;
    let yaml = compile_for_service(candidate.as_bytes(), &controller, Policy::default())?;
    let stage = work.path().join("active.yaml");
    let check_stage = check.path().join("active.yaml");
    write_atomic(&stage, yaml.as_bytes())?;
    write_atomic(&check_stage, yaml.as_bytes())?;

    let job = JobObject::new()?;
    let preflight = launch(&job, &install, &check, &check_stage, true)?;
    assert_eq!(preflight.wait(DEADLINE)?, Some(0), "mihomo -t failed");
    job.wait_empty(DEADLINE)?;
    let child = Arc::new(launch(&job, &install, &work, &stage, false)?);
    let connector = ChildPipe {
        name: controller
            .pipe_name()
            .ok_or("missing controller pipe")?
            .into(),
        child: child.clone(),
    };
    let client = Client::named_pipe(connector).with_timeouts(Timeouts {
        request: DEADLINE,
        idle: Duration::from_secs(5),
        ..Timeouts::default()
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(verify(client, &stage));
    drop(runtime);
    job.terminate(0)?;
    assert_eq!(child.wait(DEADLINE)?, Some(0));
    job.wait_empty(DEADLINE)?;
    result
}
