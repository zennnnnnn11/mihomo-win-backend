//! Only this module launches Mihomo. Configuration generations are immutable
//! snapshots. Restarts never re-open a previously authorized inbox filename.
mod assets;
mod output;

use mihomo_config::{
    ConfigName, ControllerInjection, MAX_CONFIG_BYTES, Policy, compiler::prepare_for_service,
    write_atomic,
};
use mihomo_contract::{
    config::RoutingMode,
    lifecycle::{AppliedConfig, CoreFailure as Failure, LiveRuntime},
};
use mihomo_controller::{Client, Connector, ControllerError};
use mihomo_platform::{
    job::JobObject,
    paths::{self, ProtectedDirectory},
    pipe,
    process::{self, Child, LaunchOptions},
};
use mihomo_updater::Sha256Digest;
use std::{
    io::{self, Read},
    num::NonZeroU32,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::windows::named_pipe::NamedPipeClient,
    task::spawn_blocking,
    time::{sleep, timeout},
};

use crate::{
    diagnostics::{failure, report},
    policy::Context,
};

type Result<T> = std::result::Result<T, Failure>;
const STOP: Duration = Duration::from_secs(5);
const PREFLIGHT: Duration = Duration::from_secs(10);
const READY: Duration = Duration::from_secs(10);
const ACTIVE: &str = "active.yaml";

pub(crate) struct ChildPipe {
    name: String,
    child: Arc<Child>,
}
impl Connector for ChildPipe {
    type Stream = NamedPipeClient;
    async fn connect(&self) -> io::Result<Self::Stream> {
        loop {
            match pipe::connect_child(&self.name, &self.child) {
                Ok(stream) => return Ok(stream),
                Err(e) if pipe::not_ready(&e) => {
                    if self
                        .child
                        .wait(Duration::ZERO)
                        .map_err(io::Error::other)?
                        .is_some()
                    {
                        return Err(io::Error::other("controller exited"));
                    }
                    sleep(Duration::from_millis(25)).await;
                }
                Err(e) => return Err(io::Error::other(e)),
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Candidate {
    pub name: ConfigName,
    bytes: Arc<[u8]>,
}

impl Candidate {
    pub(crate) fn read(ctx: &Context, name: ConfigName) -> Result<Self> {
        let file = paths::open_inbox(&ctx.policy.inbox_dir, &ctx.policy.owner_sid, &name)
            .map_err(failure("open inbox", Failure::InvalidConfig))?;
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(failure("read inbox", Failure::InvalidConfig))?;
        if bytes.len() > MAX_CONFIG_BYTES {
            tracing::warn!("inbox candidate exceeds byte limit");
            return Err(Failure::InvalidConfig);
        }
        Ok(Self {
            name,
            bytes: bytes.into(),
        })
    }
}

pub(crate) struct Prepared {
    pub candidate: Candidate,
    injection: Arc<ControllerInjection>,
    yaml: String,
    pub applied: AppliedConfig,
    patch: Option<RoutingMode>,
}

fn launch(
    ctx: &Context,
    work: &ProtectedDirectory,
    pin: Sha256Digest,
    test: bool,
) -> Result<Process> {
    let mut options = LaunchOptions {
        capture_output: !test,
        ..LaunchOptions::default()
    };
    if test {
        options.args.push("-t".into());
    }
    options.args.extend([
        "-d".into(),
        work.path().into(),
        "-f".into(),
        work.path().join(ACTIVE).into(),
    ]);
    options
        .environment
        .insert("LISTEN_NAMEDPIPE_SDDL".into(), pipe::MIHOMO_SDDL.into());
    let job = JobObject::new().map_err(failure("create core job", Failure::Spawn))?;
    let binary = ctx
        .install
        .verify_binary(pin)
        .map_err(failure("verify core binary", Failure::IntegrityCheck))?;
    let mut child = process::spawn(&job, binary, work, &options)
        .map_err(failure("launch core", Failure::Spawn))?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let mut process = Process {
        job,
        output: output::Readers::default(),
        child: Arc::new(child),
    };
    // A partially started pair still needs job termination and a reader join.
    if !test && let Err(reason) = process.output.start(stdout, stderr) {
        process.terminate()?;
        return Err(reason);
    }
    Ok(process)
}

pub(crate) enum Source {
    Inbox(ConfigName),
    Saved(Candidate),
    Route(Candidate, RoutingMode),
}

impl Source {
    pub(crate) fn name(&self) -> &ConfigName {
        match self {
            Self::Inbox(name) => name,
            Self::Saved(c) | Self::Route(c, _) => &c.name,
        }
    }
}

pub(crate) async fn prepare(
    ctx: Arc<Context>,
    pin: Sha256Digest,
    source: Source,
    reuse: Option<Arc<ControllerInjection>>,
) -> Result<Prepared> {
    spawn_blocking(move || {
        let (candidate, patch) = match source {
            Source::Route(mut saved, mode) => {
                saved.bytes = mihomo_config::compiler::with_routing_mode(&saved.bytes, mode)
                    .map_err(failure("update saved mode", Failure::InvalidConfig))?
                    .into_bytes()
                    .into();
                (saved, Some(mode))
            }
            Source::Saved(saved) => (saved, None),
            Source::Inbox(name) => (Candidate::read(&ctx, name)?, None),
        };
        let injection = match reuse {
            Some(active) => active,
            None => Arc::new(
                ControllerInjection::named_pipe()
                    .map_err(failure("create controller endpoint", Failure::Spawn))?,
            ),
        };
        let (yaml, applied) = prepare_for_service(
            &candidate.bytes,
            &injection,
            Policy {
                allow_file_providers: ctx.policy.allow_file_providers,
            },
        )
        .map_err(failure("compile candidate", Failure::InvalidConfig))?;
        let prepared = Prepared {
            candidate,
            injection,
            yaml,
            applied,
            patch,
        };
        // The only input to a mode PATCH is an enum. The rest of the candidate
        // comes from the running generation and has already passed preflight.
        if patch.is_some() {
            return Ok(prepared);
        }
        let temp = tempfile::tempdir_in(ctx.runtime.path())
            .map_err(failure("create preflight directory", Failure::Spawn))?;
        let check = ProtectedDirectory::pin(temp.path())
            .map_err(failure("pin preflight directory", Failure::IntegrityCheck))?;
        assets::preflight(&ctx, &check)?;
        write_atomic(&check.path().join(ACTIVE), prepared.yaml.as_bytes())
            .map_err(failure("stage preflight config", Failure::Spawn))?;
        let test = launch(&ctx, &check, pin, true)?;
        let valid = match test.child.wait(PREFLIGHT) {
            Ok(Some(0)) => test
                .job
                .wait_empty(STOP)
                .inspect_err(|e| report("preflight job drain", e))
                .is_ok(),
            Ok(exit) => {
                tracing::warn!(?exit, "preflight failed or timed out");
                false
            }
            Err(e) => {
                report("wait for preflight", &e);
                false
            }
        };
        if !valid {
            test.terminate()?;
            return Err(Failure::InvalidConfig);
        }
        Ok(prepared)
    })
    .await
    .map_err(failure("join preflight", Failure::Spawn))?
}

struct Process {
    job: JobObject,
    child: Arc<Child>,
    output: output::Readers,
}

impl Process {
    fn terminate(&self) -> Result<()> {
        let start = Instant::now();
        let termination_requested = self
            .job
            .active_processes()
            .map_err(failure("query job", Failure::StopTimeout))?
            != 0;
        if termination_requested {
            self.job
                .terminate(0)
                .map_err(failure("terminate job", Failure::StopTimeout))?;
        }
        let exit = self
            .child
            .wait(STOP.saturating_sub(start.elapsed()))
            .map_err(failure("wait for core exit", Failure::StopTimeout))?
            .ok_or_else(|| {
                tracing::warn!(pid = self.child.id(), "core stop timed out");
                Failure::StopTimeout
            })?;
        tracing::info!(
            pid = self.child.id(),
            exit,
            termination_requested,
            "core exited"
        );
        self.job
            .wait_empty(STOP.saturating_sub(start.elapsed()))
            .map_err(failure("drain core job", Failure::StopTimeout))?;
        self.output.finish(self.child.id(), start + STOP)
    }
}

pub(crate) struct Live {
    process: Arc<Process>,
    home: ProtectedDirectory,
    pub pid: NonZeroU32,
    pub generation: u64,
    pub client: Client<ChildPipe>,
    pub active: Prepared,
}

impl Live {
    pub(crate) async fn start(
        ctx: Arc<Context>,
        pin: Sha256Digest,
        active: Prepared,
    ) -> Result<Self> {
        spawn_blocking(move || {
            let home = assets::live(&ctx)?;
            write_atomic(&home.path().join(ACTIVE), active.yaml.as_bytes())
                .map_err(failure("stage live config", Failure::Spawn))?;
            let name = active
                .injection
                .pipe_name()
                .ok_or(Failure::Spawn)?
                .to_owned();
            let process = Arc::new(launch(&ctx, &home, pin, false)?);
            let pid = NonZeroU32::new(process.child.id()).ok_or(Failure::Spawn)?;
            let client = Client::named_pipe(ChildPipe {
                name,
                child: process.child.clone(),
            });
            Ok(Self {
                process,
                home,
                pid,
                generation: 0,
                client,
                active,
            })
        })
        .await
        .map_err(failure("join core launch", Failure::Spawn))?
    }

    pub(crate) fn injection(&self) -> Arc<ControllerInjection> {
        self.active.injection.clone()
    }

    pub(crate) fn exited(&self) -> bool {
        match self.process.child.wait(Duration::ZERO) {
            Ok(exit) => exit.is_some(),
            Err(e) => {
                report("check live core exit", &e);
                true
            }
        }
    }

    pub(crate) async fn ready(&self) -> bool {
        controller_ok("wait for core listeners", READY, async {
            self.client.version().await?;
            self.client
                .wait_for_runtime(self.active.applied.runtime)
                .await
        })
        .await
    }

    pub(crate) async fn healthy(&self) -> bool {
        self.confirm(self.active.applied.runtime).await
    }

    async fn confirm(&self, expected: LiveRuntime) -> bool {
        !self.exited()
            && controller_ok("confirm core runtime", READY, async {
                self.client.version().await?;
                if self.client.runtime().await? != Some(expected) {
                    return Err(ControllerError::InvalidResponse);
                }
                Ok(())
            })
            .await
    }

    pub(crate) async fn probe(&self, deadline: Duration) -> bool {
        !self.exited() && controller_ok("core health probe", deadline, self.client.version()).await
    }

    pub(crate) async fn stop(&self) -> Result<()> {
        let process = self.process.clone();
        spawn_blocking(move || process.terminate())
            .await
            .map_err(failure("join core stop", Failure::StopTimeout))?
    }

    pub(crate) async fn reload(&mut self, new: Prepared) -> Result<()> {
        let path = self.home.path().join(ACTIVE);
        write_atomic(&path, new.yaml.as_bytes())
            .map_err(failure("stage reload", Failure::Spawn))?;
        let applied = match new.patch {
            Some(mode) => {
                controller_ok("change mode", READY, self.client.set_routing_mode(mode)).await
            }
            None => controller_ok("reload core", READY, self.client.reload_config(&path)).await,
        };
        if !applied || !self.confirm(new.applied.runtime).await {
            // The caller always restarts from the saved bytes in this case,
            // even if the controller timed out during the PUT or PATCH.
            write_atomic(&path, self.active.yaml.as_bytes())
                .map_err(failure("restore active config", Failure::HealthCheck))?;
            return Err(Failure::HealthCheck);
        }
        if new.patch.is_none() {
            self.generation = self.generation.wrapping_add(1);
        }
        self.active = new;
        Ok(())
    }
}

pub(crate) async fn controller_ok<T>(
    operation: &'static str,
    deadline: Duration,
    request: impl Future<Output = std::result::Result<T, ControllerError>>,
) -> bool {
    match timeout(deadline, request).await {
        Ok(Ok(_)) => return true,
        Ok(Err(e)) => report(operation, &e),
        Err(e) => report(operation, &e),
    }
    false
}
