//! User-session subscriptions. Lock ordering for writers is subscriptions
//! then profiles. No storage lock or transport selection guard spans an await.

mod store;
mod transport;

pub(crate) use transport::SubscriptionClient;

use std::{
    fmt, io,
    pin::Pin,
    sync::{Arc, atomic::Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use futures_util::{
    StreamExt,
    stream::{self, BoxStream, Peekable},
};
use http::HeaderValue;
use mihomo_subscription::{FetchedSubscription, SubscriptionSchedule, SubscriptionUrl, Transport};
use serde::{Deserialize, Serialize};

use crate::{
    Backend, ConfigError, ConfigName, Error, ProxyStrategy, Result, SourceKind, SubscriptionError,
    SubscriptionUsage, TransportRoute, WinInetBackend, facade::Session,
};

#[derive(Clone, PartialEq, Eq)]
pub struct SubscriptionImportOptions {
    pub mode: crate::ProfileMode,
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
            mode: crate::ProfileMode::Preserve,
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

// Bound both network fan-out and the number of complete profiles waiting
// for an earlier source. Never spawn a detached download on cancellation.
const DOWNLOADS: usize = 3;

struct Download {
    snapshot: store::Snapshot,
    mode: crate::ProfileMode,
    result: Result<FetchedSubscription>,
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

    async fn fetch_refresh(
        &self,
        name: &ConfigName,
        due_at: Option<u64>,
    ) -> Result<Option<Download>> {
        let snap = self.data.subscriptions()?.snapshot(name)?;
        let record = snap.previous.as_ref().ok_or(Error::NoSubscription)?;
        // An earlier batch item may have blocked while this one was disabled,
        // rescheduled, or refreshed by a different caller.
        if due_at.is_some_and(|now| !record.schedule().is_some_and(|s| s.is_due(now))) {
            return Ok(None);
        }
        let mode = snap.profile.as_ref().ok_or(ConfigError::NotFound)?.mode;
        let result = self.data.download(record, mode).await;
        Ok(Some(Download {
            snapshot: snap,
            mode,
            result,
        }))
    }

    async fn commit_refresh(&self, download: Download) -> Result<(SubscriptionSummary, bool)> {
        let Download {
            snapshot: snap,
            mode,
            result,
        } = download;
        let record = snap.previous.as_ref().ok_or(Error::NoSubscription)?;
        let fetched = match result {
            Ok(fetched) => fetched,
            Err(Error::Subscription(err)) => {
                self.data.subscriptions()?.failed(record, err)?;
                return Err(err.into());
            }
            Err(err) => return Err(err),
        };
        let summary =
            self.data
                .subscriptions()?
                .finish(&snap, record.clone(), &fetched, mode, None)?;
        self.after_save(summary).await
    }

    fn batch(&self, due_at: Option<u64>) -> Result<SubscriptionBatch<B>> {
        let names = self.data.subscriptions()?.selected(due_at);
        let session = self.clone();
        let downloads = stream::iter(names)
            .map(move |config| {
                let session = session.clone();
                async move {
                    let result = session.fetch_refresh(&config, due_at).await;
                    (config, result)
                }
            })
            .buffered(DOWNLOADS)
            .filter_map(|(config, result)| {
                std::future::ready(result.transpose().map(|r| (config, r)))
            })
            .boxed()
            .peekable();
        Ok(SubscriptionBatch {
            session: self.clone(),
            downloads,
        })
    }

    pub(crate) async fn refresh_due(&self) -> Result<Vec<SubscriptionRefreshOutcome>> {
        Ok(self.batch(Some(now_ms()?))?.finish().await)
    }
}

type BatchItem = (ConfigName, Result<Download>);

/// Ordered, bounded downloads. Dropping a batch cancels outstanding requests.
/// Only the caller of `commit_next` can publish a result or reload a profile.
pub struct SubscriptionBatch<B = mihomo_platform::proxy::WinInet> {
    session: Session<B>,
    downloads: Peekable<BoxStream<'static, BatchItem>>,
}

impl<B: WinInetBackend + Clone + Send + Sync + 'static> SubscriptionBatch<B> {
    /// Cancel-safe wait suitable for a desktop event loop. Returns false at the end.
    pub async fn ready(&mut self) -> bool {
        !self.session.data.shutting_down.load(Ordering::Acquire)
            && Pin::new(&mut self.downloads).peek().await.is_some()
    }

    /// Commit one result in the writer's queue. Await this through completion.
    pub async fn commit_next(&mut self) -> Option<SubscriptionRefreshOutcome> {
        if !self.ready().await || self.session.data.shutting_down.load(Ordering::Acquire) {
            return None;
        }
        let (config, download) = self.downloads.next().await?;
        let result = match download {
            Ok(download) => self.session.commit_refresh(download).await,
            Err(error) => Err(error),
        };
        let (summary, error, reloaded) = match result {
            Ok((summary, reloaded)) => (Some(summary), None, reloaded),
            Err(error) => {
                let summary = self
                    .session
                    .data
                    .subscriptions()
                    .and_then(|s| s.summary(&config))
                    .ok();
                (summary, Some(safe_message(&error)), false)
            }
        };
        Some(SubscriptionRefreshOutcome {
            config,
            summary,
            error,
            reloaded,
        })
    }

    async fn finish(mut self) -> Vec<SubscriptionRefreshOutcome> {
        let mut outcomes = Vec::new();
        while let Some(item) = self.commit_next().await {
            outcomes.push(item);
        }
        outcomes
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

    /// Read profiles and their optional subscriptions in one consistent pass.
    /// # Errors
    /// Reports unreadable or invalid subscription and profile indexes.
    pub fn profile_library(
        &self,
    ) -> Result<Vec<(crate::ProfileMetadata, Option<SubscriptionSummary>)>> {
        self.data.subscriptions()?.library()
    }

    /// # Errors
    /// Reports unreadable or invalid subscription and profile indexes.
    pub fn list_subscriptions(&self) -> Result<Vec<SubscriptionSummary>> {
        self.data.subscriptions()?.summaries()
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
        self.data.subscriptions()?.patch(name, patch)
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
        let mode = options.mode;
        let record = SubscriptionRecord::new(name.clone(), url.parse()?, options)?;
        let snap = self.data.subscriptions()?.snapshot(name)?;
        let fetched = self.data.download(&record, mode).await?;
        let display = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(fetched.metadata.suggested_filename.as_deref())
            .unwrap_or(name.as_str());
        let summary =
            self.data
                .subscriptions()?
                .finish(&snap, record, &fetched, mode, Some(display))?;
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
        let session = self.session();
        let download = session
            .fetch_refresh(name, None)
            .await?
            .ok_or(Error::NoSubscription)?;
        session
            .commit_refresh(download)
            .await
            .map(|(summary, _)| summary)
    }

    /// Download concurrently and commit in config name order, including disabled schedules.
    /// # Errors
    /// Only an initial index error aborts the batch.
    pub async fn refresh_all_subscriptions(&self) -> Result<Vec<SubscriptionRefreshOutcome>> {
        Ok(self.session().batch(None)?.finish().await)
    }

    /// # Errors
    /// Reports index or locking errors.
    pub fn due_subscriptions(&self, now_unix_ms: u64) -> Result<Vec<ConfigName>> {
        Ok(self.data.subscriptions()?.selected(Some(now_unix_ms)))
    }

    /// Prepare scheduled work for an event loop which serializes writes.
    /// # Errors
    /// Reports an unreadable subscription index.
    pub fn scheduled_batch(&self, now_unix_ms: u64) -> Result<SubscriptionBatch<B>> {
        self.session().batch(Some(now_unix_ms))
    }

    /// Refresh enabled sources whose deadline has passed.
    /// # Errors
    /// Reports clock or initial index errors. Individual failures appear in the outcomes.
    pub async fn refresh_due_subscriptions(&self) -> Result<Vec<SubscriptionRefreshOutcome>> {
        self.session().refresh_due().await
    }
}
