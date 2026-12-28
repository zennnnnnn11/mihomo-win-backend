//! Only this module launches children. Configuration generations are immutable
//! snapshots. Restarts never re-open a previously authorized inbox filename.
use mihomo_config::{
    ConfigName, ControllerInjection, MAX_CONFIG_BYTES, Policy, compile_for_service, write_atomic,
};
use mihomo_contract::lifecycle::CoreFailure as Failure;
use mihomo_controller::{Client, Connector};
use mihomo_platform::{
    job::JobObject,
    paths::{self, ProtectedDirectory},
    pipe,
    process::{self, Child, LaunchOptions},
};
use mihomo_updater::{Asset, Sha256Digest, byte_limit};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    num::NonZeroU32,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use tokio::{
    net::windows::named_pipe::NamedPipeClient,
    task::spawn_blocking,
    time::{sleep, timeout},
};

use crate::policy::{Context, filename};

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
                Err(mihomo_platform::Error::Windows(e))
                    if matches!(e.code().0 & 0xffff, 2 | 231) =>
                {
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
            .map_err(|_| Failure::InvalidConfig)?;
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::InvalidConfig)?;
        if bytes.len() > MAX_CONFIG_BYTES {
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
}

fn launch(
    ctx: &Context,
    work: &ProtectedDirectory,
    pin: Sha256Digest,
    test: bool,
) -> Result<Process> {
    let mut options = LaunchOptions::default();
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
    let job = JobObject::new().map_err(|_| Failure::Spawn)?;
    let binary = ctx
        .install
        .verify_binary(pin)
        .map_err(|_| Failure::IntegrityCheck)?;
    let child = process::spawn(&job, binary, work, &options).map_err(|_| Failure::Spawn)?;
    Ok(Process {
        job,
        child: Arc::new(child),
    })
}

fn work_dir(path: &Path) -> Result<ProtectedDirectory> {
    if let Err(e) = fs::create_dir(path)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(Failure::Spawn);
    }
    ProtectedDirectory::pin(path).map_err(|_| Failure::IntegrityCheck)
}

fn copy_asset(
    source: File,
    destination: &ProtectedDirectory,
    name: &str,
    limit: u64,
) -> Result<()> {
    let mut temp = NamedTempFile::new_in(destination.path()).map_err(|_| Failure::Spawn)?;
    if io::copy(&mut source.take(limit + 1), &mut temp).map_err(|_| Failure::Spawn)? > limit {
        return Err(Failure::IntegrityCheck);
    }
    temp.flush()
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|_| Failure::Spawn)?;
    temp.persist(destination.path().join(name))
        .map_err(|_| Failure::Spawn)?;
    Ok(())
}

// File providers are provisioned separately from the writable runtime cache.
// Pin each directory before enumeration, including nested provider groups.
fn providers(source: &Path, dest: &ProtectedDirectory, depth: usize) -> Result<()> {
    if depth > 32 || dest.path().starts_with(source) {
        return Err(Failure::IntegrityCheck);
    }
    let dir = ProtectedDirectory::pin(source).map_err(|_| Failure::IntegrityCheck)?;
    for item in fs::read_dir(dir.path()).map_err(|_| Failure::IntegrityCheck)? {
        let item = item.map_err(|_| Failure::IntegrityCheck)?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| Failure::IntegrityCheck)?;
        let kind = item.file_type().map_err(|_| Failure::IntegrityCheck)?;
        if kind.is_dir() {
            let child = work_dir(&dest.path().join(name))?;
            providers(&item.path(), &child, depth + 1)?;
        } else {
            let file = dir.open_file(&name).map_err(|_| Failure::IntegrityCheck)?;
            copy_asset(file, dest, &name, 32 << 20)?;
        }
    }
    Ok(())
}

// Materialize protected sources in both isolated -t and live -d homes. Never
// let a child share a cache, a provider write path or an mmap with the catalog.
fn provision(ctx: &Context, home: &ProtectedDirectory) -> Result<()> {
    let provider_dir = work_dir(&home.path().join("providers"))?;
    let source = ctx.assets.path().join("providers");
    if ctx.policy.allow_file_providers
        && source.try_exists().map_err(|_| Failure::IntegrityCheck)?
    {
        providers(&source, &provider_dir, 0)?;
    }
    let _rules = work_dir(&home.path().join("rules"))?;
    let _proxies = work_dir(&home.path().join("proxies"))?;
    let geo = [
        Asset::GeoIp,
        Asset::GeoSite,
        Asset::CountryMmdb,
        Asset::AsnMmdb,
    ];
    let mrs = ctx
        .policy
        .update_policy
        .catalog
        .iter()
        .map(crate::policy::Entry::asset)
        .filter(|a| matches!(a, Asset::Mrs { .. }));
    for asset in geo.iter().chain(mrs) {
        let leaf = filename(asset);
        let dest = if matches!(asset, Asset::Mrs { .. }) {
            &provider_dir
        } else {
            home
        };
        let target = dest.path().join(&leaf);
        let source = match ctx.assets.open_file(&leaf) {
            Ok(file) => file,
            Err(mihomo_platform::Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                if let Err(e) = fs::remove_file(target)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    return Err(Failure::Spawn);
                }
                continue;
            }
            Err(_) => return Err(Failure::IntegrityCheck),
        };
        copy_asset(source, dest, &leaf, byte_limit(asset))?;
    }
    Ok(())
}

pub(crate) enum Source {
    Inbox(ConfigName),
    Saved(Candidate),
}

pub(crate) async fn prepare(
    ctx: Arc<Context>,
    pin: Sha256Digest,
    source: Source,
    reuse: Option<Arc<ControllerInjection>>,
) -> Result<Prepared> {
    spawn_blocking(move || {
        let candidate = match source {
            Source::Saved(saved) => saved,
            Source::Inbox(name) => Candidate::read(&ctx, name)?,
        };
        let injection = match reuse {
            Some(active) => active,
            None => Arc::new(ControllerInjection::named_pipe().map_err(|_| Failure::Spawn)?),
        };
        let yaml = compile_for_service(
            &candidate.bytes,
            &injection,
            Policy {
                allow_file_providers: ctx.policy.allow_file_providers,
            },
        )
        .map_err(|_| Failure::InvalidConfig)?;
        let temp = tempfile::tempdir_in(ctx.runtime.path()).map_err(|_| Failure::Spawn)?;
        let check = ProtectedDirectory::pin(temp.path()).map_err(|_| Failure::IntegrityCheck)?;
        provision(&ctx, &check)?;
        write_atomic(&check.path().join(ACTIVE), yaml.as_bytes()).map_err(|_| Failure::Spawn)?;
        let test = launch(&ctx, &check, pin, true)?;
        let exit = test.child.wait(PREFLIGHT);
        if !matches!(exit, Ok(Some(0))) || test.job.wait_empty(STOP).is_err() {
            test.terminate()?;
            return Err(Failure::InvalidConfig);
        }
        Ok(Prepared {
            candidate,
            injection,
            yaml,
        })
    })
    .await
    .map_err(|_| Failure::Spawn)?
}

struct Process {
    job: JobObject,
    child: Arc<Child>,
}

impl Process {
    fn terminate(&self) -> Result<()> {
        let start = Instant::now();
        if self
            .job
            .active_processes()
            .map_err(|_| Failure::StopTimeout)?
            != 0
        {
            self.job.terminate(0).map_err(|_| Failure::StopTimeout)?;
        }
        self.child
            .wait(STOP)
            .map_err(|_| Failure::StopTimeout)?
            .ok_or(Failure::StopTimeout)?;
        self.job
            .wait_empty(STOP.saturating_sub(start.elapsed()))
            .map_err(|_| Failure::StopTimeout)
    }
}

pub(crate) struct Live {
    process: Arc<Process>,
    home: ProtectedDirectory,
    pub pid: NonZeroU32,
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
            let home = work_dir(&ctx.runtime.path().join("live"))?;
            provision(&ctx, &home)?;
            write_atomic(&home.path().join(ACTIVE), active.yaml.as_bytes())
                .map_err(|_| Failure::Spawn)?;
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
                client,
                active,
            })
        })
        .await
        .map_err(|_| Failure::Spawn)?
    }

    pub(crate) fn injection(&self) -> Arc<ControllerInjection> {
        self.active.injection.clone()
    }

    pub(crate) fn exited(&self) -> bool {
        !matches!(self.process.child.wait(Duration::ZERO), Ok(None))
    }

    pub(crate) async fn healthy(&self) -> bool {
        !self.exited() && matches!(timeout(READY, self.client.version()).await, Ok(Ok(_)))
    }

    pub(crate) async fn stop(&self) -> Result<()> {
        let process = self.process.clone();
        spawn_blocking(move || process.terminate())
            .await
            .map_err(|_| Failure::StopTimeout)?
    }

    pub(crate) async fn reload(&mut self, new: Prepared) -> Result<()> {
        let path = self.home.path().join(ACTIVE);
        write_atomic(&path, new.yaml.as_bytes()).map_err(|_| Failure::Spawn)?;
        if !matches!(
            timeout(READY, self.client.reload_config(&path)).await,
            Ok(Ok(()))
        ) || !self.healthy().await
        {
            // The caller always restarts from the saved bytes in this case,
            // even if the controller timed out halfway through the PUT.
            write_atomic(&path, self.active.yaml.as_bytes()).map_err(|_| Failure::HealthCheck)?;
            return Err(Failure::HealthCheck);
        }
        self.active = new;
        Ok(())
    }
}
