//! Mihomo v1.19.36 JSON. Keep upstream names and nullability out of IPC.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    net::SocketAddr,
    num::NonZeroU32,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Deserialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    ControllerError as Error, Result,
    model::{
        Connection, ConnectionId, Connections, DnsAnswer, DnsResponse, GroupKind, LogEntry,
        LogSeverity, Memory, Network, Proxy, ProxyGroup, ProxyProvider, Rule, RuleProvider,
        SubscriptionUsage, Traffic,
    },
};

pub(crate) fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|_| Error::InvalidResponse)
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.is_empty())
}

#[derive(Deserialize)]
struct Proxies<T> {
    proxies: T,
}

#[derive(Deserialize)]
struct Adapter {
    name: Option<String>,
    #[serde(rename = "type")]
    protocol: String,
    udp: bool,
    alive: bool,
    history: Option<Vec<Delay>>,
}

#[derive(Deserialize)]
struct Delay {
    delay: u32,
}

pub(crate) fn proxies(bytes: &[u8]) -> Result<Vec<Proxy>> {
    let data: Proxies<BTreeMap<String, Adapter>> = decode(bytes)?;
    Ok(data
        .proxies
        .into_iter()
        .map(|(name, p)| Proxy {
            name: p.name.unwrap_or(name),
            protocol: p.protocol,
            udp: p.udp,
            alive: p.alive,
            delay_ms: p
                .history
                .and_then(|h| h.last().and_then(|d| NonZeroU32::new(d.delay))),
        })
        .collect())
}

#[derive(Deserialize)]
struct Group {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    all: Option<Vec<String>>,
    now: Option<String>,
    fixed: Option<String>,
}

fn group_order(group: &ProxyGroup) -> (u8, &str) {
    let rank = if group.name == "GLOBAL" {
        2
    } else {
        match group.kind {
            GroupKind::Selector => 0,
            GroupKind::UrlTest
            | GroupKind::Fallback
            | GroupKind::LoadBalance
            | GroupKind::Relay
            | GroupKind::Smart
            | GroupKind::Other => 1,
        }
    };
    (rank, &group.name)
}

pub(crate) fn groups(bytes: &[u8]) -> Result<Vec<ProxyGroup>> {
    let data: Proxies<Option<Vec<Group>>> = decode(bytes)?;
    let mut groups: Vec<_> = data
        .proxies
        .unwrap_or_default()
        .into_iter()
        .map(|g| ProxyGroup {
            name: g.name,
            kind: match g.kind.to_ascii_lowercase().as_str() {
                "selector" => GroupKind::Selector,
                "urltest" | "url-test" => GroupKind::UrlTest,
                "fallback" => GroupKind::Fallback,
                "loadbalance" | "load-balance" => GroupKind::LoadBalance,
                "relay" => GroupKind::Relay,
                "smart" => GroupKind::Smart,
                _ => GroupKind::Other,
            },
            members: g.all.unwrap_or_default(),
            selected: nonempty(g.now),
            fixed: nonempty(g.fixed),
        })
        .collect();
    // GET /group walks a Go map. Only the outer list is unordered (P-023).
    groups.sort_unstable_by(|a, b| group_order(a).cmp(&group_order(b)));
    Ok(groups)
}

#[derive(Deserialize)]
struct Providers<T> {
    // The map key is the name the controller actually resolves in the route.
    providers: BTreeMap<String, T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuleSet {
    vehicle_type: String,
    behavior: String,
    format: Option<String>,
    rule_count: u64,
    updated_at: Option<String>,
}

fn timestamp(value: Option<String>) -> Option<String> {
    nonempty(value).filter(|s| s != "0001-01-01T00:00:00Z")
}

pub(crate) fn rule_providers(bytes: &[u8]) -> Result<Vec<RuleProvider>> {
    Ok(decode::<Providers<RuleSet>>(bytes)?
        .providers
        .into_iter()
        .map(|(name, p)| RuleProvider {
            name,
            vehicle_type: p.vehicle_type,
            behavior: p.behavior,
            format: nonempty(p.format),
            rule_count: p.rule_count,
            updated_at: timestamp(p.updated_at),
        })
        .collect())
}

#[derive(Deserialize)]
struct Member {
    name: String,
}

// Upstream uses signed counters. A negative hint must never wrap into a quota.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Usage {
    #[serde(alias = "upload")]
    upload: Option<i64>,
    #[serde(alias = "download")]
    download: Option<i64>,
    #[serde(alias = "total")]
    total: Option<i64>,
    #[serde(alias = "expire")]
    expire: Option<i64>,
}

impl Usage {
    fn normalize(self) -> Option<SubscriptionUsage> {
        self.upload
            .or(self.download)
            .or(self.total)
            .or(self.expire)?;
        Some(SubscriptionUsage {
            upload: self.upload.unwrap_or_default().try_into().ok()?,
            download: self.download.unwrap_or_default().try_into().ok()?,
            total: self.total.unwrap_or_default().try_into().ok()?,
            expire: self.expire.unwrap_or_default().try_into().ok()?,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProxySet {
    vehicle_type: String,
    proxies: Option<Vec<Member>>,
    updated_at: Option<String>,
    subscription_info: Option<Usage>,
}

pub(crate) fn proxy_providers(bytes: &[u8]) -> Result<Vec<ProxyProvider>> {
    Ok(decode::<Providers<ProxySet>>(bytes)?
        .providers
        .into_iter()
        // Compatible providers wrap a group's static members. Update is a no-op.
        .filter(|(_, p)| !p.vehicle_type.eq_ignore_ascii_case("compatible"))
        .map(|(name, p)| ProxyProvider {
            name,
            vehicle_type: p.vehicle_type,
            proxies: p
                .proxies
                .unwrap_or_default()
                .into_iter()
                .map(|p| p.name)
                .collect(),
            updated_at: timestamp(p.updated_at),
            usage: p.subscription_info.and_then(Usage::normalize),
        })
        .collect())
}

pub(crate) fn delay(bytes: &[u8]) -> Result<NonZeroU32> {
    #[derive(Deserialize)]
    struct Probe {
        delay: Option<u32>,
    }
    decode::<Probe>(bytes)?
        .delay
        .and_then(NonZeroU32::new)
        .ok_or(Error::DelayUnavailable)
}

pub(crate) fn rules(bytes: &[u8]) -> Result<Vec<Rule>> {
    #[derive(Deserialize)]
    struct Extra {
        disabled: bool,
    }
    #[derive(Deserialize)]
    struct Item {
        index: u32,
        #[serde(rename = "type")]
        kind: String,
        payload: String,
        proxy: String,
        extra: Option<Extra>,
    }
    #[derive(Deserialize)]
    struct Rules {
        rules: Vec<Item>,
    }
    Ok(decode::<Rules>(bytes)?
        .rules
        .into_iter()
        .map(|r| Rule {
            index: r.index,
            kind: r.kind,
            payload: r.payload,
            target: r.proxy,
            disabled: r.extra.is_some_and(|e| e.disabled),
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Port<'a> {
    String(#[serde(borrow)] Cow<'a, str>),
    Numeric(u16),
}

impl Port<'_> {
    fn value(self) -> Option<u16> {
        match self {
            Self::String(port) => port.parse().ok(),
            Self::Numeric(port) => Some(port),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata<'a> {
    network: Network,
    #[serde(rename = "sourceIP", borrow)]
    source_ip: Option<Cow<'a, str>>,
    #[serde(borrow)]
    source_port: Option<Port<'a>>,
    #[serde(rename = "destinationIP", borrow)]
    destination_ip: Option<Cow<'a, str>>,
    #[serde(borrow)]
    destination_port: Port<'a>,
    host: Option<String>,
    process: Option<String>,
    process_path: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tracker<'a> {
    id: ConnectionId,
    #[serde(borrow)]
    metadata: Metadata<'a>,
    upload: u64,
    download: u64,
    #[serde(borrow)]
    start: Cow<'a, str>,
    chains: Option<Vec<String>>,
    #[serde(default)]
    rule: String,
    #[serde(default)]
    rule_payload: String,
}

impl Tracker<'_> {
    fn normalize(self) -> Result<Connection> {
        let meta = self.metadata;
        let source = meta
            .source_ip
            .and_then(|s| s.parse().ok())
            .zip(meta.source_port.and_then(Port::value))
            .map(|(ip, port)| SocketAddr::new(ip, port));
        let start =
            OffsetDateTime::parse(&self.start, &Rfc3339).map_err(|_| Error::InvalidResponse)?;
        Ok(Connection {
            id: self.id,
            network: meta.network,
            source,
            destination_ip: meta.destination_ip.and_then(|s| s.parse().ok()),
            destination_port: meta
                .destination_port
                .value()
                .ok_or(Error::InvalidResponse)?,
            host: nonempty(meta.host),
            process: nonempty(meta.process_path).or_else(|| nonempty(meta.process)),
            started_at_unix_ms: u64::try_from(start.unix_timestamp_nanos().div_euclid(1_000_000))
                .map_err(|_| Error::InvalidResponse)?,
            upload_bytes: self.upload,
            download_bytes: self.download,
            chains: self.chains.unwrap_or_default(),
            rule: self.rule,
            rule_payload: self.rule_payload,
        })
    }
}

pub(crate) fn connections(bytes: &[u8]) -> Result<Connections> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Snapshot<'a> {
        upload_total: u64,
        download_total: u64,
        #[serde(borrow)]
        connections: Option<Vec<Tracker<'a>>>,
    }
    let snapshot: Snapshot<'_> = decode(bytes)?;
    Ok(Connections {
        upload_total_bytes: snapshot.upload_total,
        download_total_bytes: snapshot.download_total,
        connections: snapshot
            .connections
            .unwrap_or_default()
            .into_iter()
            .map(Tracker::normalize)
            .collect::<Result<_>>()?,
    })
}

pub(crate) fn dns(bytes: &[u8]) -> Result<DnsResponse> {
    #[derive(Deserialize)]
    struct Answer {
        name: String,
        #[serde(rename = "type")]
        record_type: u16,
        #[serde(rename = "TTL")]
        ttl: u32,
        data: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Response {
        status: u16,
        answer: Option<Vec<Answer>>,
    }
    let response: Response = decode(bytes)?;
    Ok(DnsResponse {
        rcode: response.status,
        answers: response
            .answer
            .unwrap_or_default()
            .into_iter()
            .map(|rr| DnsAnswer {
                name: rr.name,
                record_type: rr.record_type,
                ttl_seconds: rr.ttl,
                data: rr.data,
            })
            .collect(),
    })
}

pub(crate) fn traffic(bytes: &[u8]) -> Result<Traffic> {
    #[derive(Deserialize)]
    struct Sample {
        up: u64,
        down: u64,
    }
    let sample: Sample = decode(bytes)?;
    Ok(Traffic {
        upload_bytes_per_second: sample.up,
        download_bytes_per_second: sample.down,
    })
}

pub(crate) fn memory(bytes: &[u8]) -> Result<Memory> {
    #[derive(Deserialize)]
    struct Sample {
        inuse: u64,
        oslimit: Option<u64>,
    }
    let sample: Sample = decode(bytes)?;
    Ok(Memory {
        in_use_bytes: sample.inuse,
        os_limit_bytes: sample.oslimit.filter(|v| *v != 0),
    })
}

pub(crate) fn log(bytes: &[u8]) -> Result<LogEntry> {
    #[derive(Deserialize)]
    struct Log {
        #[serde(rename = "type")]
        severity: LogSeverity,
        payload: String,
    }
    let log: Log = decode(bytes)?;
    let received_at_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .ok_or(Error::InvalidResponse)?;
    Ok(LogEntry {
        received_at_unix_ms,
        severity: log.severity,
        payload: log.payload,
    })
}
