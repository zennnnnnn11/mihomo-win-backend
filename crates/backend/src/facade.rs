use crate::{
    BackendConfig, ConfigName, Error, ErrorCode, ExitIp, ProfileMetadata, ProfileMode, Result,
    RuntimeSettings, ServiceTransport, Settings, WinInetBackend,
    controller::DelayProbeOverride,
    lifecycle::{AppliedConfig, BackendState, CoreFailure, CoreState},
    monitor::Instance,
    rpc::{NamedPipe, Rpc},
    state::Data,
    windows::{AutostartStatus, ProxyOwnership, ServiceStatus, SystemProxyStatus},
};
use mihomo_config::{
    Overrides, ProfileRevision, ProfileStore, compile_profile_layered, digest, write_atomic,
};
use mihomo_contract::ipc::Request;
use mihomo_platform::{autostart::Autostart, monitor::SessionMonitor, paths, proxy::WinInet};
use mihomo_subscription::ReqwestTransport;
use std::{
    fs::File,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{sync::watch, task::JoinHandle};

fn retained_child(reason: CoreFailure) -> bool {
    match reason {
        CoreFailure::StopTimeout => true,
        CoreFailure::InvalidConfig
        | CoreFailure::IntegrityCheck
        | CoreFailure::Spawn
        | CoreFailure::HealthCheck
        | CoreFailure::CrashLoop => false,
    }
}

// Only a confirmed listener may become the system proxy endpoint.
fn listener(status: &ServiceStatus) -> Option<(&ConfigName, &AppliedConfig)> {
    match &status.core {
        Some(CoreState::Running {
            config, applied, ..
        }) => Some((config, applied)),
        None
        | Some(
            CoreState::Stopped
            | CoreState::Validating { .. }
            | CoreState::Starting { .. }
            | CoreState::Reloading { .. }
            | CoreState::Stopping { .. }
            | CoreState::Backoff { .. }
            | CoreState::Failed { .. },
        ) => None,
    }
}

impl Settings {
    pub(crate) fn profile_digest(
        &self,
        raw: &[u8],
        mode: ProfileMode,
        proxy_fragment: bool,
        profile: Option<&str>,
    ) -> Result<crate::update::Sha256Digest> {
        let candidate = compile_profile_layered(
            raw,
            mode,
            proxy_fragment,
            &self.runtime,
            Overrides {
                global: self.override_yaml.as_deref().map(str::as_bytes),
                profile: profile.map(str::as_bytes),
            },
        )?;
        Ok(digest(candidate.as_bytes()))
    }
}

/// A short-lived command hands off committed proxy ownership through the
/// journal. A monitored GUI session restores on shutdown and on drop.
pub struct Backend<B: WinInetBackend + Clone = WinInet> {
    pub(crate) data: Arc<Data<B>>,
    pub(crate) rpc: Arc<Rpc>,
    pub(crate) state: watch::Sender<BackendState>,
    pub(crate) cancel: watch::Sender<()>,
    pub(crate) refresh: watch::Sender<()>,
    pub(crate) monitor: Option<JoinHandle<Result<()>>>,
    pub(crate) registration: Option<SessionMonitor>,
    pub(crate) session_end: Arc<std::sync::Once>,
    instance: Option<Instance>,
}

impl Backend {
    /// Open the Windows adapters and reconcile any orphaned proxy journal.
    /// # Errors
    /// Rejects duplicate instances, invalid storage and unsuccessful proxy recovery.
    pub async fn open(config: BackendConfig) -> Result<Self> {
        let pipe = NamedPipe {
            service: config.service_name.clone(),
            name: config.pipe_name.clone(),
        };
        let data = Data {
            profiles: ProfileStore::open(&config.data_dir)?,
            subscription_client: Mutex::new(Arc::new(ReqwestTransport)),
            config,
            inet: WinInet,
            shutting_down: AtomicBool::new(false),
            publish: |dir, name, data| Ok(paths::publish_inbox(dir, name, data)?),
            verify_listener: |port| {
                std::net::TcpStream::connect_timeout(
                    &([127, 0, 0, 1], port.get()).into(),
                    Duration::from_millis(500),
                )
                .map_err(|_| Error::NoListener)?;
                Ok(())
            },
        };
        Self::initialize(data, pipe).await
    }
}

impl<B: WinInetBackend + Clone + Send + Sync + 'static> Backend<B> {
    /// Use injected I/O and a private local inbox for simulations and tests.
    /// # Errors
    /// Propagates the same storage and recovery errors as [`Backend::open`].
    pub async fn with_adapters(
        config: BackendConfig,
        transport: impl ServiceTransport,
        inet: B,
    ) -> Result<Self> {
        let data = Data {
            profiles: ProfileStore::open(&config.data_dir)?,
            subscription_client: Mutex::new(Arc::new(ReqwestTransport)),
            config,
            inet,
            shutting_down: AtomicBool::new(false),
            publish: |dir, name, data| Ok(write_atomic(&dir.join(name), data)?),
            verify_listener: |_| Ok(()),
        };
        Self::initialize(data, transport).await
    }

    async fn initialize(data: Data<B>, transport: impl ServiceTransport) -> Result<Self> {
        let instance = data
            .config
            .single_instance_name
            .clone()
            .map(Instance::acquire)
            .transpose()?;
        let client = Self {
            data: Arc::new(data),
            rpc: Arc::new(Rpc::new(transport)),
            state: watch::channel(BackendState::Offline).0,
            cancel: watch::channel(()).0,
            refresh: watch::channel(()).0,
            monitor: None,
            registration: None,
            session_end: Arc::default(),
            instance,
        };
        let recover = match client.data.ownership()? {
            ProxyOwnership::Unowned => false,
            ProxyOwnership::Owned => !matches!(
                tokio::time::timeout(mihomo_contract::ipc::FRAME_TIMEOUT, client.service_status()).await,
                Ok(Ok(status)) if listener(&status).is_some()
            ),
            ProxyOwnership::Pending
            | ProxyOwnership::RestorePending
            | ProxyOwnership::ExternallyChanged => true,
        };
        if recover {
            tracing::warn!("recovering proxy without a confirmed running core");
            client.data.restore(false)?;
        }
        // Recover profile edits on library and preferences access. A locked
        // subscription index must never prevent stopping the core.
        Ok(client)
    }

    #[must_use]
    pub fn backend_state(&self) -> watch::Receiver<BackendState> {
        self.state.subscribe()
    }

    /// # Errors
    /// Returns profile index errors.
    pub fn list_profiles(&self) -> Result<Vec<ProfileMetadata>> {
        Ok(self.data.profiles.list()?)
    }

    /// Read the current optimistic edit tokens without exposing override text.
    /// # Errors
    /// Propagates recovery and profile index errors.
    pub fn list_profile_revisions(&self) -> Result<Vec<ProfileRevision>> {
        self.data.recover_profile_change()?;
        Ok(self.data.profiles.list_profile_revisions()?)
    }

    /// Read the editor draft and the exact revision it belongs to.
    /// # Errors
    /// Returns recovery, missing profile and index errors.
    pub fn profile_override(&self, name: &ConfigName) -> Result<(ProfileRevision, Option<String>)> {
        self.data.recover_profile_change()?;
        Ok(self.data.profiles.profile_override(name)?)
    }

    /// Save a validated layer and apply it only to the confirmed running target.
    /// # Errors
    /// Stale edits fail before writing. A reload error leaves the new layer saved.
    pub async fn set_profile_override(
        &self,
        name: &ConfigName,
        yaml: Option<&str>,
        expected: Option<&ProfileRevision>,
    ) -> Result<ProfileRevision> {
        let lease = self.data.lease()?;
        let (revision, candidate) = {
            let _writer = self.data.subscription_lock()?;
            let settings = self.data.settings()?;
            self.data
                .profiles
                .set_profile_override(
                    name,
                    yaml,
                    expected,
                    &settings.runtime,
                    settings.override_yaml.as_deref().map(str::as_bytes),
                )
                .map_err(|error| match error {
                    crate::ConfigError::StaleRevision => Error::StaleProfile,
                    other => Error::Config(other),
                })?
        };
        self.session()
            .reload_current(name, lease, Some(candidate))
            .await
            .map_err(|e| Error::ProfileReload(Box::new(e)))?;
        Ok(revision)
    }

    /// # Errors
    /// Rejects malformed or oversized YAML and failed writes.
    pub fn import_profile(
        &self,
        name: &ConfigName,
        display: &str,
        bytes: &[u8],
    ) -> Result<ProfileMetadata> {
        self.import_profile_with_mode(name, display, bytes, ProfileMode::Preserve)
    }

    /// # Errors
    /// Rejects malformed input, unusable node lists and storage failures.
    pub fn import_profile_with_mode(
        &self,
        name: &ConfigName,
        display: &str,
        bytes: &[u8],
        mode: ProfileMode,
    ) -> Result<ProfileMetadata> {
        self.data
            .subscriptions()?
            .import_local(name, display, bytes, mode)
    }

    /// Create a local profile from pasted links without downloading or activating it.
    /// # Errors
    /// Rejects invalid links, unusable nodes, occupied identifiers and storage failures.
    pub fn import_share_links(
        &self,
        name: &ConfigName,
        display_name: Option<&str>,
        bytes: &[u8],
    ) -> Result<ProfileMetadata> {
        let links = mihomo_subscription::decode_share_links(bytes, &self.settings()?.runtime)?;
        let display = links.display_name(display_name, name)?;
        self.data.subscriptions()?.create_local(
            name,
            &display,
            &links.yaml,
            ProfileMode::ExtractNodes,
        )
    }

    /// # Errors
    /// Rejects missing, corrupt or unreadable profiles.
    pub fn read_profile(&self, name: &ConfigName) -> Result<Vec<u8>> {
        Ok(self.data.profiles.read_raw(name)?)
    }

    /// # Errors
    /// Rejects missing profiles and failed index commits.
    pub fn rename_profile(&self, name: &ConfigName, display: &str) -> Result<ProfileMetadata> {
        let _lock = self.data.subscription_lock()?;
        Ok(self.data.profiles.update_display_name(name, display)?)
    }

    /// Compute a preview for the exact revision shown by the caller.
    /// # Errors
    /// A concurrent edit invalidates the preview until the next library read.
    pub fn preview_digest(
        &self,
        profile: &ProfileMetadata,
        settings: &Settings,
    ) -> Result<crate::update::Sha256Digest> {
        let (meta, raw, local) = self.data.profiles.read_layered(&profile.config)?;
        if meta != *profile {
            return Err(Error::StaleProfile);
        }
        settings.profile_digest(&raw, meta.mode, meta.proxy_fragment, local.as_deref())
    }

    /// Validate the proposed base before committing metadata. A failed live
    /// reload leaves the selected mode saved, as for subscription refreshes.
    /// # Errors
    /// Reports compilation, concurrent activation, storage or reload failures.
    pub async fn set_profile_mode(
        &self,
        name: &ConfigName,
        mode: ProfileMode,
    ) -> Result<ProfileMetadata> {
        self.edit_profile(name, None, Some(mode), None).await
    }

    /// Validate the complete edit before publishing metadata and subscription
    /// options together. Only a requested recipe change considers a live reload.
    /// # Errors
    /// Returns validation and storage errors, or a saved edit with a failed reload.
    pub async fn edit_profile(
        &self,
        name: &ConfigName,
        display: Option<&str>,
        mode: Option<ProfileMode>,
        patch: Option<crate::SubscriptionOptionsPatch>,
    ) -> Result<ProfileMetadata> {
        let activation = mode
            .map(|m| self.data.lease().map(|lease| (m, lease)))
            .transpose()?;
        let store = self.data.subscriptions()?;
        let (meta, reload) = if let Some((mode, lease)) = activation {
            let (meta, raw, local) = self.data.profiles.read_layered(name)?;
            let digest = self.data.settings()?.profile_digest(
                &raw,
                mode,
                meta.proxy_fragment,
                local.as_deref(),
            )?;
            (meta, Some((lease, digest)))
        } else {
            let meta = self
                .data
                .profiles
                .metadata(name)?
                .ok_or(crate::ConfigError::NotFound)?;
            (meta, None)
        };
        let updated = store.edit(meta, display, mode, patch)?;
        if let Some((lease, digest)) = reload {
            self.session()
                .reload_current(name, lease, Some(digest))
                .await
                .map_err(|e| Error::ProfileReload(Box::new(e)))?;
        }
        Ok(updated)
    }

    /// # Errors
    /// Refuses to remove the running profile and propagates storage errors.
    pub async fn delete_profile(&self, name: &ConfigName) -> Result<()> {
        let _lease = self.data.lease()?;
        // A start or reload can commit even when its reply is lost. Only
        // the service can tell us which profile is safe to remove.
        let reserved = match self.service_status().await?.core {
            Some(CoreState::Stopped) => false,
            Some(CoreState::Failed { reason }) => retained_child(reason),
            Some(CoreState::Running { config, .. }) => &config == name,
            None
            | Some(
                CoreState::Starting { .. }
                | CoreState::Validating { .. }
                | CoreState::Reloading { .. }
                | CoreState::Stopping { .. }
                | CoreState::Backoff { .. },
            ) => true,
        };
        if reserved {
            return Err(Error::Busy);
        }
        self.data.delete_with_subscription(name)
    }

    /// # Errors
    /// Returns state file read or decoding errors.
    pub fn settings(&self) -> Result<Settings> {
        self.data.recover_profile_change()?;
        self.data.settings()
    }

    /// Edit preferences without changing live listeners. Reload to commit them.
    /// # Errors
    /// Propagates validation, locking and atomic write errors.
    pub fn update_settings(
        &self,
        edit: impl FnOnce(&mut RuntimeSettings, &mut String),
    ) -> Result<Settings> {
        self.update_settings_with_probe(|runtime, bypass, _| edit(runtime, bypass))
    }

    /// Commit listener preferences and probe overrides in one transaction.
    /// Only the next delay measurement observes a changed probe.
    /// # Errors
    /// Propagates validation, locking and atomic write errors.
    pub fn update_settings_with_probe(
        &self,
        edit: impl FnOnce(&mut RuntimeSettings, &mut String, &mut DelayProbeOverride),
    ) -> Result<Settings> {
        let _writer = self.data.subscription_lock()?;
        self.data.edit(|s| {
            edit(
                &mut s.runtime,
                &mut s.system_proxy_bypass,
                &mut s.delay_probe,
            );
            Ok(())
        })
    }

    /// # Errors
    /// Rejects invalid overrides before replacing the persisted layer.
    pub fn set_override_yaml(&self, yaml: Option<String>) -> Result<()> {
        // Serialize with activations, profile edits and runtime preferences,
        // keeping compilation outside the emergency proxy journal lock.
        let _lease = self.data.lease()?;
        let _writer = self.data.subscription_lock()?;
        let s = self.data.settings()?;
        let patch = yaml.as_deref().map(str::as_bytes);
        let preview = match &s.active_profile {
            Some(name) => self.data.profiles.compile(name, &s.runtime, patch)?,
            None => mihomo_config::compile(b"{}", &s.runtime, patch)?,
        };
        mihomo_config::compiler::mixed_port(&preview)?;
        self.data.edit(|s| {
            s.override_yaml = yaml;
            Ok(())
        })?;
        Ok(())
    }

    /// # Errors
    /// Returns profile, settings and compiler errors without writing to the inbox.
    pub fn compile_preview(&self, name: &ConfigName) -> Result<String> {
        self.data.compile(name)
    }

    /// # Errors
    /// Reports authentication, framing or service failures.
    pub async fn service_status(&self) -> Result<ServiceStatus> {
        self.session().lifecycle_request(Request::Status).await
    }

    /// Query the current exit through the running core's confirmed mixed listener.
    /// Dropping the future cancels all outstanding probes.
    ///
    /// # Errors
    /// Reports service failures, an unavailable or transitioning core, proxy
    /// failures, exhausted providers or expiry of the six-second lookup budget.
    pub async fn check_current_exit(&self) -> Result<ExitIp> {
        let start = tokio::time::Instant::now();
        let lookup = async {
            let port = match self.service_status().await?.core {
                Some(CoreState::Running { applied, .. }) => applied.runtime.mixed_port,
                Some(CoreState::Stopped | CoreState::Failed { .. } | CoreState::Backoff { .. }) => {
                    return Err(Error::CoreStopped);
                }
                Some(
                    CoreState::Validating { .. }
                    | CoreState::Starting { .. }
                    | CoreState::Reloading { .. }
                    | CoreState::Stopping { .. },
                ) => return Err(Error::Busy),
                None => return Err(Error::Disconnected),
            };
            crate::exit::lookup(port, start).await
        };
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(start + crate::exit::TIMEOUT) => Err(Error::ExitTimeout),
            result = lookup => result,
        }
    }

    pub(crate) fn session(&self) -> Session<B> {
        Session {
            data: self.data.clone(),
            rpc: self.rpc.clone(),
            direct: self.monitor.is_none().then(|| self.state.clone()),
        }
    }
}

// A background refresh can share activation and cancellation handling without
// owning the GUI's registrations or running Backend::drop.
#[derive(Clone)]
pub(crate) struct Session<B> {
    pub(crate) data: Arc<Data<B>>,
    rpc: Arc<Rpc>,
    direct: Option<watch::Sender<BackendState>>,
}

impl<B: WinInetBackend + Clone + Send + Sync + 'static> Session<B> {
    pub(crate) fn monitored(mut self) -> Self {
        self.direct = None;
        self
    }

    async fn lifecycle_request(&self, request: Request) -> Result<ServiceStatus> {
        let direct = self
            .direct
            .as_ref()
            .filter(|_| !self.data.shutting_down.load(Ordering::Acquire));
        if let Some(state) = direct
            && *state.borrow() == BackendState::Offline
        {
            state.send_replace(BackendState::Connecting);
        }
        let result = self.rpc.status(request).await;
        if let Some(state) = direct {
            state.send_replace(match &result {
                Ok(status) => match &status.core {
                    Some(CoreState::Running { .. } | CoreState::Reloading { .. }) => {
                        BackendState::Ready
                    }
                    Some(CoreState::Failed { .. }) => BackendState::Failed,
                    Some(CoreState::Backoff { .. }) => BackendState::Recovering,
                    Some(CoreState::Starting { .. } | CoreState::Validating { .. }) => {
                        BackendState::Connecting
                    }
                    None | Some(CoreState::Stopped | CoreState::Stopping { .. }) => {
                        BackendState::Offline
                    }
                },
                Err(Error::Service(_)) => BackendState::Failed,
                Err(_) => BackendState::Offline,
            });
        }
        result
    }

    async fn stage(
        &self,
        name: &ConfigName,
        lease: File,
    ) -> Result<(File, crate::update::Sha256Digest)> {
        let data = self.data.clone();
        let name = name.clone();
        // A cancelled spawn_blocking still runs. Hold the lease in the worker
        // so it cannot publish over the next transaction after cancellation.
        tokio::task::spawn_blocking(move || {
            let candidate = data.compile(&name)?;
            let digest = digest(candidate.as_bytes());
            (data.publish)(&data.config.inbox_dir, &name, candidate.as_bytes())?;
            Ok((lease, digest))
        })
        .await?
    }

    async fn activate(
        &self,
        name: &ConfigName,
        request: Request,
        lease: File,
    ) -> Result<ServiceStatus> {
        let (_lease, digest) = self.stage(name, lease).await?;
        let mut fallback = PendingActivation(Some(&self.data));
        let result = self.lifecycle_request(request).await;
        fallback.0 = None;
        let status = match result {
            Ok(status) => status,
            Err(
                e @ Error::Service(
                    ErrorCode::InvalidConfig | ErrorCode::InvalidState | ErrorCode::Busy,
                ),
            ) => return Err(e),
            Err(e) => {
                self.data.restore(false)?;
                return Err(e);
            }
        };
        let commit = listener(&status)
            .filter(|(config, applied)| *config == name && applied.digest == digest)
            .ok_or(Error::NoListener)
            .and_then(|(config, applied)| {
                self.data.apply(config, applied.runtime.mixed_port, false)
            });
        if let Err(e) = commit {
            self.data.restore(false)?;
            return Err(e);
        }
        Ok(status)
    }

    async fn reload_profile(&self, name: &ConfigName, lease: File) -> Result<ServiceStatus> {
        self.activate(
            name,
            Request::Reload {
                config: name.clone(),
            },
            lease,
        )
        .await
    }

    // Only a confirmed stop is a safe reason to defer changes to next start.
    async fn running_profile(&self) -> Result<Option<(ConfigName, AppliedConfig)>> {
        match self.lifecycle_request(Request::Status).await?.core {
            Some(CoreState::Running {
                config, applied, ..
            }) => Ok(Some((config, applied))),
            Some(CoreState::Stopped) => Ok(None),
            Some(CoreState::Failed { .. }) => Err(Error::CoreFailed),
            Some(
                CoreState::Starting { .. }
                | CoreState::Validating { .. }
                | CoreState::Stopping { .. }
                | CoreState::Reloading { .. }
                | CoreState::Backoff { .. },
            ) => Err(Error::Busy),
            None => Err(Error::Disconnected),
        }
    }

    pub(crate) async fn reload_if_active(&self, name: &ConfigName) -> Result<bool> {
        // Exclude switches between the status check and staging. The download
        // and both storage commits have already completed.
        self.reload_current(name, self.data.lease()?, None).await
    }

    async fn reload_current(
        &self,
        name: &ConfigName,
        lease: File,
        skip_applied: Option<crate::update::Sha256Digest>,
    ) -> Result<bool> {
        // A lost reply may leave the local selection stale or empty. Inspect
        // the service under the same lease used for staging and activation.
        let (config, applied) = match self.running_profile().await {
            Ok(Some(profile)) => profile,
            Ok(None) => return Ok(false),
            // A standalone profile library is usable without an installed pipe.
            Err(Error::Platform(ref e))
                if mihomo_platform::pipe::not_ready(e)
                    && self.data.settings()?.active_profile.as_ref() != Some(name) =>
            {
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        if config != *name || skip_applied == Some(applied.digest) {
            return Ok(false);
        }
        self.reload_profile(name, lease).await?;
        Ok(true)
    }
}

impl<B: WinInetBackend + Clone + Send + Sync + 'static> Backend<B> {
    /// # Errors
    /// Returns compilation, publication or isolated service preflight errors.
    pub async fn validate_profile(&self, name: &ConfigName) -> Result<()> {
        let (_lease, _) = self.session().stage(name, self.data.lease()?).await?;
        self.rpc
            .call(Request::Validate {
                config: name.clone(),
            })
            .await?;
        Ok(())
    }

    /// Switch a running core or start the selected profile, superseding automatic retries.
    /// # Errors
    /// Refuses transitions and unconfirmed stops. Propagates activation failures.
    pub async fn activate_profile(&self, name: &ConfigName) -> Result<ServiceStatus> {
        let lease = self.data.lease()?;
        let session = self.session();
        let config = name.clone();
        let request = match session.lifecycle_request(Request::Status).await?.core {
            Some(CoreState::Running { .. }) => Request::Reload { config },
            Some(CoreState::Failed { reason }) if retained_child(reason) => {
                return Err(Error::CoreFailed);
            }
            Some(CoreState::Stopped | CoreState::Backoff { .. } | CoreState::Failed { .. }) => {
                Request::Start { config }
            }
            Some(
                CoreState::Validating { .. }
                | CoreState::Starting { .. }
                | CoreState::Reloading { .. }
                | CoreState::Stopping { .. },
            ) => return Err(Error::Busy),
            None => return Err(Error::Disconnected),
        };
        session.activate(name, request, lease).await
    }

    /// # Errors
    /// Propagates staging, service, state commit and proxy failures.
    pub async fn start_profile(&self, name: &ConfigName) -> Result<ServiceStatus> {
        self.session()
            .activate(
                name,
                Request::Start {
                    config: name.clone(),
                },
                self.data.lease()?,
            )
            .await
    }

    /// # Errors
    /// Propagates staging, reload and live proxy replacement failures.
    pub async fn reload_profile(&self, name: &ConfigName) -> Result<ServiceStatus> {
        self.session()
            .reload_profile(name, self.data.lease()?)
            .await
    }

    /// Returns false only for a confirmed stop.
    /// # Errors
    /// Reports failures to check the service or a core which is not in a stable state.
    pub async fn core_running(&self) -> Result<bool> {
        Ok(self.session().running_profile().await?.is_some())
    }

    /// Apply now or save for the next start. Returns false for a confirmed stop.
    /// # Errors
    /// Reports unknown service state, concurrent activation, controller or storage errors.
    pub async fn set_routing_preference(&self, mode: crate::config::RoutingMode) -> Result<bool> {
        // Keep another client from starting between Status and the saved edit.
        let lease = self.data.lease()?;
        if !self.core_running().await? {
            self.update_settings(|r, _| r.mode = mode)?;
            return Ok(false);
        }
        self.change_live_mode(mode, lease).await?;
        Ok(true)
    }

    /// Reload the service's current selection. A stopped core needs no reload.
    /// # Errors
    /// Reports uncertain state, concurrent lifecycle operations and activation failures.
    pub async fn reload_if_running(&self) -> Result<Option<ServiceStatus>> {
        let lease = self.data.lease()?;
        let session = self.session();
        let Some((config, _)) = session.running_profile().await? else {
            return Ok(None);
        };
        session.reload_profile(&config, lease).await.map(Some)
    }

    /// # Errors
    /// Requires a running profile and a successful reload.
    pub async fn reload_active(&self) -> Result<ServiceStatus> {
        self.reload_if_running().await?.ok_or(Error::CoreStopped)
    }

    /// # Errors
    /// Propagates restoration, restart and reapplication failures.
    pub async fn restart_core(&self) -> Result<ServiceStatus> {
        let _lease = self.data.lease()?;
        self.data.restore(false)?;
        let status = self.session().lifecycle_request(Request::Restart).await?;
        if let Some((config, applied)) = listener(&status) {
            self.data.apply(config, applied.runtime.mixed_port, false)?;
        }
        Ok(status)
    }

    /// # Errors
    /// Does not stop the core if restoring the owned proxy fails.
    pub async fn stop_core(&self) -> Result<ServiceStatus> {
        let _lease = self.data.lease()?;
        self.data.restore(false)?;
        self.session().lifecycle_request(Request::Stop).await
    }

    /// # Errors
    /// Returns journal and `WinINet` snapshot errors.
    pub fn system_proxy_status(&self) -> Result<SystemProxyStatus> {
        self.data.status()
    }

    /// # Errors
    /// Requires the confirmed running profile and a verified `WinINet` commit.
    pub async fn enable_system_proxy(&self) -> Result<SystemProxyStatus> {
        let _lease = self.data.lease()?;
        let result = self.service_status().await.and_then(|status| {
            let (config, applied) = listener(&status).ok_or(Error::NoListener)?;
            self.data.apply(config, applied.runtime.mixed_port, true)
        });
        if let Err(e) = result {
            self.data.restore(false)?;
            return Err(e);
        }
        self.data.status()
    }

    /// # Errors
    /// Returns restore, preference and read-back errors.
    pub fn disable_system_proxy(&self) -> Result<ProxyOwnership> {
        self.data.restore(true)
    }

    /// # Errors
    /// Leaves failed restorations journaled for a later attempt.
    pub fn recover_system_proxy(&self) -> Result<ProxyOwnership> {
        self.data.restore(false)
    }

    fn autostart(&self) -> Result<Autostart> {
        let c = &self.data.config;
        Ok(Autostart::with_args(
            &c.autostart_name,
            &c.autostart_exe,
            &["--silent"],
        )?)
    }

    /// # Errors
    /// Returns invalid command and registry query failures.
    pub fn autostart_status(&self) -> Result<AutostartStatus> {
        Ok(self.autostart()?.query()?)
    }

    /// # Errors
    /// Rejects conflicting entries or failed registry commits.
    pub fn set_autostart(&self, enabled: bool) -> Result<AutostartStatus> {
        let entry = self.autostart()?;
        Ok(if enabled {
            entry.enable()?
        } else {
            entry.disable()?
        })
    }

    /// Cancel listeners and drain tasks before restoring the proxy and optionally stopping.
    /// # Errors
    /// Reports failed restoration, monitor errors and stop failures.
    pub async fn shutdown(mut self, stop_core: bool) -> Result<()> {
        self.data.shutting_down.store(true, Ordering::Release);
        self.cancel.send_replace(());
        let monitor = match self.monitor.take() {
            Some(task) => task
                .await
                .map_err(Error::from)
                .and_then(std::convert::identity),
            None => Ok(()),
        };
        self.cancel.closed().await;
        self.state.send_replace(BackendState::ShuttingDown);
        if stop_core {
            self.stop_core().await?;
        } else {
            self.data.restore(false)?;
        }
        self.registration.take();
        self.instance.take();
        monitor
    }
}

impl<B: WinInetBackend + Clone> Drop for Backend<B> {
    fn drop(&mut self) {
        self.data.shutting_down.store(true, Ordering::Release);
        self.cancel.send_replace(());
        if let Some(task) = &self.monitor {
            task.abort();
        }
        if (self.monitor.is_some() || self.registration.is_some() || self.instance.is_some())
            && let Err(e) = self.data.restore(false)
        {
            tracing::error!(error=%e, "proxy recovery required on next startup");
        }
    }
}

// A cancelled activation can still commit on the service. Do not leave the
// previous mixed port in WinINet while the outcome is unknown.
struct PendingActivation<'a, B: WinInetBackend + Clone>(Option<&'a Data<B>>);

impl<B: WinInetBackend + Clone> Drop for PendingActivation<'_, B> {
    fn drop(&mut self) {
        if let Some(data) = self.0
            && let Err(e) = data.restore(false)
        {
            tracing::error!(error=%e, "cancelled activation needs proxy recovery");
        }
    }
}
