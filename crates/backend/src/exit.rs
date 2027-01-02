//! Query public exit addresses through the confirmed mixed listener only.

use std::{
    net::{IpAddr, Ipv4Addr},
    num::NonZeroU16,
    sync::Once,
    time::Duration,
};

use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::{
    Client, ClientBuilder, Response, StatusCode,
    header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH},
};
use serde::Serialize;
use tokio::{
    net::TcpStream,
    time::{Instant, sleep, timeout},
};

use crate::{Error, Result};

pub(crate) const TIMEOUT: Duration = Duration::from_secs(6);
const PREFLIGHT_TIMEOUT: Duration = Duration::from_millis(500);
const STAGGER: Duration = Duration::from_millis(800);
const MAX_BODY: usize = 64 * 1024;

/// The first valid address reported through the running core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExitIp {
    pub ip: IpAddr,
    /// ISO 3166-1 alpha-2 code, when the provider returned an assigned code.
    pub country: Option<String>,
    pub source: &'static str,
    /// Total lookup time, including service confirmation and any earlier probes.
    pub elapsed_ms: u64,
}

#[derive(Clone, Copy)]
struct Source {
    name: &'static str,
    url: &'static str,
    format: Format,
}

#[derive(Clone, Copy)]
enum Format {
    Trace,
    Json { country: &'static str },
}

const SOURCES: [Source; 6] = [
    Source {
        name: "Cloudflare Trace",
        url: "https://www.cloudflare.com/cdn-cgi/trace",
        format: Format::Trace,
    },
    Source {
        name: "IP.SB",
        url: "https://api.ip.sb/geoip",
        format: Format::Json {
            country: "country_code",
        },
    },
    Source {
        name: "IPinfo",
        url: "https://ipinfo.io/json",
        format: Format::Json { country: "country" },
    },
    Source {
        name: "Country.is",
        url: "https://api.country.is",
        format: Format::Json { country: "country" },
    },
    Source {
        name: "GeoJS",
        url: "https://get.geojs.io/v1/ip/geo.json",
        format: Format::Json {
            country: "country_code",
        },
    },
    Source {
        name: "ident.me",
        url: "https://ident.me/json",
        format: Format::Json { country: "cc" },
    },
];

fn country_code(raw: &str) -> Option<String> {
    // An alphabetic pair can also be a provider sentinel or an unassigned code.
    const ASSIGNED: &str = "
        AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ
        BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ
        CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ
        DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR
        GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY
        HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP
        KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY
        MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ
        NA NC NE NF NG NI NL NO NP NR NU NZ OM
        PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW
        SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ
        TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ
        VA VC VE VG VI VN VU WF WS YE YT ZA ZM ZW";
    let raw = raw.trim();
    (raw.len() == 2
        && ASSIGNED
            .split_ascii_whitespace()
            .any(|code| code.eq_ignore_ascii_case(raw)))
    .then(|| raw.to_ascii_uppercase())
}

impl Format {
    fn parse(self, bytes: &[u8]) -> Option<(IpAddr, Option<String>)> {
        let json;
        let (ip, country) = match self {
            Self::Trace => {
                let trace = str::from_utf8(bytes).ok()?;
                let field = |prefix| trace.lines().find_map(|line| line.strip_prefix(prefix));
                (field("ip=")?, field("loc="))
            }
            Self::Json { country } => {
                json = serde_json::from_slice::<serde_json::Value>(bytes).ok()?;
                (
                    json.get("ip")?.as_str()?,
                    json.get(country).and_then(|value| value.as_str()),
                )
            }
        };
        Some((
            ip.trim().parse::<IpAddr>().ok()?.to_canonical(),
            country.and_then(country_code),
        ))
    }
}

fn client_builder(port: NonZeroU16) -> Result<ClientBuilder> {
    static TLS: Once = Once::new();
    TLS.call_once(|| {
        #[expect(
            deprecated,
            reason = "rustls 0.23.48 deprecated the workspace's ring provider"
        )]
        let provider = rustls::crypto::ring::default_provider();
        if provider.install_default().is_err() {
            tracing::trace!("another workspace client already initialized rustls");
        }
    });

    let proxy =
        reqwest::Proxy::all(format!("http://127.0.0.1:{port}")).map_err(|_| Error::ExitProxy)?;
    Ok(Client::builder()
        .https_only(true)
        .no_proxy()
        .proxy(proxy)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_gzip()
        .no_deflate()
        .no_brotli()
        .no_zstd()
        .pool_max_idle_per_host(0)
        .timeout(TIMEOUT)
        .user_agent("Meridian"))
}

async fn read_body(mut response: Response) -> Option<Vec<u8>> {
    if response.status() != StatusCode::OK {
        return None;
    }
    if let Some(length) = response.headers().get(CONTENT_LENGTH)
        && length.to_str().ok()?.parse::<usize>().ok()? > MAX_BODY
    {
        return None;
    }
    if response
        .headers()
        .get_all(CONTENT_ENCODING)
        .iter()
        .any(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_BODY - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

enum ProbeFailure {
    NoResponse,
    InvalidResponse,
}

async fn probe(
    source: Source,
    client: &Client,
    start: Instant,
) -> std::result::Result<ExitIp, ProbeFailure> {
    let response = client
        .get(source.url)
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|_| ProbeFailure::NoResponse)?;
    let body = read_body(response)
        .await
        .ok_or(ProbeFailure::InvalidResponse)?;
    let (ip, country) = source
        .format
        .parse(&body)
        .ok_or(ProbeFailure::InvalidResponse)?;
    Ok(ExitIp {
        ip,
        country,
        source: source.name,
        elapsed_ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

async fn race(
    client: &Client,
    start: Instant,
    sources: &[Source],
    stagger: Duration,
) -> Result<ExitIp> {
    // A failed tunnel may be specific to one destination. Headers only
    // determine the final error once every probe has finished.
    let mut exhausted = Error::ExitProxy;
    // Own the request futures directly. No detached tasks survive a winner,
    // timeout or cancellation by the caller.
    let mut active = FuturesUnordered::new();
    let mut remaining = sources.iter();
    loop {
        if let Some(&source) = remaining.next() {
            active.push(probe(source, client, start));
        }
        tokio::select! {
            biased;
            result = active.next() => match result {
                Some(Ok(exit)) => return Ok(exit),
                Some(Err(ProbeFailure::NoResponse)) => {}
                Some(Err(ProbeFailure::InvalidResponse)) => exhausted = Error::ExitUnavailable,
                None => return Err(exhausted),
            },
            () = sleep(stagger), if remaining.len() > 0 => {}
        }
    }
}

pub(crate) async fn lookup(port: NonZeroU16, start: Instant) -> Result<ExitIp> {
    // Check the listener once, independently of any provider's CONNECT or TLS.
    // Windows may otherwise retry a refused loopback connection for seconds.
    let connect = TcpStream::connect((Ipv4Addr::LOCALHOST, port.get()));
    if !matches!(timeout(PREFLIGHT_TIMEOUT, connect).await, Ok(Ok(_))) {
        return Err(Error::ExitProxy);
    }

    let client = client_builder(port)?
        .build()
        .map_err(|_| Error::ExitProxy)?;
    race(&client, start, &SOURCES, STAGGER).await
}

#[cfg(test)]
mod tests;
