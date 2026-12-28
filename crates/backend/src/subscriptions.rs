//! User-session subscriptions. Lock ordering for writers is subscriptions
//! then profiles. No storage lock or transport selection guard spans an await.

use std::{
    collections::BTreeMap,
    fmt,
    fs::File,
    io::{self, Read},
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use http::HeaderValue;
use mihomo_config::{ProfileStore, write_atomic};
use mihomo_subscription::{
    FetchOptions, FetchedSubscription, ProxyEndpoints, SubscriptionSchedule, SubscriptionUrl,
    Transport, fetch_with_fallback,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Backend, ConfigError, ConfigName, Error, MAX_CONFIG_BYTES, ProfileMetadata, ProxyStrategy,
    Result, RuntimeSettings, Settings, SourceKind, SubscriptionError, SubscriptionUsage,
    TransportRoute, WinInetBackend,
    facade::Session,
    state::{Data, lock_file},
    update::Sha256Digest,
};

#[derive(Clone, PartialEq, Eq)]
pub struct SubscriptionImportOptions {
    pub user_agent: Option<String>,
    pub proxy_strategy: ProxyStrategy,
    pub accept_invalid_certs: bool,
    pub timeout_secs: u64,
    pub auto_update: bool,
    pub update_interval_minutes: Option<u64>,
}

impl Default for SubscriptionImportOptions {
    fn default() -> Self {
        Self {
            user_agent: None,
            proxy_strategy: ProxyStrategy::Auto,
            accept_invalid_certs: false,
            timeout_secs: 20,
            auto_update: true,
            update_interval_minutes: None,
        }
    }
}

/// Omitted fields are unchanged. For the user agent and interval, use
/// `Some(None)` to clear an override and `Some(Some(value))` to set one.
#[derive(Clone, Default)]
pub struct SubscriptionOptionsPatch {
    pub url: Option<String>,
    pub user_agent: Option<Option<String>>,
    pub proxy_strategy: Option<ProxyStrategy>,
    pub accept_invalid_certs: Option<bool>,
    pub timeout_secs: Option<u64>,
    pub auto_update: Option<bool>,
    pub update_interval_minutes: Option<Option<u64>>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionSummary {
    pub config: ConfigName,
    pub display_name: Option<String>,
    pub masked_url: String,
    pub user_agent: Option<String>,
    pub proxy_strategy: ProxyStrategy,
    pub accept_invalid_certs: bool,
    pub timeout_secs: u64,
    pub auto_update: bool,
    pub effective_interval_minutes: Option<u64>,
    pub update_interval_minutes: Option<u64>,
    pub server_interval_minutes: Option<u64>,
    pub usage: Option<SubscriptionUsage>,
    /// An untrusted provider link. Keep this out of diagnostics.
    pub home_url: Option<String>,
    pub source_kind: Option<SourceKind>,
    pub last_route: Option<TransportRoute>,
    pub last_updated_unix_ms: Option<u64>,
    pub next_update_unix_ms: Option<u64>,
    pub last_error: Option<String>,
    pub revision: u64,
}

impl fmt::Debug for SubscriptionSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionSummary")
            .field("config", &self.config)
            .field("revision", &self.revision)
            .field("last_route", &self.last_route)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionRefreshOutcome {
    pub config: ConfigName,
    pub summary: Option<SubscriptionSummary>,
    pub error: Option<String>,
    pub reloaded: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubscriptionRecord {
    config: ConfigName,
    url: SubscriptionUrl,
    user_agent: Option<String>,
    proxy_strategy: ProxyStrategy,
    accept_invalid_certs: bool,
    timeout_secs: u64,
    auto_update: bool,
    update_interval_minutes: Option<u64>,
    server_interval_minutes: Option<u64>,
    usage: Option<SubscriptionUsage>,
    home_url: Option<String>,
    source_kind: Option<SourceKind>,
    last_route: Option<TransportRoute>,
    last_updated_unix_ms: Option<u64>,
    #[serde(default, deserialize_with = "read_failure")]
    last_error: Option<String>,
    revision: u64,
}

// Never echo arbitrary persisted text through a summary. Discard messages
// from obsolete versions without making their profiles unreadable.
fn read_failure<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> std::result::Result<Option<String>, D::Error> {
    use SubscriptionError as Failure;
    let value = Option::<String>::deserialize(de)?;
    Ok(value.filter(|message| {
        let status = message
            .rsplit_once(' ')
            .and_then(|(_, code)| code.parse().ok());
        status.is_some_and(|code| Failure::HttpStatus(code).to_string() == *message)
            || [
                Failure::InvalidUrl,
                Failure::InvalidHeader,
                Failure::InvalidTimeout,
                Failure::InvalidProxy,
                Failure::Transport,
                Failure::InvalidRedirect,
                Failure::RedirectLimit,
                Failure::TooLarge,
                Failure::InvalidEncoding,
                Failure::HtmlResponse,
                Failure::EmptyNodes,
                Failure::InvalidProfile,
            ]
            .iter()
            .any(|error| error.to_string() == *message)
    }))
}

impl fmt::Debug for SubscriptionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionRecord")
            .field("config", &self.config)
            .field("url", &self.url)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

impl SubscriptionRecord {
    fn new(
        config: ConfigName,
        url: SubscriptionUrl,
        options: SubscriptionImportOptions,
    ) -> Result<Self> {
        let record = Self {
            config,
            url,
            user_agent: options.user_agent,
            proxy_strategy: options.proxy_strategy,
            accept_invalid_certs: options.accept_invalid_certs,
            timeout_secs: options.timeout_secs,
            auto_update: options.auto_update,
            update_interval_minutes: options.update_interval_minutes,
            server_interval_minutes: None,
            usage: None,
            home_url: None,
            source_kind: None,
            last_route: None,
            last_updated_unix_ms: None,
            last_error: None,
            revision: 0,
        };
        record.validate()?;
        Ok(record)
    }

    fn validate(&self) -> Result<()> {
        if !(1..=300).contains(&self.timeout_secs) {
            return Err(SubscriptionError::InvalidTimeout.into());
        }
        if let Some(agent) = &self.user_agent {
            HeaderValue::from_str(agent).map_err(|_| SubscriptionError::InvalidHeader)?;
        }
        Ok(())
    }

    fn patch(&mut self, patch: SubscriptionOptionsPatch) -> Result<()> {
        if let Some(url) = patch.url {
            let url = SubscriptionUrl::parse(&url)?;
            if url != self.url {
                self.url = url;
                self.usage = None;
                self.home_url = None;
                self.server_interval_minutes = None;
                self.last_route = None;
                self.last_error = None;
            }
        }
        if let Some(agent) = patch.user_agent {
            self.user_agent = agent;
        }
        if let Some(strategy) = patch.proxy_strategy {
            self.proxy_strategy = strategy;
        }
        if let Some(accept) = patch.accept_invalid_certs {
            self.accept_invalid_certs = accept;
        }
        if let Some(timeout) = patch.timeout_secs {
            self.timeout_secs = timeout;
        }
        if let Some(enabled) = patch.auto_update {
            self.auto_update = enabled;
        }
        if let Some(interval) = patch.update_interval_minutes {
            self.update_interval_minutes = interval;
        }
        self.validate()?;
        self.bump()
    }

    fn bump(&mut self) -> Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(ConfigError::CorruptStore)?;
        Ok(())
    }

    fn interval(&self) -> Option<u64> {
        self.update_interval_minutes
            .or(self.server_interval_minutes)
            .map(|minutes| minutes.max(SubscriptionSchedule::MIN_INTERVAL_MINUTES))
    }

    fn schedule(&self) -> Option<SubscriptionSchedule> {
        self.auto_update.then_some(())?;
        Some(SubscriptionSchedule::new(
            self.last_updated_unix_ms?,
            self.interval()?,
        ))
    }

    fn summary(&self, display_name: Option<String>) -> SubscriptionSummary {
        SubscriptionSummary {
            config: self.config.clone(),
            display_name,
            masked_url: self.url.masked(),
            user_agent: self.user_agent.clone(),
            proxy_strategy: self.proxy_strategy,
            accept_invalid_certs: self.accept_invalid_certs,
            timeout_secs: self.timeout_secs,
            auto_update: self.auto_update,
            effective_interval_minutes: self.interval(),
            update_interval_minutes: self.update_interval_minutes,
            server_interval_minutes: self.server_interval_minutes,
            usage: self.usage,
            home_url: self.home_url.clone(),
            source_kind: self.source_kind,
            last_route: self.last_route,
            last_updated_unix_ms: self.last_updated_unix_ms,
            next_update_unix_ms: self.schedule().map(SubscriptionSchedule::next_due_unix_ms),
            last_error: self.last_error.clone(),
            revision: self.revision,
        }
    }

    fn success(&mut self, fetched: &FetchedSubscription) -> Result<()> {
        self.usage = fetched.metadata.usage;
        self.home_url = fetched
            .metadata
            .web_page_url
            .as_ref()
            .map(ToString::to_string);
        self.server_interval_minutes = fetched.metadata.update_interval_minutes;
        self.source_kind = Some(fetched.kind);
        self.last_route = Some(fetched.route);
        self.last_updated_unix_ms = Some(now_ms()?);
        self.last_error = None;
        self.bump()
    }
}

fn now_ms() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| u64::try_from(time.as_millis()).ok())
        .ok_or_else(|| io::Error::other("invalid subscription clock").into())
}

type Fetch<'a> =
    Pin<Box<dyn Future<Output = mihomo_subscription::Result<FetchedSubscription>> + Send + 'a>>;

pub(crate) trait SubscriptionClient: Send + Sync {
    fn fetch<'a>(
        &'a self,
        url: &'a SubscriptionUrl,
        endpoints: &'a ProxyEndpoints,
        options: &'a FetchOptions,
        settings: &'a RuntimeSettings,
    ) -> Fetch<'a>;
}

impl<T: Transport + Send> SubscriptionClient for T {
    fn fetch<'a>(
        &'a self,
        url: &'a SubscriptionUrl,
        endpoints: &'a ProxyEndpoints,
        options: &'a FetchOptions,
        settings: &'a RuntimeSettings,
    ) -> Fetch<'a> {
        Box::pin(fetch_with_fallback(self, url, endpoints, options, settings))
    }
}

fn system_endpoint(server: &str) -> Option<String> {
    let server = server.trim();
    if !server.contains([';', '=']) {
        return (!server.is_empty()).then(|| server.to_owned());
    }
    for scheme in ["https", "http"] {
        for item in server.split(';') {
            if let Some((key, value)) = item.split_once('=')
                && key.trim().eq_ignore_ascii_case(scheme)
                && !value.trim().is_empty()
            {
                return Some(value.trim().to_owned());
            }
        }
    }
    None
}

impl<B: WinInetBackend + Clone> Data<B> {
    fn endpoints(&self, settings: &Settings, strategy: ProxyStrategy) -> Result<ProxyEndpoints> {
        let local_core = settings
            .active_port
            .filter(|_| settings.active_profile.is_some())
            .map(|p| format!("http://127.0.0.1:{p}"));
        let system = match strategy {
            ProxyStrategy::Auto | ProxyStrategy::System => match self.status() {
                Ok(status) if status.current.flags & 2 != 0 => {
                    status.current.server.as_deref().and_then(system_endpoint)
                }
                Err(_) if strategy == ProxyStrategy::System => {
                    return Err(SubscriptionError::InvalidProxy.into());
                }
                _ => None,
            },
            _ => None,
        };
        Ok(ProxyEndpoints { local_core, system })
    }

    async fn download(&self, record: &SubscriptionRecord) -> Result<FetchedSubscription> {
        let settings = self.settings()?;
        let endpoints = self.endpoints(&settings, record.proxy_strategy)?;
        let options = FetchOptions {
            user_agent: record.user_agent.clone(),
            strategy: record.proxy_strategy,
            timeout: Duration::from_secs(record.timeout_secs),
            accept_invalid_certs: record.accept_invalid_certs,
            ..FetchOptions::default()
        };
        let client = self
            .subscription_client
            .lock()
            .map_err(|_| Error::Busy)?
            .clone();
        Ok(client
            .fetch(&record.url, &endpoints, &options, &settings.runtime)
            .await?)
    }
}

// A deletion watermark prevents an old in-flight request from matching a
// deleted and recreated record even with identical URL and profile bytes.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    deleted_revision: u64,
    records: BTreeMap<String, SubscriptionRecord>,
}

impl Index {
    fn validate(&self) -> Result<()> {
        for (key, record) in &self.records {
            if key != record.config.as_str() || record.revision == 0 || record.validate().is_err() {
                return Err(ConfigError::CorruptStore.into());
            }
        }
        Ok(())
    }

    fn get(&self, name: &ConfigName) -> Result<&SubscriptionRecord> {
        self.records.get(name.as_str()).ok_or(Error::NoSubscription)
    }

    fn selected(&self, due_at: Option<u64>) -> Vec<ConfigName> {
        self.records
            .values()
            .filter(|r| due_at.is_none_or(|now| r.schedule().is_some_and(|s| s.is_due(now))))
            .map(|r| r.config.clone())
            .collect()
    }
}

fn read_json<T: serde::de::DeserializeOwned>(
    path: &std::path::Path,
    cap: usize,
) -> Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(cap as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > cap {
        return Err(ConfigError::TooLarge.into());
    }
    // A serde error can echo an untrusted field or value into diagnostics.
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| ConfigError::CorruptStore.into())
}

fn bounded_json(value: &impl Serialize, cap: usize) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(|_| ConfigError::Encoding)?;
    if bytes.len() > cap {
        return Err(ConfigError::TooLarge.into());
    }
    Ok(bytes)
}

fn metadata(profiles: &ProfileStore, name: &ConfigName) -> Result<Option<ProfileMetadata>> {
    Ok(profiles
        .list()?
        .into_iter()
        .find(|meta| meta.config == *name))
}

// The profile index is the commit point. A crash after replacing it but
// before publishing subscriptions.json must not leave an obsolete URL in use.
// The intent contains only the next index and the expected profile identity.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    config: ConfigName,
    expected: Option<(Sha256Digest, String)>,
    next: Index,
}

impl Pending {
    fn matches(&self, meta: Option<&ProfileMetadata>) -> bool {
        match (&self.expected, meta) {
            (Some((sha, display)), Some(meta)) => {
                *sha == meta.sha256 && *display == meta.display_name
            }
            (None, None) => true,
            _ => false,
        }
    }
}

struct Store<'a> {
    _lock: File,
    profiles: &'a ProfileStore,
    path: PathBuf,
    pending: PathBuf,
    index: Index,
}

impl<B: WinInetBackend + Clone> Data<B> {
    pub(crate) fn subscription_lock(&self) -> Result<File> {
        let dir = &self.config.data_dir;
        let file = lock_file(&dir.join("subscriptions.lock"))?;
        file.lock()?;
        let path = dir.join("subscriptions.pending");
        if let Some(pending) = read_json::<Pending>(&path, MAX_CONFIG_BYTES * 3)? {
            pending.next.validate()?;
            if pending.matches(metadata(&self.profiles, &pending.config)?.as_ref()) {
                write_atomic(
                    &dir.join("subscriptions.json"),
                    &bounded_json(&pending.next, MAX_CONFIG_BYTES)?,
                )?;
            }
            std::fs::remove_file(path)?;
        }
        Ok(file)
    }

    fn subscriptions(&self) -> Result<Store<'_>> {
        let lock = self.subscription_lock()?;
        let path = self.config.data_dir.join("subscriptions.json");
        let index: Index = read_json(&path, MAX_CONFIG_BYTES)?.unwrap_or_default();
        index.validate()?;
        Ok(Store {
            _lock: lock,
            profiles: &self.profiles,
            path,
            pending: self.config.data_dir.join("subscriptions.pending"),
            index,
        })
    }

    pub(crate) fn delete_with_subscription(&self, name: &ConfigName) -> Result<()> {
        let mut store = self.subscriptions()?;
        if let Some(old) = store.index.records.remove(name.as_str()) {
            store.index.deleted_revision = store.index.deleted_revision.max(old.revision);
            store.commit(name, None)?;
        } else {
            self.profiles.delete(name)?;
        }
        Ok(())
    }
}

impl Store<'_> {
    fn save(&self) -> Result<()> {
        Ok(write_atomic(
            &self.path,
            &bounded_json(&self.index, MAX_CONFIG_BYTES)?,
        )?)
    }

    fn commit(self, name: &ConfigName, profile: Option<(&str, &[u8])>) -> Result<()> {
        let bytes = bounded_json(&self.index, MAX_CONFIG_BYTES)?;
        let intent = Pending {
            config: name.clone(),
            expected: profile.map(|(display, raw)| {
                (Sha256Digest(Sha256::digest(raw).into()), display.to_owned())
            }),
            next: self.index,
        };
        write_atomic(&self.pending, &bounded_json(&intent, MAX_CONFIG_BYTES * 3)?)?;
        let result = match profile {
            Some((display, raw)) => self.profiles.import(name, display, raw).map(|_| ()),
            None => self.profiles.delete(name),
        };
        if let Err(error) = result {
            std::fs::remove_file(self.pending)?;
            return Err(error.into());
        }
        write_atomic(&self.path, &bytes)?;
        std::fs::remove_file(self.pending)?;
        Ok(())
    }

    fn summary(&self, name: &ConfigName) -> Result<SubscriptionSummary> {
        let record = self.index.get(name)?;
        Ok(record.summary(metadata(self.profiles, name)?.map(|m| m.display_name)))
    }

    fn snapshot(&self, name: &ConfigName) -> Result<Snapshot> {
        Ok(Snapshot {
            previous: self.index.records.get(name.as_str()).cloned(),
            profile: metadata(self.profiles, name)?,
        })
    }

    fn finish(
        mut self,
        snap: &Snapshot,
        mut record: SubscriptionRecord,
        fetched: &FetchedSubscription,
        import_display: Option<&str>,
    ) -> Result<SubscriptionSummary> {
        let name = record.config.clone();
        let current = self.snapshot(&name)?;
        if snap.identity() != current.identity()
            || snap.profile.as_ref().map(|p| p.sha256) != current.profile.as_ref().map(|p| p.sha256)
        {
            return Err(Error::StaleSubscription);
        }

        let display = import_display
            .or_else(|| current.profile.as_ref().map(|m| m.display_name.as_str()))
            .ok_or(Error::StaleSubscription)?;
        record.revision = current
            .previous
            .as_ref()
            .map_or(self.index.deleted_revision, |r| r.revision);
        record.success(fetched)?;
        let summary = record.summary(Some(display.to_owned()));
        self.index.records.insert(name.to_string(), record);
        self.commit(&name, Some((display, &fetched.yaml)))?;
        Ok(summary)
    }

    fn failed(&mut self, snap: &SubscriptionRecord, error: SubscriptionError) -> Result<()> {
        if let Some(record) = self.index.records.get_mut(snap.config.as_str())
            && record.revision == snap.revision
            && record.url == snap.url
        {
            record.last_error = Some(error.to_string());
            self.save()?;
        }
        Ok(())
    }
}

struct Snapshot {
    previous: Option<SubscriptionRecord>,
    profile: Option<ProfileMetadata>,
}

impl Snapshot {
    fn identity(&self) -> Option<(u64, &SubscriptionUrl)> {
        self.previous.as_ref().map(|r| (r.revision, &r.url))
    }
}

fn safe_message(error: &Error) -> String {
    match error {
        Error::Subscription(_)
        | Error::NoSubscription
        | Error::StaleSubscription
        | Error::SubscriptionReload(_)
        | Error::Busy => error.to_string(),
        Error::Config(ConfigError::NotFound) => "subscription profile missing".into(),
        _ => "subscription storage or session error".into(),
    }
}

impl<B: WinInetBackend + Clone + Send + Sync + 'static> Session<B> {
    async fn after_save(
        &self,
        summary: SubscriptionSummary,
    ) -> Result<(SubscriptionSummary, bool)> {
        let reloaded = self
            .reload_if_active(&summary.config)
            .await
            .map_err(|error| Error::SubscriptionReload(Box::new(error)))?;
        Ok((summary, reloaded))
    }

    async fn refresh_one(
        &self,
        name: &ConfigName,
        due_at: Option<u64>,
    ) -> Result<Option<(SubscriptionSummary, bool)>> {
        let snap = self.data.subscriptions()?.snapshot(name)?;
        let record = snap.previous.as_ref().ok_or(Error::NoSubscription)?;
        // An earlier batch item may have blocked while this one was disabled,
        // rescheduled, or refreshed by a different caller.
        if due_at.is_some_and(|now| !record.schedule().is_some_and(|s| s.is_due(now))) {
            return Ok(None);
        }
        if snap.profile.is_none() {
            return Err(ConfigError::NotFound.into());
        }
        let fetched = match self.data.download(record).await {
            Ok(fetched) => fetched,
            Err(Error::Subscription(err)) => {
                self.data.subscriptions()?.failed(record, err)?;
                return Err(err.into());
            }
            Err(err) => return Err(err),
        };
        let summary = self
            .data
            .subscriptions()?
            .finish(&snap, record.clone(), &fetched, None)?;
        self.after_save(summary).await.map(Some)
    }

    pub(crate) async fn refresh_batch(
        &self,
        due_at: Option<u64>,
    ) -> Result<Vec<SubscriptionRefreshOutcome>> {
        let names = self.data.subscriptions()?.index.selected(due_at);
        let mut outcomes = Vec::with_capacity(names.len());
        for config in names {
            let (summary, error, reloaded) = match self.refresh_one(&config, due_at).await {
                Ok(Some((summary, reloaded))) => (Some(summary), None, reloaded),
                Ok(None) => continue,
                Err(error) => {
                    let summary = self
                        .data
                        .subscriptions()
                        .and_then(|s| s.summary(&config))
                        .ok();
                    (summary, Some(safe_message(&error)), false)
                }
            };
            outcomes.push(SubscriptionRefreshOutcome {
                config,
                summary,
                error,
                reloaded,
            });
        }
        Ok(outcomes)
    }

    pub(crate) async fn refresh_due(&self) -> Result<Vec<SubscriptionRefreshOutcome>> {
        self.refresh_batch(Some(now_ms()?)).await
    }
}

impl<B: WinInetBackend + Clone + Send + Sync + 'static> Backend<B> {
    /// Change the HTTP transport for subsequent requests, including monitored refreshes.
    #[must_use]
    pub fn with_subscription_transport(self, transport: impl Transport + Send + 'static) -> Self {
        *self
            .data
            .subscription_client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(transport);
        self
    }

    /// # Errors
    /// Reports unreadable or invalid subscription and profile indexes.
    pub fn list_subscriptions(&self) -> Result<Vec<SubscriptionSummary>> {
        let store = self.data.subscriptions()?;
        let mut names: BTreeMap<_, _> = store
            .profiles
            .list()?
            .into_iter()
            .map(|m| (m.config.to_string(), m.display_name))
            .collect();
        Ok(store
            .index
            .records
            .iter()
            .map(|(key, record)| record.summary(names.remove(key)))
            .collect())
    }

    /// # Errors
    /// Reports a missing subscription or a storage failure.
    pub fn get_subscription(&self, name: &ConfigName) -> Result<SubscriptionSummary> {
        self.data.subscriptions()?.summary(name)
    }

    /// Invalidate any pending downloads without editing or activating the profile.
    /// # Errors
    /// Rejects missing subscriptions, invalid options and storage failures.
    pub fn update_subscription_options(
        &self,
        name: &ConfigName,
        patch: SubscriptionOptionsPatch,
    ) -> Result<SubscriptionSummary> {
        let mut store = self.data.subscriptions()?;
        let record = store
            .index
            .records
            .get_mut(name.as_str())
            .ok_or(Error::NoSubscription)?;
        record.patch(patch)?;
        let summary = store.summary(name)?;
        store.save()?;
        Ok(summary)
    }

    /// Download and save a profile. Reload errors leave the new profile on disk.
    /// # Errors
    /// Reports invalid inputs, download, validation, concurrent edits, storage or reload failures.
    pub async fn import_subscription(
        &self,
        name: &ConfigName,
        url: &str,
        display_name: Option<&str>,
        options: SubscriptionImportOptions,
    ) -> Result<SubscriptionSummary> {
        let record = SubscriptionRecord::new(name.clone(), url.parse()?, options)?;
        let snap = self.data.subscriptions()?.snapshot(name)?;
        let fetched = self.data.download(&record).await?;
        let display = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(fetched.metadata.suggested_filename.as_deref())
            .unwrap_or(name.as_str());
        let summary = self
            .data
            .subscriptions()?
            .finish(&snap, record, &fetched, Some(display))?;
        self.session()
            .after_save(summary)
            .await
            .map(|(summary, _)| summary)
    }

    /// Refresh even when automatic updates are disabled. Failed downloads
    /// retain the previous profile. Reload errors leave the new profile on disk.
    /// # Errors
    /// Reports missing records, concurrent edits, download, storage or reload failures.
    pub async fn refresh_subscription(&self, name: &ConfigName) -> Result<SubscriptionSummary> {
        self.session()
            .refresh_one(name, None)
            .await?
            .map(|(summary, _)| summary)
            .ok_or(Error::NoSubscription)
    }

    /// Refresh each source in config name order, including disabled schedules.
    /// # Errors
    /// Only an initial index error aborts the batch.
    pub async fn refresh_all_subscriptions(&self) -> Result<Vec<SubscriptionRefreshOutcome>> {
        self.session().refresh_batch(None).await
    }

    /// # Errors
    /// Reports index or locking errors.
    pub fn due_subscriptions(&self, now_unix_ms: u64) -> Result<Vec<ConfigName>> {
        Ok(self.data.subscriptions()?.index.selected(Some(now_unix_ms)))
    }

    /// Refresh enabled sources whose deadline has passed.
    /// # Errors
    /// Reports clock or initial index errors. Individual failures appear in the outcomes.
    pub async fn refresh_due_subscriptions(&self) -> Result<Vec<SubscriptionRefreshOutcome>> {
        self.session().refresh_due().await
    }
}
