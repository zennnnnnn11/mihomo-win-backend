use crate::{
    AppContainerId, Backend, LoopbackEntry, Result, WinInetBackend,
    config::RoutingMode,
    controller::{
        ConnectionId, Connections, CoreVersion, DnsRecordType, DnsResponse, Proxy, ProxyGroup,
        ProxyProvider, Rule, RuleChange, RuleProvider,
    },
    update::{Asset, UpdateProgress},
    windows::FirewallStatus,
};
use mihomo_contract::ipc::{Request, Response, SessionError};
use std::{collections::BTreeMap, num::NonZeroU32};

// Session checks the variant and request ID before any extraction.
macro_rules! query {
    ($name:ident, $req:ident, $response:ident, $ty:ty) => {
        #[doc = " # Errors\n Returns transport, protocol or service errors."]
        pub async fn $name(&self) -> Result<$ty> {
            match self.rpc.call(Request::$req).await? {
                Response::$response(value) => Ok(value),
                _ => Err(SessionError::WrongResponse.into()),
            }
        }
    };
}

impl<B: WinInetBackend + Clone> Backend<B> {
    query!(
        capabilities,
        GetCapabilities,
        Capabilities,
        crate::Capabilities
    );
    query!(core_version, GetCoreVersion, CoreVersion, CoreVersion);
    query!(proxies, GetProxies, Proxies, Vec<Proxy>);
    query!(groups, GetGroups, Groups, Vec<ProxyGroup>);
    query!(
        proxy_providers,
        GetProxyProviders,
        ProxyProviders,
        Vec<ProxyProvider>
    );
    query!(
        rule_providers,
        GetRuleProviders,
        RuleProviders,
        Vec<RuleProvider>
    );
    query!(rules, GetRules, Rules, Vec<Rule>);
    query!(connections, GetConnections, Connections, Connections);
    query!(
        firewall_status,
        GetFirewallStatus,
        FirewallStatus,
        FirewallStatus
    );
    query!(
        apply_firewall,
        ApplyFirewall,
        FirewallStatus,
        FirewallStatus
    );
    query!(
        remove_firewall,
        RemoveFirewall,
        FirewallStatus,
        FirewallStatus
    );
    query!(
        update_status,
        GetUpdateStatus,
        UpdateStatus,
        Option<UpdateProgress>
    );

    async fn apply(&self, request: Request) -> Result<()> {
        self.rpc.call(request).await?;
        Ok(())
    }

    /// # Errors
    /// Reports unknown rule providers and refresh failures.
    pub async fn update_rule_provider(&self, name: String) -> Result<()> {
        self.apply(Request::UpdateRuleProvider { name }).await
    }

    /// # Errors
    /// Reports unknown proxy providers and refresh failures.
    pub async fn update_proxy_provider(&self, name: String) -> Result<()> {
        self.apply(Request::UpdateProxyProvider { name }).await
    }

    /// # Errors
    /// Reports unknown proxy providers and health check failures.
    pub async fn healthcheck_proxy_provider(&self, name: String) -> Result<()> {
        self.apply(Request::HealthcheckProxyProvider { name }).await
    }

    /// # Errors
    /// Reports unavailable debug routes and controller failures.
    pub async fn run_core_gc(&self) -> Result<()> {
        self.apply(Request::RunCoreGc).await
    }

    /// # Errors
    /// Reports rejected selections and communication failures.
    pub async fn select_proxy(&self, group: String, proxy: String) -> Result<()> {
        self.apply(Request::SelectProxy { group, proxy }).await
    }

    /// # Errors
    /// Reports rejected groups and communication failures.
    pub async fn unfix_proxy(&self, group: String) -> Result<()> {
        self.apply(Request::UnfixProxy { group }).await
    }

    /// # Errors
    /// Returns service and transport errors, including unavailable measurements.
    pub async fn test_proxy_delay(&self, proxy: String) -> Result<NonZeroU32> {
        let probe = self.data.settings()?.delay_probe;
        match self
            .rpc
            .call(Request::TestProxyDelay { proxy, probe })
            .await?
        {
            Response::ProxyDelay { delay_ms } => Ok(delay_ms),
            _ => Err(SessionError::WrongResponse.into()),
        }
    }

    /// # Errors
    /// Reports rejected probes and communication failures.
    pub async fn test_group_delay(
        &self,
        group: String,
        keep_fixed: bool,
    ) -> Result<BTreeMap<String, Option<NonZeroU32>>> {
        let probe = self.data.settings()?.delay_probe;
        match self
            .rpc
            .call(Request::TestGroupDelay {
                group,
                keep_fixed,
                probe,
            })
            .await?
        {
            Response::GroupDelay { delays_ms } => Ok(delays_ms),
            _ => Err(SessionError::WrongResponse.into()),
        }
    }

    /// # Errors
    /// Reports failed live changes or a failure to persist the confirmed mode.
    pub async fn set_routing_mode(&self, mode: RoutingMode) -> Result<()> {
        self.change_live_mode(mode, self.data.lease()?).await
    }

    pub(crate) async fn change_live_mode(
        &self,
        mode: RoutingMode,
        _lease: std::fs::File,
    ) -> Result<()> {
        self.apply(Request::SetRoutingMode { mode }).await?;
        self.data
            .edit(|s| {
                s.runtime.mode = mode;
                Ok(())
            })
            .map_err(|e| crate::Error::RoutingModeSave(Box::new(e)))?;
        Ok(())
    }

    /// # Errors
    /// Reports duplicate or stale rule indexes and RPC errors.
    pub async fn set_rules_disabled(&self, changes: Vec<RuleChange>) -> Result<()> {
        self.apply(Request::SetRulesDisabled { changes }).await
    }

    /// # Errors
    /// Reports single-flow closure failures without broadening the request.
    pub async fn close_connection(&self, id: ConnectionId) -> Result<()> {
        self.apply(Request::CloseConnection { id }).await
    }

    /// # Errors
    /// Returns RPC errors for the explicit close-all request.
    pub async fn close_all_connections(&self) -> Result<()> {
        self.apply(Request::CloseAllConnections).await
    }

    /// # Errors
    /// Returns RPC errors for the live DNS flush.
    pub async fn flush_dns_cache(&self) -> Result<()> {
        self.apply(Request::FlushDnsCache).await
    }

    /// # Errors
    /// Reports rejected or failed cache operations.
    pub async fn flush_fakeip_cache(&self) -> Result<()> {
        self.apply(Request::FlushFakeIpCache).await
    }

    /// # Errors
    /// Reports invalid names, DNS service errors and transport failures.
    pub async fn dns_query(&self, name: String, record_type: DnsRecordType) -> Result<DnsResponse> {
        match self
            .rpc
            .call(Request::DnsQuery { name, record_type })
            .await?
        {
            Response::DnsResult(result) => Ok(result),
            _ => Err(SessionError::WrongResponse.into()),
        }
    }

    /// # Errors
    /// Reports enumeration and communication failures.
    pub async fn list_uwp_loopback(&self) -> Result<Vec<LoopbackEntry>> {
        self.rpc.list().await
    }

    /// # Errors
    /// Rejects expired IDs and reports authorization or communication failures.
    pub async fn set_uwp_loopback(&self, id: AppContainerId, exempt: bool) -> Result<()> {
        self.rpc.exempt(id, exempt).await
    }

    /// Queue a catalog entry. Poll [`Self::update_status`] for completion.
    /// # Errors
    /// Reports policy, queue and communication failures.
    pub async fn trigger_update(&self, asset: Asset) -> Result<()> {
        self.apply(Request::TriggerUpdate { asset }).await
    }
}
