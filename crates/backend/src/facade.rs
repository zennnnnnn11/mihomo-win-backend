use crate::{
    BackendConfig, ConfigName, Error, ErrorCode, ProfileMetadata, ProfileMode, Result,
    RuntimeSettings, ServiceTransport, Settings, WinInetBackend,
    controller::DelayProbeOverride,
    lifecycle::{BackendState, CoreState},
    monitor::Instance,
    rpc::{NamedPipe, Rpc},
    state::Data,
    windows::{AutostartStatus, ProxyOwnership, ServiceStatus, SystemProxyStatus},
};
use mihomo_config::{ProfileStore, compiler::mixed_port, write_atomic};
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
        let ownership = client.data.ownership()?;
        if ownership != ProxyOwnership::Unowned {
            let running = ownership == ProxyOwnership::Owned
                && matches!(
                    tokio::time::timeout(
                        mihomo_contract::ipc::FRAME_TIMEOUT,
                        client.service_status()
                    )
                    .await,
                    Ok(Ok(ServiceStatus {
                        core: Some(CoreState::Running { .. }),
                        ..
                    }))
                );
            if !running {
                tracing::warn!("recovering proxy without a confirmed running core");
                client.data.restore(false)?;
            }
        }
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
        let _lock = self.data.subscription_lock()?;
        Ok(self
            .data
            .profiles
            .import_with_mode(name, display, bytes, mode, false)?)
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

    /// Validate the proposed base before committing metadata. A failed live
    /// reload leaves the selected mode saved, as for subscription refreshes.
    /// # Errors
    /// Reports compilation, concurrent activation, storage or reload failures.
    pub async fn set_profile_mode(
        &self,
        name: &ConfigName,
        mode: ProfileMode,
    ) -> Result<ProfileMetadata> {
        let lease = self.data.lease()?;
        let updated = {
            let _lock = self.data.subscription_lock()?;
            let (meta, raw) = self.data.profiles.read(name)?;
            if meta.mode == mode {
                return Ok(meta);
            }
            let s = self.settings()?;
            mihomo_config::compile_profile(
                &raw,
                mode,
                meta.proxy_fragment,
                &s.runtime,
                s.override_yaml.as_deref().map(str::as_bytes),
            )?;
            self.data.profiles.update_mode(name, mode)?
        };
        self.session()
            .reload_current(name, lease)
            .await
            .map_err(|e| Error::ProfileReload(Box::new(e)))?;
        Ok(updated)
    }

    /// # Errors
    /// Refuses to remove the running profile and propagates storage errors.
    pub async fn delete_profile(&self, name: &ConfigName) -> Result<()> {
        let _lease = self.data.lease()?;
        if self.settings()?.active_profile.as_ref() == Some(name) {
            if self.service_status().await?.core != Some(CoreState::Stopped) {
                return Err(Error::Busy);
            }
            self.data.edit(|s| {
                s.active_profile = None;
                s.active_port = None;
                Ok(())
            })?;
        }
        self.data.delete_with_subscription(name)
    }

    /// # Errors
    /// Returns state file read or decoding errors.
    pub fn settings(&self) -> Result<Settings> {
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
        // Keep potentially expensive regex and merge checks outside the
        // journal lock. Staging always recompiles the latest settings.
        if let Some(text) = &yaml {
            let s = self.settings()?;
            let patch = Some(text.as_bytes());
            let preview = match &s.active_profile {
                Some(name) => self.data.profiles.compile(name, &s.runtime, patch)?,
                None => mihomo_config::compile(b"{}", &s.runtime, patch)?,
            };
            mixed_port(&preview)?;
        }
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
                    _ => BackendState::Offline,
                },
                Err(Error::Service(_)) => BackendState::Failed,
                Err(_) => BackendState::Offline,
            });
        }
        result
    }

    async fn stage(&self, name: &ConfigName, lease: File) -> Result<(File, std::num::NonZeroU16)> {
        let data = self.data.clone();
        let name = name.clone();
        // A cancelled spawn_blocking still runs. Hold the lease in the worker
        // so it cannot publish over the next transaction after cancellation.
        tokio::task::spawn_blocking(move || {
            let candidate = data.compile(&name)?;
            let port = mixed_port(&candidate)?;
            (data.publish)(&data.config.inbox_dir, &name, candidate.as_bytes())?;
            Ok((lease, port))
        })
        .await?
    }

    async fn activate(
        &self,
        name: &ConfigName,
        request: Request,
        lease: File,
    ) -> Result<ServiceStatus> {
        let (_lease, port) = self.stage(name, lease).await?;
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
        if !matches!(&status.core, Some(CoreState::Running {config,..}) if config == name) {
            self.data.restore(false)?;
            return Err(Error::NoListener);
        }
        let commit = self
            .data
            .edit(|s| {
                s.active_profile = Some(name.clone());
                s.active_port = Some(port);
                Ok(())
            })
            .and_then(|_| self.data.apply(name, false));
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

    pub(crate) async fn reload_if_active(&self, name: &ConfigName) -> Result<bool> {
        if self.data.settings()?.active_profile.as_ref() != Some(name) {
            return Ok(false);
        }
        // Exclude switches between the status check and staging. The download
        // and both storage commits have already completed.
        self.reload_current(name, self.data.lease()?).await
    }

    async fn reload_current(&self, name: &ConfigName, lease: File) -> Result<bool> {
        if self.data.settings()?.active_profile.as_ref() != Some(name)
            || !matches!(self.lifecycle_request(Request::Status).await?.core,
                Some(CoreState::Running { config, .. }) if config == *name)
        {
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

    /// # Errors
    /// Requires a previously activated profile and a successful reload.
    pub async fn reload_active(&self) -> Result<ServiceStatus> {
        self.reload_profile(&self.settings()?.active_profile.ok_or(Error::NoProfile)?)
            .await
    }

    /// # Errors
    /// Propagates restoration, restart and reapplication failures.
    pub async fn restart_core(&self) -> Result<ServiceStatus> {
        let _lease = self.data.lease()?;
        self.data.restore(false)?;
        let status = self.session().lifecycle_request(Request::Restart).await?;
        if let Some(CoreState::Running { config, .. }) = &status.core {
            self.data.apply(config, false)?;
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
        let result = match self.service_status().await {
            Ok(ServiceStatus {
                core: Some(CoreState::Running { config, .. }),
                ..
            }) => self.data.apply(&config, true),
            Ok(_) => Err(Error::NoListener),
            Err(e) => Err(e),
        };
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
