//! Deterministic, memory-only fixtures. No DNS, sockets or process enumeration.
use mihomo_backend::controller::{
    Connection, ConnectionId, Connections, LogEntry, LogSeverity, Network, Rule,
};
use std::net::Ipv4Addr;

pub(crate) fn rules() -> Vec<Rule> {
    let rows = [
        ("DOMAIN-SUFFIX", "github.com", "自动选择"),
        ("DOMAIN-KEYWORD", "google", "手动选择"),
        ("DOMAIN", "api.spotify.com", "流媒体"),
        ("GEOSITE", "category-ads-all", "REJECT"),
        ("IP-CIDR", "192.168.0.0/16", "DIRECT"),
        ("PROCESS-NAME", "Code.exe", "自动选择"),
        ("GEOIP", "CN", "DIRECT"),
        ("DST-PORT", "853", "REJECT"),
        ("DOMAIN-SUFFIX", "apple.com", "DIRECT"),
        ("DOMAIN", "update.microsoft.com", "DIRECT"),
        ("DOMAIN-SUFFIX", "youtube.com", "流媒体"),
        ("DOMAIN-SUFFIX", "netflix.com", "流媒体"),
        ("DOMAIN-SUFFIX", "nflxvideo.net", "流媒体"),
        ("DOMAIN-SUFFIX", "disneyplus.com", "流媒体"),
        ("PROCESS-NAME", "Spotify.exe", "流媒体"),
        ("PROCESS-NAME", "steam.exe", "DIRECT"),
        ("PROCESS-NAME", "OneDrive.exe", "自动选择"),
        ("DOMAIN-KEYWORD", "doubleclick", "REJECT"),
        ("DOMAIN-SUFFIX", "example.org", "手动选择"),
        ("GEOSITE", "microsoft", "DIRECT"),
        ("GEOSITE", "telegram", "自动选择"),
        ("DOMAIN-SUFFIX", "wikipedia.org", "自动选择"),
        ("DOMAIN-SUFFIX", "wikimedia.org", "自动选择"),
        ("DOMAIN-SUFFIX", "rust-lang.org", "自动选择"),
        ("DOMAIN-SUFFIX", "crates.io", "自动选择"),
        ("DOMAIN-SUFFIX", "npmjs.org", "自动选择"),
        ("DOMAIN-SUFFIX", "docker.io", "自动选择"),
        ("DOMAIN-SUFFIX", "gitlab.com", "自动选择"),
        ("DOMAIN-SUFFIX", "cloudflare.com", "自动选择"),
        ("DOMAIN", "dns.google", "手动选择"),
        ("DOMAIN", "one.one.one.one", "自动选择"),
        ("DOMAIN-SUFFIX", "icloud.com", "DIRECT"),
        ("DOMAIN-SUFFIX", "office.com", "DIRECT"),
        ("DOMAIN-SUFFIX", "windowsupdate.com", "DIRECT"),
        ("DOMAIN-SUFFIX", "bilibili.com", "DIRECT"),
        ("DOMAIN-SUFFIX", "qq.com", "DIRECT"),
        ("DOMAIN-SUFFIX", "taobao.com", "DIRECT"),
        ("DOMAIN-SUFFIX", "jd.com", "DIRECT"),
        ("DOMAIN-SUFFIX", "zhihu.com", "DIRECT"),
        ("DOMAIN-SUFFIX", "lan", "DIRECT"),
        ("IP-CIDR", "10.0.0.0/8", "DIRECT"),
        ("IP-CIDR", "172.16.0.0/12", "DIRECT"),
        ("IP-CIDR", "127.0.0.0/8", "DIRECT"),
        ("DST-PORT", "22", "手动选择"),
        ("GEOSITE", "private", "DIRECT"),
        ("GEOIP", "JP", "自动选择"),
        ("GEOSITE", "geolocation-!cn", "自动选择"),
        ("MATCH", "", "手动选择"),
    ];
    (1..)
        .zip(rows)
        .map(|(index, (kind, payload, target))| Rule {
            index,
            kind: kind.into(),
            payload: payload.into(),
            target: target.into(),
            disabled: matches!(index, 3 | 8 | 17 | 25 | 34 | 42),
        })
        .collect()
}
pub(super) const START: u64 = 1_798_973_700_000;
const HOSTS: [(&str, &str); 12] = [
    ("github.com", "chrome.exe"),
    ("api.spotify.com", "spotify.exe"),
    ("marketplace.visualstudio.com", "code.exe"),
    ("dns.google", "svchost.exe"),
    ("i.ytimg.com", "msedge.exe"),
    ("registry.npmjs.org", "node.exe"),
    ("login.microsoftonline.com", "OneDrive.exe"),
    ("static.crates.io", "cargo.exe"),
    ("", "System"),
    ("images.apple.com", "chrome.exe"),
    ("gateway.discord.gg", "Discord.exe"),
    ("video.example.org", "msedge.exe"),
];
pub(crate) fn connections() -> Connections {
    let connections = (1_u8..)
        .zip(HOSTS)
        .map(|(index, (host, process))| {
            let direct = matches!(index, 7 | 9 | 10);
            let number = u64::from(index);
            let (rule, payload) = match index {
                2 => ("RuleSet", "spotify-media"),
                4 => ("RuleSet", "google"),
                5 => ("DomainSuffix", "ytimg.com"),
                7 | 9 | 10 => ("GeoIP", "cn"),
                8 => ("Match", ""),
                _ => ("DomainSuffix", host),
            };
            Connection {
                id: ConnectionId::from_u128(u128::from(index)),
                network: if matches!(index, 2 | 4 | 5 | 12) {
                    Network::Udp
                } else {
                    Network::Tcp
                },
                source: Some((Ipv4Addr::LOCALHOST, 51800 + u16::from(index)).into()),
                destination_ip: Some(Ipv4Addr::new(192, 0, 2, index).into()),
                destination_port: if index == 4 { 53 } else { 443 },
                host: (!host.is_empty()).then(|| host.into()),
                process: Some(format!(r"C:\Program Files\Apps\{process}")),
                started_at_unix_ms: START - number * 3000,
                upload_bytes: 312_803 / number,
                download_bytes: 23_562_000 / number.pow(2),
                chains: if direct {
                    vec!["DIRECT".into()]
                } else if matches!(index, 2 | 5 | 12) {
                    vec!["东京 · Tokyo 01".into(), "流媒体".into()]
                } else {
                    vec!["香港 · Victoria".into(), "自动选择".into()]
                },
                rule: rule.into(),
                rule_payload: payload.into(),
            }
        })
        .collect();
    Connections {
        upload_total_bytes: 1_829_500,
        download_total_bytes: 63_528_000,
        connections,
    }
}
pub(super) fn initial() -> Connections {
    let mut data = connections();
    for i in 3..6 {
        let mut flow = data.connections[i].clone();
        flow.id = ConnectionId::from_u128(flow.id.as_u128() + 100);
        flow.started_at_unix_ms -= 45_000;
        data.connections.push(flow);
    }
    data
}

pub(super) fn tick(data: &mut Connections, at: u64) {
    if at == START {
        data.connections.truncate(HOSTS.len());
    } else if at > START
        && (at - START).is_multiple_of(6000)
        && let Some(flow) = data
            .connections
            .iter_mut()
            .min_by_key(|f| f.started_at_unix_ms)
    {
        flow.id = ConnectionId::from_u128(u128::from(at));
        flow.started_at_unix_ms = at;
        flow.upload_bytes = 0;
        flow.download_bytes = 0;
    }
    for flow in &mut data.connections {
        let step = (flow.id.as_u128() * 7 + u128::from(at / 1000)) % 13;
        let wave = u64::try_from(step).unwrap_or(12);
        let down = wave.pow(3) * 1375;
        let up = wave * 987;
        flow.download_bytes += down;
        flow.upload_bytes += up;
        data.download_total_bytes += down;
        data.upload_total_bytes += up;
    }
}
pub(crate) fn log(index: u64) -> LogEntry {
    let (host, process) = HOSTS[usize::try_from(index % 12).unwrap_or_default()];
    let host = if host.is_empty() { "192.0.2.9" } else { host };
    let (severity, payload) = match index % 6 {
        0 => (LogSeverity::Debug, format!("[DNS] cache hit for {host}")),
        1 => (
            LogSeverity::Info,
            format!("[TCP] {process} → {host}:443 via DIRECT"),
        ),
        2 => (
            LogSeverity::Error,
            format!("[TCP] dial {host}:443 failed · timeout"),
        ),
        3 => (LogSeverity::Info, format!("[UDP] {host}:53 via 自动选择")),
        4 => (
            LogSeverity::Warning,
            format!("[DNS] {host} · retry via fallback"),
        ),
        _ => (
            LogSeverity::Info,
            format!("[TCP] {host}:443 via 香港 · Victoria"),
        ),
    };
    LogEntry {
        received_at_unix_ms: START + index * 2400,
        severity,
        payload,
    }
}
