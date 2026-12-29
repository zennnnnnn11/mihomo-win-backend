use crate::policy::DelayProbe;
use mihomo_contract::{
    controller::{Rule, RuleChange},
    ipc::{ErrorCode as Error, Request, Response},
};
use mihomo_controller::{Client, Connector, ControllerError};
use std::{collections::HashSet, time::Duration};

pub(crate) type Rpc = Result<Response, Error>;

fn check_rules(current: &[Rule], changes: &[RuleChange]) -> Result<(), Error> {
    let mut available: HashSet<_> = current.iter().map(|r| r.index).collect();
    if changes.is_empty() || changes.iter().any(|c| !available.remove(&c.index)) {
        return Err(Error::InvalidRequest);
    }
    Ok(())
}

fn valid_dns(name: &str) -> bool {
    let name = name.strip_suffix('.').unwrap_or(name);
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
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

/// Runs on the lifecycle actor, including the snapshot immediately preceding a mutation.
pub(crate) async fn dispatch<C: Connector>(
    client: &Client<C>,
    probe: &DelayProbe,
    request: Request,
) -> Rpc {
    let map = |err| map_error(&err);
    let duration = Duration::from_millis(probe.timeout_ms.into());
    let expected = probe.expected_status.to_string();
    match request {
        Request::GetCoreVersion => {
            return Ok(Response::CoreVersion(client.version().await.map_err(map)?));
        }
        Request::GetProxies => return Ok(Response::Proxies(client.proxies().await.map_err(map)?)),
        Request::GetGroups => return Ok(Response::Groups(client.groups().await.map_err(map)?)),
        Request::SelectProxy { group, proxy } => {
            if !client
                .groups()
                .await
                .map_err(map)?
                .iter()
                .any(|g| g.name == group && g.members.contains(&proxy))
            {
                return Err(Error::InvalidRequest);
            }
            client.select_proxy(&group, &proxy).await.map_err(map)?;
        }
        Request::UnfixProxy { group } => {
            group_exists(client, &group).await?;
            client.unfix_proxy(&group).await.map_err(map)?;
        }
        Request::TestProxyDelay { proxy } => {
            if !client
                .proxies()
                .await
                .map_err(map)?
                .iter()
                .any(|p| p.name == proxy)
            {
                return Err(Error::InvalidRequest);
            }
            return Ok(Response::ProxyDelay {
                delay_ms: client
                    .test_proxy_delay(&proxy, &probe.url, duration, Some(&expected))
                    .await
                    .map_err(map)?,
            });
        }
        Request::TestGroupDelay { group, keep_fixed } => {
            group_exists(client, &group).await?;
            return Ok(Response::GroupDelay {
                delays_ms: client
                    .test_group_delay(&group, &probe.url, duration, Some(&expected), keep_fixed)
                    .await
                    .map_err(map)?,
            });
        }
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

async fn group_exists<C: Connector>(client: &Client<C>, name: &str) -> Result<(), Error> {
    if client
        .groups()
        .await
        .map_err(|err| map_error(&err))?
        .iter()
        .any(|g| g.name == name)
    {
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
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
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

    #[test]
    fn reject_unknown_or_duplicate_rule_indexes() {
        let rules = [Rule {
            index: 42,
            kind: String::new(),
            payload: String::new(),
            target: String::new(),
            disabled: false,
        }];
        let change = |index| RuleChange {
            index,
            disabled: true,
        };
        assert!(check_rules(&rules, &[change(42)]).is_ok());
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
