//! Only this module launches Mihomo. Configuration generations are immutable
//! snapshots. Restarts never re-open a previously authorized inbox filename.
mod assets;
mod output;

use mihomo_config::{
    ConfigName, ControllerInjection, EffectiveTun, MAX_CONFIG_BYTES, Policy,
    compiler::prepare_for_service, effective_tun, write_atomic,
};
use mihomo_contract::{
    config::RoutingMode,
    lifecycle::{AppliedConfig, CoreFailure as Failure, LiveRuntime},
};
use mihomo_controller::{Client, Connector, ControllerError};
use mihomo_platform::{
    job::JobObject,
    network::{
        LocalDnsProbe, LocalDnsProbeOutcome, NetworkSnapshot, capture_snapshot, probe_local_tun_dns,
    },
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
    task::{JoinHandle, spawn_blocking},
    time::{sleep, timeout},
};

use crate::{
    diagnostics::{failure, report},
    policy::Context,
    supervisor::{
        RecoveryOutcome,
        tun::{self, TunHealth},
    },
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
    pub(crate) tun: EffectiveTun,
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
        let tun = effective_tun(&candidate.bytes)
            .map_err(failure("inspect candidate TUN", Failure::InvalidConfig))?;
        let prepared = Prepared {
            candidate,
            tun,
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
    baseline_luid: Option<u64>,
    initial_luid: Option<JoinHandle<Option<u64>>>,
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
                baseline_luid: None,
                initial_luid: None,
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

    pub(crate) async fn ready(&mut self) -> bool {
        let ready = controller_ok("wait for core listeners", READY, async {
            self.client.version().await?;
            self.client
                .wait_for_runtime(self.active.applied.runtime)
                .await
        })
        .await;
        if ready && self.active.tun.enabled {
            // Do not hold up readiness on IP Helper. This task owns no child resources.
            let device = self.active.tun.device.clone();
            self.initial_luid = Some(spawn_blocking(move || {
                let snapshot = capture_snapshot().ok()?;
                tun::initial_luid(&device, &snapshot)
            }));
        }
        ready
    }

    async fn healthy(&self) -> bool {
        self.confirm(self.active.applied.runtime, Duration::from_secs(3))
            .await
    }

    pub(crate) fn reset_tun_baseline(&mut self) {
        self.baseline_luid = None;
        if let Some(task) = self.initial_luid.take() {
            task.abort();
        }
    }

    pub(crate) async fn inspect_recovery(&mut self) -> RecoveryOutcome {
        if !self.healthy().await
            || !controller_ok(
                "flush DNS",
                Duration::from_secs(5),
                self.client.flush_dns_cache(),
            )
            .await
        {
            return RecoveryOutcome::Reload;
        }
        if !self.active.tun.enabled {
            return RecoveryOutcome::Healthy;
        }
        // Never let a late startup observation overwrite a newer healthy sample.
        if let Some(task) = self.initial_luid.take() {
            if task.is_finished() {
                match task.await {
                    Ok(luid) => self.baseline_luid = luid,
                    Err(error) => report("join initial TUN snapshot", &error),
                }
            } else {
                task.abort();
            }
        }
        let Some(snapshot) = recovery_snapshot(spawn_blocking(capture_snapshot)).await else {
            return RecoveryOutcome::Suppressed;
        };
        inspect_snapshot(
            &self.active.tun,
            &mut self.baseline_luid,
            &snapshot,
            probe_local_tun_dns,
        )
        .await
    }

    async fn confirm(&self, expected: LiveRuntime, deadline: Duration) -> bool {
        !self.exited()
            && controller_ok("confirm core runtime", deadline, async {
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
        if !applied || !self.confirm(new.applied.runtime, READY).await {
            // The caller always restarts from the saved bytes in this case,
            // even if the controller timed out during the PUT or PATCH.
            write_atomic(&path, self.active.yaml.as_bytes())
                .map_err(failure("restore active config", Failure::HealthCheck))?;
            return Err(Failure::HealthCheck);
        }
        if new.patch.is_none() {
            self.generation = self.generation.wrapping_add(1);
        }
        if self.active.tun.enabled != new.tun.enabled || self.active.tun.device != new.tun.device {
            self.reset_tun_baseline();
        }
        self.active = new;
        Ok(())
    }
}

async fn recovery_snapshot(
    task: JoinHandle<mihomo_platform::Result<NetworkSnapshot>>,
) -> Option<NetworkSnapshot> {
    match timeout(Duration::from_secs(2), task).await {
        Ok(Ok(Ok(snapshot))) => return Some(snapshot),
        Ok(Ok(Err(error))) => report("capture recovery network snapshot", &error),
        Ok(Err(error)) => report("join recovery network snapshot", &error),
        Err(error) => report("wait for recovery network snapshot", &error),
    }
    None
}

fn scoped_probe(
    target: &EffectiveTun,
    snapshot: &NetworkSnapshot,
    structural: TunHealth,
) -> Option<LocalDnsProbe> {
    let dns = target.local_dns?;
    if !matches!(structural, TunHealth::Healthy { .. } | TunHealth::SoftStale) {
        return None;
    }
    let adapter = tun::operational_adapter(&target.device, snapshot).ok()?;
    (adapter.index != 0).then_some(LocalDnsProbe {
        source: dns.source,
        target: dns.peer,
        if_index: adapter.index,
    })
}

pub(crate) async fn inspect_snapshot(
    target: &EffectiveTun,
    baseline: &mut Option<u64>,
    snapshot: &NetworkSnapshot,
    probe: impl AsyncFnOnce(LocalDnsProbe) -> LocalDnsProbeOutcome,
) -> RecoveryOutcome {
    let structural = tun::classify(target, *baseline, snapshot, None);
    let (verdict, dns) = if let Some(params) = scoped_probe(target, snapshot, structural) {
        let dns = Some(probe(params).await);
        (tun::classify(target, *baseline, snapshot, dns), dns)
    } else {
        (structural, None)
    };
    match verdict {
        TunHealth::Healthy { luid } => *baseline = Some(luid),
        TunHealth::NotApplicable => {}
        TunHealth::Settling
        | TunHealth::WaitingOffline
        | TunHealth::Suppressed
        | TunHealth::SoftStale
        | TunHealth::StructuralBroken { .. } => {
            tracing::warn!(?verdict, ?structural, ?dns, "TUN recovery inspection");
        }
    }
    RecoveryOutcome::from(verdict)
}

async fn controller_ok<T>(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn failed_cancelled_or_slow_capture_is_distinct_from_no_adapters() {
        let failed = tokio::spawn(async { Err(mihomo_platform::Error::Denied("fixture")) });
        assert!(recovery_snapshot(failed).await.is_none());
        let cancelled = tokio::spawn(std::future::pending());
        cancelled.abort();
        assert!(recovery_snapshot(cancelled).await.is_none());
        let slow = tokio::spawn(async {
            sleep(Duration::from_secs(3)).await;
            Ok(NetworkSnapshot::default())
        });
        assert!(recovery_snapshot(slow).await.is_none());
        let empty = tokio::spawn(async { Ok(NetworkSnapshot::default()) });
        assert_eq!(
            recovery_snapshot(empty).await,
            Some(NetworkSnapshot::default())
        );
    }
}
