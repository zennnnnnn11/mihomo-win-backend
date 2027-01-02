use crate::config::{FindProcessMode, LogLevel, RoutingMode, SnifferSettings, TunSettings};
use crate::controller::DelayProbeOverride;
use crate::subscriptions::SubscriptionClient;
use crate::{
    ConfigName, Error, MAX_CONFIG_BYTES, Result, RuntimeSettings, WinInetBackend,
    windows::{ProxyOwnership, ProxySettings, SystemProxyStatus},
};
use mihomo_config::{ProfileStore, write_atomic};
use mihomo_platform::{
    paths, pipe,
    proxy::{SystemProxyManager, bypass_for_write, normalize_bypass},
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    fs::{self, File},
    io::{self, Read},
    net::Ipv4Addr,
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct BackendConfig {
    pub service_name: String,
    pub pipe_name: String,
    pub data_dir: PathBuf,
    pub inbox_dir: PathBuf,
    pub autostart_name: String,
    pub autostart_exe: PathBuf,
    pub single_instance_name: Option<String>,
}

impl BackendConfig {
    /// Installed or portable user data and an administrator-provisioned inbox.
    /// # Errors
    /// Propagates Known Folder and executable lookup errors.
    pub fn discover() -> Result<Self> {
        Ok(Self {
            service_name: "MihomoWinService".into(),
            pipe_name: pipe::SERVICE_PIPE.into(),
            data_dir: paths::user_data()?,
            inbox_dir: paths::program_data()?.join("Mihomo").join("inbox"),
            autostart_name: "Mihomo".into(),
            autostart_exe: std::env::current_exe()?,
            single_instance_name: None,
        })
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub runtime: RuntimeSettings,
    #[serde(default, skip_serializing_if = "DelayProbeOverride::is_empty")]
    pub delay_probe: DelayProbeOverride,
    pub active_profile: Option<ConfigName>,
    /// Last confirmed listener, independent of edits awaiting reload.
    #[serde(default)]
    pub active_port: Option<NonZeroU16>,
    pub override_yaml: Option<String>,
    pub system_proxy_enabled: bool,
    /// An outside edit discovered during shutdown blocks automatic takeover
    /// until the user explicitly enables the proxy again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub system_proxy_overridden: bool,
    /// Semicolon-separated exceptions, in the form used for the next native write.
    pub system_proxy_bypass: String,
}

impl Settings {
    fn normalize(&mut self) -> Result<()> {
        if self.delay_probe.url.as_deref() == Some("") {
            self.delay_probe.url = None;
        }
        if !self.delay_probe.is_valid() {
            return Err(Error::InvalidProbe);
        }
        if let Cow::Owned(value) =
            normalize_bypass(&self.system_proxy_bypass).map_err(|_| Error::InvalidBypass)?
        {
            self.system_proxy_bypass = value;
        }
        Ok(())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            runtime: RuntimeSettings {
                mixed_port: NonZeroU16::new(7890).unwrap_or(NonZeroU16::MIN),
                primary_dns: Ipv4Addr::new(1, 1, 1, 1).into(),
                additional_dns: Vec::new(),
                mode: RoutingMode::Rule,
                log_level: LogLevel::Info,
                find_process_mode: FindProcessMode::Strict,
                allow_lan: false,
                ipv6: false,
                tun: TunSettings::default(),
                sniffer: SnifferSettings::default(),
            },
            delay_probe: DelayProbeOverride::default(),
            active_profile: None,
            active_port: None,
            override_yaml: None,
            system_proxy_enabled: false,
            system_proxy_overridden: false,
            system_proxy_bypass: concat!(
                "localhost;127.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;",
                "172.20.*;172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;",
                "172.27.*;172.28.*;172.29.*;172.30.*;172.31.*;192.168.*;*.local;<local>"
            )
            .into(),
        }
    }
}

pub(crate) struct Data<B> {
    pub(crate) config: BackendConfig,
    pub(crate) profiles: ProfileStore,
    pub(crate) subscription_client: Mutex<Arc<dyn SubscriptionClient>>,
    pub(crate) inet: B,
    pub(crate) publish: fn(&Path, &ConfigName, &[u8]) -> Result<()>,
    pub(crate) verify_listener: fn(NonZeroU16) -> Result<()>,
    pub(crate) shutting_down: AtomicBool,
}

pub(crate) fn lock_file(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

impl<B: WinInetBackend + Clone> Data<B> {
    // Never hold the state/journal lock across an await. The separate lifecycle
    // lease excludes competing exports without blocking emergency restoration.
    pub(crate) fn lease(&self) -> Result<File> {
        let lock = lock_file(&self.config.data_dir.join("lifecycle.lock"))?;
        lock.try_lock().map_err(|e| match e {
            fs::TryLockError::WouldBlock => Error::Busy,
            fs::TryLockError::Error(e) => Error::Io(e),
        })?;
        Ok(lock)
    }

    fn lock(&self) -> Result<File> {
        let lock = lock_file(&self.config.data_dir.join("backend.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn path(&self) -> PathBuf {
        self.config.data_dir.join("backend-state.json")
    }

    fn read_settings(&self) -> Result<Settings> {
        match File::open(self.path()) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take((MAX_CONFIG_BYTES * 8) as u64 + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() > MAX_CONFIG_BYTES * 8 {
                    return Err(crate::ConfigError::TooLarge.into());
                }
                Ok(serde_json::from_slice(&bytes)?)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn settings(&self) -> Result<Settings> {
        // Read legacy preferences in write form. Only a locked save migrates the file.
        let mut s = self.read_settings()?;
        s.normalize()?;
        Ok(s)
    }

    fn save(&self, s: &Settings) -> Result<()> {
        let bytes = serde_json::to_vec(s)?;
        if bytes.len() > MAX_CONFIG_BYTES * 8 {
            return Err(crate::ConfigError::TooLarge.into());
        }
        Ok(write_atomic(&self.path(), &bytes)?)
    }

    pub(crate) fn edit(&self, f: impl FnOnce(&mut Settings) -> Result<()>) -> Result<Settings> {
        let _lock = self.lock()?;
        // Validate after the edit so users can replace an unwritable legacy list.
        let mut s = self.read_settings()?;
        f(&mut s)?;
        s.normalize()?;
        self.save(&s)?;
        Ok(s)
    }

    /// Called under the subscription lock, after the profile index committed.
    /// Replay must preserve a subsequent selection and unrelated legacy settings.
    pub(crate) fn forget_profile(&self, name: &ConfigName) -> Result<()> {
        let _lock = self.lock()?;
        let mut s = self.read_settings()?;
        if crate::subscriptions::should_forget_active(s.active_profile.as_ref(), name) {
            s.active_profile = None;
            s.active_port = None;
            self.save(&s)?;
        }
        Ok(())
    }

    pub(crate) fn compile(&self, name: &ConfigName) -> Result<String> {
        let s = self.settings()?;
        Ok(self.profiles.compile(
            name,
            &s.runtime,
            s.override_yaml.as_deref().map(str::as_bytes),
        )?)
    }

    fn manager(&self) -> Result<SystemProxyManager<B>> {
        Ok(SystemProxyManager::new(
            self.inet.clone(),
            self.config.data_dir.join("proxy-journal.json"),
            None,
        )?)
    }

    pub(crate) fn status(&self) -> Result<SystemProxyStatus> {
        let _lock = self.lock()?;
        Ok(self.manager()?.status()?)
    }

    pub(crate) fn ownership(&self) -> Result<ProxyOwnership> {
        let _lock = self.lock()?;
        Ok(self.manager()?.ownership())
    }

    pub(crate) fn restore(&self, forget: bool) -> Result<ProxyOwnership> {
        let _lock = self.lock()?;
        self.restore_locked(forget)
    }

    // The caller has already closed the apply gate. Give any in-flight writer
    // (including the 500 ms listener check) time to finish, without spending
    // Windows' whole shutdown interval waiting for another process.
    pub(crate) fn restore_on_session_end(&self) -> Result<ProxyOwnership> {
        let start = Instant::now();
        let lock = lock_file(&self.config.data_dir.join("backend.lock"))?;
        loop {
            match lock.try_lock() {
                Ok(()) => return self.restore_locked(false),
                Err(fs::TryLockError::Error(error)) => return Err(error.into()),
                Err(fs::TryLockError::WouldBlock) if start.elapsed() >= Duration::from_secs(1) => {
                    return Err(Error::Busy);
                }
                Err(fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    fn record_override(&self, s: &mut Settings) -> Result<()> {
        if s.system_proxy_overridden || !s.system_proxy_enabled {
            return Ok(());
        }
        if self.shutting_down.load(Ordering::Acquire) {
            // Keep the preference without letting the next monitor silently
            // reclaim an endpoint the user changed just before logoff.
            s.system_proxy_overridden = true;
        } else {
            s.system_proxy_enabled = false;
        }
        self.save(s)
    }

    fn restore_locked(&self, forget: bool) -> Result<ProxyOwnership> {
        let mut manager = self.manager()?;
        // Both branches only edit ownership flags. Preserve the raw preference
        // so a legacy list cannot block startup recovery or an explicit opt-out.
        if !forget {
            return manager
                .recover_with_external_change(|| self.record_override(&mut self.read_settings()?));
        }
        let recovery = manager.recover();
        // Always attempt recovery even if the preferences file is unreadable.
        // Keep an explicit opt-out even if the OS needs a later restore retry.
        let save = self.read_settings().and_then(|mut s| {
            s.system_proxy_enabled = false;
            s.system_proxy_overridden = false;
            self.save(&s)
        });
        if let Err(error) = save {
            if let Err(e) = recovery {
                tracing::error!(error=%e, "proxy restoration remains pending");
            }
            return Err(error);
        }
        Ok(recovery?)
    }

    pub(crate) fn apply(
        &self,
        config: &ConfigName,
        port: NonZeroU16,
        explicit: bool,
    ) -> Result<()> {
        let _lock = self.lock()?;
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(Error::Disconnected);
        }
        let mut s = self.settings()?;
        // Reconcile even when proxy takeover is disabled. A reply may have
        // been lost between the service commit and the local settings write.
        if s.active_profile.as_ref() != Some(config) || s.active_port != Some(port) {
            s.active_profile = Some(config.clone());
            s.active_port = Some(port);
            self.save(&s)?;
        }
        let automatic = s.system_proxy_enabled && !s.system_proxy_overridden;
        if !explicit && !automatic {
            self.manager()?.recover()?;
            return Ok(());
        }
        let mut manager = self.manager()?;
        let status = manager.status()?;
        if status.ownership == ProxyOwnership::ExternallyChanged {
            self.record_override(&mut s)?;
            manager.recover()?;
            return Err(crate::PlatformError::Conflict("proxy changed externally").into());
        }
        if matches!(
            status.ownership,
            ProxyOwnership::Pending | ProxyOwnership::RestorePending
        ) {
            manager.recover_with_external_change(|| self.record_override(&mut s))?;
            return Err(crate::PlatformError::Conflict("recovered pending proxy change").into());
        }
        let intended = ProxySettings {
            flags: 3, // PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY
            server: Some(format!("127.0.0.1:{port}")),
            bypass: bypass_for_write(Some(&s.system_proxy_bypass))?.map(Cow::into_owned),
            auto_config_url: status.current.auto_config_url.clone(),
        };
        if explicit || status.ownership != ProxyOwnership::Owned || status.current != intended {
            (self.verify_listener)(port)?;
        }
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(Error::Disconnected);
        }
        let commit = if status.ownership == ProxyOwnership::Owned {
            manager.replace_owned(intended)
        } else {
            manager.enable(intended)
        };
        if manager.requires_confirmation() {
            self.record_override(&mut s)?;
        }
        commit?;
        if explicit && !automatic {
            s.system_proxy_enabled = true;
            s.system_proxy_overridden = false;
            if let Err(error) = self.save(&s) {
                manager.recover()?;
                return Err(error);
            }
        }
        // A native write can outlast the session-end lock budget. In that
        // case the writer itself still owns the lock and must undo the write.
        if self.shutting_down.load(Ordering::Acquire) {
            manager.recover_with_external_change(|| self.record_override(&mut s))?;
            return Err(Error::Disconnected);
        }
        manager.handoff();
        Ok(())
    }
}
