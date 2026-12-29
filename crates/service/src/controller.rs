use crate::policy::DelayProbe;
use mihomo_contract::{
    controller::{DelayProbeOverride, Rule, RuleChange, valid_dns},
    ipc::{ErrorCode as Error, Request, Response},
};
use mihomo_controller::{Client, Connector, ControllerError};
use std::{collections::HashSet, time::Duration};

pub(crate) type Rpc = Result<Response, Error>;

fn check_rules(current: &[Rule], changes: &[RuleChange]) -> Result<(), Error> {
    if changes.is_empty() || changes.len() > current.len() {
        return Err(Error::InvalidRequest);
    }
    // Keep memory proportional to the patch, even for large rule catalogs.
    let mut pending: HashSet<_> = changes.iter().map(|c| c.index).collect();
    if pending.len() != changes.len() {
        return Err(Error::InvalidRequest);
    }
    for rule in current {
        if pending.remove(&rule.index) && pending.is_empty() {
            return Ok(());
        }
    }
    Err(Error::InvalidRequest)
}

fn map_error(err: &ControllerError) -> Error {
    crate::diagnostics::report("controller request", err);
    match err {
        ControllerError::InvalidRequest => Error::InvalidRequest,
        ControllerError::TooLarge => Error::ResponseTooLarge,
        ControllerError::Timeout => Error::Timeout,
        _ => Error::CoreFailure,
    }
}

// Only the debug router mounts /debug/gc on v1.19.36.
fn gc_error(err: &ControllerError) -> Error {
    match err {
        ControllerError::Status(code) if matches!(code.as_u16(), 404 | 405) => {
            Error::CoreGcUnavailable
        }
        _ => map_error(err),
    }
}

/// Runs on the lifecycle actor, including the snapshot immediately preceding a mutation.
pub(crate) async fn dispatch<C: Connector>(
    client: &Client<C>,
    policy: &DelayProbe,
    request: Request,
) -> Rpc {
    let map = |err| map_error(&err);

    match request {
        Request::GetCoreVersion => {
            return Ok(Response::CoreVersion(client.version().await.map_err(map)?));
        }
        Request::GetProxies => return Ok(Response::Proxies(client.proxies().await.map_err(map)?)),
        Request::GetGroups => return Ok(Response::Groups(client.groups().await.map_err(map)?)),
        Request::SelectProxy { group, proxy } => {
            check_member(&client.groups().await.map_err(map)?, |g| {
                g.name == group && g.members.contains(&proxy)
            })?;
            client.select_proxy(&group, &proxy).await.map_err(map)?;
        }
        Request::UnfixProxy { group } => {
            check_member(&client.groups().await.map_err(map)?, |g| g.name == group)?;
            client.unfix_proxy(&group).await.map_err(map)?;
        }
        Request::TestProxyDelay { proxy, probe } => {
            let (url, timeout) = resolve_probe(policy, &probe)?;
            let expected = policy.expected_status.to_string();
            check_member(&client.proxies().await.map_err(map)?, |p| p.name == proxy)?;
            let delay_ms = client
                .test_proxy_delay(&proxy, url, timeout, Some(&expected))
                .await
                .map_err(map)?;
            return Ok(Response::ProxyDelay { delay_ms });
        }
        Request::TestGroupDelay {
            group,
            keep_fixed,
            probe,
        } => {
            let (url, timeout) = resolve_probe(policy, &probe)?;
            let expected = policy.expected_status.to_string();
            check_member(&client.groups().await.map_err(map)?, |g| g.name == group)?;
            let delays_ms = client
                .test_group_delay(&group, url, timeout, Some(&expected), keep_fixed)
                .await
                .map_err(map)?;
            return Ok(Response::GroupDelay { delays_ms });
        }
        Request::GetRuleProviders => {
            let providers = client.rule_providers().await.map_err(map)?;
            return Ok(Response::RuleProviders(providers));
        }
        Request::UpdateRuleProvider { name } => {
            check_member(&client.rule_providers().await.map_err(map)?, |p| {
                p.name == name
            })?;
            client.update_rule_provider(&name).await.map_err(map)?;
        }
        Request::GetProxyProviders => {
            let providers = client.proxy_providers().await.map_err(map)?;
            return Ok(Response::ProxyProviders(providers));
        }
        Request::UpdateProxyProvider { name } => {
            proxy_provider_exists(client, &name).await?;
            client.update_proxy_provider(&name).await.map_err(map)?;
        }
        Request::HealthcheckProxyProvider { name } => {
            proxy_provider_exists(client, &name).await?;
            client
                .healthcheck_proxy_provider(&name)
                .await
                .map_err(map)?;
        }
        Request::RunCoreGc => client.gc().await.map_err(|e| gc_error(&e))?,
        Request::SetRoutingMode { mode } => client.set_routing_mode(mode).await.map_err(map)?,
        Request::GetRules => return Ok(Response::Rules(client.rules().await.map_err(map)?)),
        Request::SetRulesDisabled { changes } => {
            check_rules(&client.rules().await.map_err(map)?, &changes)?;
            client.set_rules_disabled(&changes).await.map_err(map)?;
        }
        Request::GetConnections => {
            return Ok(Response::Connections(
                client.connections().await.map_err(map)?,
            ));
        }
        Request::CloseConnection { id } => client.close_connection(id).await.map_err(map)?,
        Request::CloseAllConnections => client.close_all_connections().await.map_err(map)?,
        Request::FlushDnsCache => client.flush_dns_cache().await.map_err(map)?,
        Request::FlushFakeIpCache => {
            client.version().await.map_err(map)?;
            client.flush_fakeip_cache().await.map_err(map)?;
        }
        Request::DnsQuery { name, record_type } if valid_dns(&name) => {
            return Ok(Response::DnsResult(
                client.dns_query(&name, record_type).await.map_err(map)?,
            ));
        }
        _ => return Err(Error::InvalidRequest),
    }
    Ok(Response::Applied)
}

async fn proxy_provider_exists<C: Connector>(client: &Client<C>, name: &str) -> Result<(), Error> {
    let providers = client.proxy_providers().await.map_err(|e| map_error(&e))?;
    check_member(&providers, |p| p.name == name)
}

fn resolve_probe<'a>(
    policy: &'a DelayProbe,
    custom: &'a DelayProbeOverride,
) -> Result<(&'a str, Duration), Error> {
    if !custom.is_valid() {
        return Err(Error::InvalidRequest);
    }
    let url = custom.url.as_deref().unwrap_or(&policy.url);
    let ms = custom.timeout_ms.unwrap_or(policy.timeout_ms);
    Ok((url, Duration::from_millis(ms.into())))
}

fn check_member<T>(items: &[T], matches: impl Fn(&T) -> bool) -> Result<(), Error> {
    if items.iter().any(matches) {
        Ok(())
    } else {
        Err(Error::InvalidRequest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};
    use tokio::sync::mpsc;

    struct Pipes(mpsc::Sender<DuplexStream>);

    impl Connector for Pipes {
        type Stream = DuplexStream;
        async fn connect(&self) -> std::io::Result<Self::Stream> {
            let (client, server) = duplex(4096);
            self.0.send(server).await.map_err(std::io::Error::other)?;
            Ok(client)
        }
    }

    async fn exchange(server: DuplexStream, method: &str, body: &str) {
        respond(server, method, "200 OK", body).await;
    }

    async fn respond(server: DuplexStream, method: &str, status: &str, body: &str) {
        let mut io = BufReader::new(server);
        let mut line = String::new();
        io.read_line(&mut line).await.unwrap();
        assert_eq!(line, format!("{method} HTTP/1.1\r\n"));
        loop {
            line.clear();
            assert_ne!(io.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        io.write_all(response.as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn patch_uses_current_snapshot_and_cache_flush_requires_health() {
        let (tx, mut rx) = mpsc::channel(1);
        let client = Client::named_pipe(Pipes(tx));
        let probe = DelayProbe::default();
        let update = || Request::SetRulesDisabled {
            changes: vec![RuleChange {
                index: 2,
                disabled: true,
            }],
        };
        let server = async {
            exchange(
                rx.recv().await.unwrap(),
                "GET /rules",
                r#"{"rules":[{"index":2,"type":"Match","payload":"","proxy":"DIRECT"}]}"#,
            )
            .await;
            exchange(rx.recv().await.unwrap(), "PATCH /rules/disable", "").await;
            exchange(rx.recv().await.unwrap(), "GET /rules", r#"{"rules":[]}"#).await;
            exchange(rx.recv().await.unwrap(), "GET /version", "invalid").await;
        };
        let calls = async {
            assert_eq!(
                dispatch(&client, &probe, update()).await,
                Ok(Response::Applied)
            );
            assert_eq!(
                dispatch(&client, &probe, update()).await,
                Err(Error::InvalidRequest)
            );
            assert_eq!(
                dispatch(&client, &probe, Request::FlushFakeIpCache).await,
                Err(Error::CoreFailure)
            );
        };
        tokio::join!(server, calls);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn provider_mutations_require_matching_live_catalogs() {
        let (tx, mut rx) = mpsc::channel(1);
        let client = Client::named_pipe(Pipes(tx));
        let policy = DelayProbe::default();
        let rules =
            r#"{"providers":{"r":{"vehicleType":"HTTP","behavior":"Domain","ruleCount":1}}}"#;
        let proxies = r#"{"providers":{"p":{"vehicleType":"HTTP","proxies":[]},"g":{"vehicleType":"Compatible"}}}"#;
        let server = async {
            for (catalog, data, action) in [
                ("GET /providers/rules", rules, "PUT /providers/rules/r"),
                ("GET /providers/rules", rules, ""),
                (
                    "GET /providers/proxies",
                    proxies,
                    "PUT /providers/proxies/p",
                ),
                (
                    "GET /providers/proxies",
                    proxies,
                    "GET /providers/proxies/p/healthcheck",
                ),
                ("GET /providers/proxies", proxies, ""),
                ("GET /providers/proxies", proxies, ""),
            ] {
                exchange(rx.recv().await.unwrap(), catalog, data).await;
                if !action.is_empty() {
                    respond(rx.recv().await.unwrap(), action, "204 No Content", "").await;
                }
            }
        };
        let calls = async {
            let run = |req| dispatch(&client, &policy, req);
            let update = |name: &str| Request::UpdateRuleProvider { name: name.into() };
            let refresh = |name: &str| Request::UpdateProxyProvider { name: name.into() };
            let check = |name: &str| Request::HealthcheckProxyProvider { name: name.into() };
            assert_eq!(run(update("r")).await, Ok(Response::Applied));
            assert_eq!(run(update("p")).await, Err(Error::InvalidRequest));
            assert_eq!(run(refresh("p")).await, Ok(Response::Applied));
            assert_eq!(run(check("p")).await, Ok(Response::Applied));
            assert_eq!(run(check("g")).await, Err(Error::InvalidRequest));
            assert_eq!(run(refresh("missing")).await, Err(Error::InvalidRequest));
        };
        tokio::join!(server, calls);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn probe_overrides_cannot_change_expected_status_or_bypass_validation() {
        let (tx, mut rx) = mpsc::channel(1);
        let client = Client::named_pipe(Pipes(tx));
        let policy = DelayProbe {
            url: "https://x".into(),
            timeout_ms: 1234,
            expected_status: 202,
        };
        let group = |probe| Request::TestGroupDelay {
            group: "g".into(),
            keep_fixed: true,
            probe,
        };
        let proxy = |probe| Request::TestProxyDelay {
            proxy: "p".into(),
            probe,
        };
        for bad in [
            DelayProbeOverride {
                url: Some("http://user@host".into()),
                timeout_ms: None,
            },
            DelayProbeOverride {
                url: None,
                timeout_ms: Some(30_001),
            },
        ] {
            for request in [proxy(bad.clone()), group(bad)] {
                assert_eq!(
                    dispatch(&client, &policy, request).await,
                    Err(Error::InvalidRequest)
                );
            }
        }
        assert!(rx.try_recv().is_err());
        let calls = async {
            let run = |req| dispatch(&client, &policy, req);
            let custom = DelayProbeOverride {
                url: Some("https://y".into()),
                timeout_ms: None,
            };
            assert!(matches!(
                run(proxy(custom)).await,
                Ok(Response::ProxyDelay { .. })
            ));
            let custom = DelayProbeOverride {
                url: None,
                timeout_ms: Some(30_000),
            };
            assert!(matches!(
                run(group(custom)).await,
                Ok(Response::GroupDelay { .. })
            ));
            assert_eq!(
                resolve_probe(&policy, &DelayProbeOverride::default()).unwrap(),
                ("https://x", Duration::from_millis(1234))
            );
        };
        let server = async {
            exchange(
                rx.recv().await.unwrap(),
                "GET /proxies",
                r#"{"proxies":{"p":{"type":"SS","udp":true,"alive":true}}}"#,
            )
            .await;
            exchange(
                rx.recv().await.unwrap(),
                "GET /proxies/p/delay?url=https%3A%2F%2Fy&timeout=1234&expected=202",
                r#"{"delay":39}"#,
            )
            .await;
            exchange(
                rx.recv().await.unwrap(),
                "GET /group",
                r#"{"proxies":[{"name":"g","type":"Selector"}]}"#,
            )
            .await;
            exchange(
                rx.recv().await.unwrap(),
                "GET /group/g/delay?url=https%3A%2F%2Fx&timeout=30000&expected=202&keep-fixed=true",
                "{}",
            )
            .await;
        };
        tokio::join!(server, calls);
    }

    #[tokio::test]
    async fn gc_never_changes_log_level_when_debug_route_is_missing() {
        let (tx, mut rx) = mpsc::channel(1);
        let client = Client::named_pipe(Pipes(tx));
        let policy = DelayProbe::default();
        for (status, result) in [
            ("200 OK", Ok(Response::Applied)),
            ("404 Not Found", Err(Error::CoreGcUnavailable)),
            ("500 Internal Server Error", Err(Error::CoreFailure)),
        ] {
            let server =
                async { respond(rx.recv().await.unwrap(), "PUT /debug/gc", status, "").await };
            let (reply, ()) = tokio::join!(dispatch(&client, &policy, Request::RunCoreGc), server);
            assert_eq!(reply, result);
        }
    }

    #[test]
    fn reject_unknown_or_duplicate_rule_indexes() {
        let rules = [42, 5, 72].map(|index| Rule {
            index,
            kind: String::new(),
            payload: String::new(),
            target: String::new(),
            disabled: false,
        });
        let change = |index| RuleChange {
            index,
            disabled: true,
        };
        assert!(check_rules(&rules, &[change(42)]).is_ok());
        assert!(check_rules(&rules, &[change(72), change(42)]).is_ok());
        for changes in [
            vec![],
            vec![change(0)],
            vec![change(42), change(42)],
            vec![change(42), change(43)],
        ] {
            assert_eq!(check_rules(&rules, &changes), Err(Error::InvalidRequest));
        }
    }
}
