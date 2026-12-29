//! Select a route from the last confirmed listener and current `WinINet` state.

use std::{pin::Pin, time::Duration};

use mihomo_subscription::{
    FetchOptions, FetchedSubscription, ProxyEndpoints, SubscriptionUrl, Transport,
    fetch_with_fallback,
};

use super::SubscriptionRecord;
use crate::{
    Error, ProxyStrategy, Result, RuntimeSettings, Settings, SubscriptionError, WinInetBackend,
    state::Data,
};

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

    pub(super) async fn download(
        &self,
        record: &SubscriptionRecord,
        mode: crate::ProfileMode,
    ) -> Result<FetchedSubscription> {
        let settings = self.settings()?;
        let endpoints = self.endpoints(&settings, record.proxy_strategy)?;
        let options = FetchOptions {
            mode,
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
