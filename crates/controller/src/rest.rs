use std::{collections::BTreeMap, num::NonZeroU32, path::Path, time::Duration};

use hyper::Method;
use mihomo_contract::{config::RoutingMode, lifecycle::LiveRuntime};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::json;
use url::form_urlencoded;

use crate::{
    Client, Connector, ControllerError as Error, Result,
    model::{
        ConnectionId, Connections, CoreVersion, DnsRecordType, DnsResponse, Proxy, ProxyGroup,
        ProxyProvider, Rule, RuleChange, RuleProvider,
    },
    wire,
};

fn segment(name: &str) -> Result<String> {
    const ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    if matches!(name, "" | "." | "..") {
        return Err(Error::InvalidRequest);
    }
    Ok(utf8_percent_encode(name, ESCAPE).to_string())
}

fn probe_query(url: &str, timeout: Duration, expected: Option<&str>) -> Result<String> {
    let ms = i32::try_from(timeout.as_millis()).map_err(|_| Error::InvalidRequest)?;
    if ms == 0 || url.is_empty() {
        return Err(Error::InvalidRequest);
    }
    let mut query = form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("url", url)
        .append_pair("timeout", &ms.to_string());
    if let Some(status) = expected {
        query.append_pair("expected", status);
    }
    Ok(query.finish())
}

impl<C: Connector> Client<C> {
    /// # Errors
    /// Reports transport, deadline, HTTP, size or decoding errors.
    pub async fn version(&self) -> Result<CoreVersion> {
        wire::decode(&self.request(Method::GET, "/version", None).await?)
    }

    /// A zero mixed port means the listener has not bound yet.
    /// # Errors
    /// Reports an incomplete response or failed request.
    pub async fn runtime(&self) -> Result<Option<LiveRuntime>> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct General {
            mixed_port: u16,
            mode: RoutingMode,
            tun: Tun,
        }
        #[derive(serde::Deserialize)]
        struct Tun {
            enable: bool,
        }
        let info: General = wire::decode(&self.request(Method::GET, "/configs", None).await?)?;
        Ok(
            std::num::NonZeroU16::new(info.mixed_port).map(|mixed_port| LiveRuntime {
                mixed_port,
                mode: info.mode,
                tun_enabled: info.tun.enable,
            }),
        )
    }

    /// Mihomo starts the controller before the mixed listener and TUN.
    /// Only poll during startup, never retry a mutation.
    /// # Errors
    /// Fails on a malformed reply, transport failure or expired request budget.
    pub async fn wait_for_runtime(&self, expected: LiveRuntime) -> Result<()> {
        tokio::time::timeout(self.timeouts.request, async {
            while self.runtime().await? != Some(expected) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    /// Reload a service-verified staged path. Never pass an inbox path.
    ///
    /// # Errors
    /// Rejects relative or non-UTF-8 paths and reports request failures. Reconcile state
    /// before retrying any interrupted mutation.
    pub async fn reload_config(&self, path: &Path) -> Result<()> {
        if !path.is_absolute() {
            return Err(Error::InvalidRequest);
        }
        let path = path.to_str().ok_or(Error::InvalidRequest)?;
        tokio::time::timeout(self.timeouts.request, async {
            let _guard = self.shared.reload.lock().await;
            self.request(
                Method::PUT,
                "/configs?force=true",
                Some(json!({"path":path})),
            )
            .await?;
            Ok(())
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    /// # Errors
    /// Reports transport, deadline, size or HTTP errors.
    pub async fn set_routing_mode(&self, mode: RoutingMode) -> Result<()> {
        self.request(Method::PATCH, "/configs", Some(json!({"mode":mode})))
            .await?;
        Ok(())
    }

    /// # Errors
    /// Reports request or adapter decoding errors.
    pub async fn proxies(&self) -> Result<Vec<Proxy>> {
        wire::proxies(&self.request(Method::GET, "/proxies", None).await?)
    }

    /// # Errors
    /// Reports request or group decoding errors.
    pub async fn groups(&self) -> Result<Vec<ProxyGroup>> {
        wire::groups(&self.request(Method::GET, "/group", None).await?)
    }

    /// # Errors
    /// Reports request or provider decoding errors.
    pub async fn proxy_providers(&self) -> Result<Vec<ProxyProvider>> {
        wire::proxy_providers(
            &self
                .request(Method::GET, "/providers/proxies", None)
                .await?,
        )
    }

    /// # Errors
    /// Reports invalid provider names or request failures.
    pub async fn update_proxy_provider(&self, name: &str) -> Result<()> {
        self.request(
            Method::PUT,
            &format!("/providers/proxies/{}", segment(name)?),
            None,
        )
        .await?;
        Ok(())
    }

    /// The provider owns its probe settings. Success has no response body.
    ///
    /// # Errors
    /// Reports invalid provider names or request failures.
    pub async fn healthcheck_proxy_provider(&self, name: &str) -> Result<()> {
        self.request(
            Method::GET,
            &format!("/providers/proxies/{}/healthcheck", segment(name)?),
            None,
        )
        .await?;
        Ok(())
    }

    /// # Errors
    /// Reports invalid group names or request errors.
    pub async fn select_proxy(&self, group: &str, proxy: &str) -> Result<()> {
        self.request(
            Method::PUT,
            &format!("/proxies/{}", segment(group)?),
            Some(json!({"name":proxy})),
        )
        .await?;
        Ok(())
    }

    /// # Errors
    /// Reports invalid group names or request errors.
    pub async fn unfix_proxy(&self, group: &str) -> Result<()> {
        self.request(
            Method::DELETE,
            &format!("/proxies/{}", segment(group)?),
            None,
        )
        .await?;
        Ok(())
    }

    /// # Errors
    /// Reports invalid arguments, request errors or missing/zero measurements.
    pub async fn test_proxy_delay(
        &self,
        proxy: &str,
        url: &str,
        timeout: Duration,
        expected_status: Option<&str>,
    ) -> Result<NonZeroU32> {
        // P-012: the single-proxy handler parses a signed 16-bit millisecond count.
        if i16::try_from(timeout.as_millis()).is_err() {
            return Err(Error::InvalidRequest);
        }
        let path = format!(
            "/proxies/{}/delay?{}",
            segment(proxy)?,
            probe_query(url, timeout, expected_status)?
        );
        wire::delay(&self.request(Method::GET, &path, None).await?)
    }

    /// Pass `keep_fixed = true` for passive probes. False can change selection.
    ///
    /// # Errors
    /// Reports invalid arguments, request or decoding errors.
    pub async fn test_group_delay(
        &self,
        group: &str,
        url: &str,
        timeout: Duration,
        expected_status: Option<&str>,
        keep_fixed: bool,
    ) -> Result<BTreeMap<String, Option<NonZeroU32>>> {
        let path = format!(
            "/group/{}/delay?{}&keep-fixed={keep_fixed}",
            segment(group)?,
            probe_query(url, timeout, expected_status)?
        );
        let delays: BTreeMap<String, Option<u32>> =
            wire::decode(&self.request(Method::GET, &path, None).await?)?;
        Ok(delays
            .into_iter()
            .map(|(name, ms)| (name, ms.and_then(NonZeroU32::new)))
            .collect())
    }

    /// # Errors
    /// Reports request or rule decoding errors.
    pub async fn rules(&self) -> Result<Vec<Rule>> {
        wire::rules(&self.request(Method::GET, "/rules", None).await?)
    }

    /// # Errors
    /// Reports request or provider decoding errors.
    pub async fn rule_providers(&self) -> Result<Vec<RuleProvider>> {
        wire::rule_providers(&self.request(Method::GET, "/providers/rules", None).await?)
    }

    /// # Errors
    /// Reports invalid provider names or request failures.
    pub async fn update_rule_provider(&self, name: &str) -> Result<()> {
        self.request(
            Method::PUT,
            &format!("/providers/rules/{}", segment(name)?),
            None,
        )
        .await?;
        Ok(())
    }

    /// # Errors
    /// Rejects duplicate indexes and reports request failures.
    pub async fn set_rules_disabled(&self, changes: &[RuleChange]) -> Result<()> {
        let mut patch = BTreeMap::new();
        for change in changes {
            if patch.insert(change.index, change.disabled).is_some() {
                return Err(Error::InvalidRequest);
            }
        }
        self.request(Method::PATCH, "/rules/disable", Some(json!(patch)))
            .await?;
        Ok(())
    }

    /// # Errors
    /// Reports request or snapshot decoding errors.
    pub async fn connections(&self) -> Result<Connections> {
        wire::connections(&self.request(Method::GET, "/connections", None).await?)
    }

    /// # Errors
    /// Reports request failures. Never falls back to closing all connections.
    pub async fn close_connection(&self, id: ConnectionId) -> Result<()> {
        self.request(Method::DELETE, &format!("/connections/{id}"), None)
            .await?;
        Ok(())
    }

    /// # Errors
    /// Reports transport, deadline, size or HTTP errors.
    pub async fn close_all_connections(&self) -> Result<()> {
        self.request(Method::DELETE, "/connections", None).await?;
        Ok(())
    }

    /// # Errors
    /// Reports transport, deadline, size or HTTP errors.
    pub async fn gc(&self) -> Result<()> {
        self.request(Method::PUT, "/debug/gc", None).await?;
        Ok(())
    }

    /// # Errors
    /// Reports transport, deadline, size or HTTP errors.
    pub async fn flush_dns_cache(&self) -> Result<()> {
        self.request(Method::POST, "/cache/dns/flush", None).await?;
        Ok(())
    }

    /// Only call after the supervisor has established cache health (P-010).
    ///
    /// # Errors
    /// Reports transport, deadline, size or HTTP errors.
    pub async fn flush_fakeip_cache(&self) -> Result<()> {
        self.request(Method::POST, "/cache/fakeip/flush", None)
            .await?;
        Ok(())
    }

    /// # Errors
    /// Reports request or answer decoding errors.
    pub async fn dns_query(&self, name: &str, record_type: DnsRecordType) -> Result<DnsResponse> {
        let kind = json!(record_type);
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("name", name)
            .append_pair("type", kind.as_str().ok_or(Error::InvalidRequest)?)
            .finish();
        wire::dns(
            &self
                .request(Method::GET, &format!("/dns/query?{query}"), None)
                .await?,
        )
    }
}
