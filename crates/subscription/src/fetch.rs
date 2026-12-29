use std::{fmt, future::Future, io::Read, sync::Once, time::Duration};

use flate2::bufread::{DeflateDecoder, MultiGzDecoder, ZlibDecoder};
use futures_util::{StreamExt, stream::BoxStream};
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{ACCEPT_ENCODING, AUTHORIZATION, CONTENT_ENCODING, CONTENT_LENGTH, LOCATION},
};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    MAX_CONFIG_BYTES, Result, RuntimeSettings, SourceKind, SubscriptionError as Error,
    SubscriptionMetadata, SubscriptionUrl, decode,
    url::{http_url, valid_target},
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyStrategy {
    #[default]
    Auto,
    Direct,
    LocalCore,
    System,
}

/// Explicit HTTP(S) proxy URLs or host:port pairs supplied by the user session.
/// The transport never discovers ambient proxy settings.
#[derive(Default, Clone)]
pub struct ProxyEndpoints {
    pub local_core: Option<String>,
    pub system: Option<String>,
}

#[derive(Clone)]
pub struct FetchOptions {
    pub mode: mihomo_config::ProfileMode,
    pub user_agent: Option<String>,
    /// Per HTTP hop, including the response body.
    pub timeout: Duration,
    pub accept_invalid_certs: bool,
    pub strategy: ProxyStrategy,
    pub max_redirects: usize,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            mode: mihomo_config::ProfileMode::Preserve,
            user_agent: None,
            timeout: Duration::from_secs(20),
            accept_invalid_certs: false,
            strategy: ProxyStrategy::Auto,
            max_redirects: 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportRoute {
    Direct,
    LocalCore,
    System,
}

pub struct FetchedSubscription {
    pub route: TransportRoute,
    pub metadata: SubscriptionMetadata,
    pub kind: SourceKind,
    /// Validated, unlayered profile bytes, suitable for importing as raw YAML.
    pub yaml: Vec<u8>,
}

impl fmt::Debug for FetchedSubscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchedSubscription")
            .field("route", &self.route)
            .field("kind", &self.kind)
            .field("metadata", &self.metadata)
            .finish_non_exhaustive()
    }
}

/// One validated hop. Request URLs and proxies can contain secrets.
#[non_exhaustive]
pub struct TransportRequest<'a> {
    pub url: &'a Url,
    pub authorization: Option<&'a HeaderValue>,
    pub route: TransportRoute,
    pub proxy: Option<&'a Url>,
    pub options: &'a FetchOptions,
}

/// Unmodified HTTP response. Leave redirects, status and content decoding
/// to the caller. Report network failures as [`SubscriptionError::Transport`](crate::SubscriptionError::Transport).
pub struct TransportResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: BoxStream<'static, Result<Vec<u8>>>,
}

pub trait Transport: Sync {
    fn get(
        &self,
        request: TransportRequest<'_>,
    ) -> impl Future<Output = Result<TransportResponse>> + Send;
}

pub struct ReqwestTransport;

impl Transport for ReqwestTransport {
    async fn get(&self, request: TransportRequest<'_>) -> Result<TransportResponse> {
        static TLS: Once = Once::new();
        TLS.call_once(|| {
            // Another workspace client may have initialized the process first.
            #[expect(
                deprecated,
                reason = "rustls 0.23.48 deprecated the workspace's ring provider"
            )]
            let _ = rustls::crypto::ring::default_provider().install_default();
        });

        let agent = HeaderValue::from_str(
            request
                .options
                .user_agent
                .as_deref()
                .unwrap_or("clash.meta/v1.19.36"),
        )
        .map_err(|_| Error::InvalidHeader)?;
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .no_gzip()
            .no_deflate()
            .no_brotli()
            .no_zstd()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .pool_max_idle_per_host(0)
            .pool_idle_timeout(None)
            .connect_timeout(request.options.timeout.min(Duration::from_secs(10)))
            .timeout(request.options.timeout)
            .tls_danger_accept_invalid_certs(request.options.accept_invalid_certs)
            .user_agent(agent);
        if let Some(proxy) = request.proxy {
            builder =
                builder.proxy(reqwest::Proxy::all(proxy.clone()).map_err(|_| Error::InvalidProxy)?);
        }
        let mut get = builder
            .build()
            .map_err(|_| Error::Transport)?
            .get(request.url.clone())
            .header(ACCEPT_ENCODING, "gzip, deflate");
        if let Some(auth) = request.authorization {
            get = get.header(AUTHORIZATION, auth);
        }
        let mut response = get.send().await.map_err(|_| Error::Transport)?;
        Ok(TransportResponse {
            status: response.status(),
            headers: std::mem::take(response.headers_mut()),
            body: response
                .bytes_stream()
                .map(|chunk| chunk.map(Vec::from).map_err(|_| Error::Transport))
                .boxed(),
        })
    }
}

fn endpoint(raw: &str) -> Option<Url> {
    let url = if raw.contains("://") {
        http_url(raw)?
    } else {
        // Bare endpoints require an explicit port. Never turn a mistyped
        // setting into a request to an unintended host on port 80.
        raw.rsplit_once(':')?.1.parse::<u16>().ok()?;
        http_url(&format!("http://{raw}"))?
    };
    (url.port() != Some(0)
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn routes(
    strategy: ProxyStrategy,
    endpoints: &ProxyEndpoints,
) -> Result<Vec<(TransportRoute, Option<Url>)>> {
    let mut routes = Vec::new();
    if matches!(strategy, ProxyStrategy::Auto | ProxyStrategy::Direct) {
        routes.push((TransportRoute::Direct, None));
    }
    for (selected, route, raw) in [
        (
            ProxyStrategy::LocalCore,
            TransportRoute::LocalCore,
            endpoints.local_core.as_deref(),
        ),
        (
            ProxyStrategy::System,
            TransportRoute::System,
            endpoints.system.as_deref(),
        ),
    ] {
        if strategy != selected && strategy != ProxyStrategy::Auto {
            continue;
        }
        if let Some(proxy) = raw.and_then(endpoint) {
            if !routes.iter().any(|(_, used)| used.as_ref() == Some(&proxy)) {
                routes.push((route, Some(proxy)));
            }
        } else if strategy == selected {
            return Err(Error::InvalidProxy);
        }
    }
    Ok(routes)
}

fn redirect(current: &Url, headers: &HeaderMap) -> Result<Url> {
    let location = headers
        .get(LOCATION)
        .and_then(|h| h.to_str().ok())
        .filter(|value| !value.trim().is_empty() && !value.contains(char::is_control))
        .ok_or(Error::InvalidRedirect)?;
    let mut next = current.join(location).map_err(|_| Error::InvalidRedirect)?;
    if !valid_target(&next) {
        return Err(Error::InvalidRedirect);
    }
    // Never let reqwest infer a new Basic header from redirect userinfo.
    next.set_username("").map_err(|()| Error::InvalidRedirect)?;
    next.set_password(None)
        .map_err(|()| Error::InvalidRedirect)?;
    next.set_fragment(None);
    Ok(next)
}

async fn follow(
    transport: &impl Transport,
    source: &SubscriptionUrl,
    options: &FetchOptions,
    route: TransportRoute,
    proxy: Option<&Url>,
) -> Result<(Url, TransportResponse)> {
    let (mut url, mut authorization) = source.request_parts()?;
    let mut remaining = options.max_redirects;
    loop {
        let response = transport
            .get(TransportRequest {
                url: &url,
                authorization: authorization.as_ref(),
                route,
                proxy,
                options,
            })
            .await?;
        match response.status {
            StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT => {
                remaining = remaining.checked_sub(1).ok_or(Error::RedirectLimit)?;
                let next = redirect(&url, &response.headers)?;
                if url.origin() != next.origin() {
                    authorization = None;
                }
                url = next;
            }
            // No Range was requested. Even a syntactically valid prefix must
            // never replace a complete working profile.
            StatusCode::PARTIAL_CONTENT => return Err(Error::HttpStatus(206)),
            status if status.is_success() => return Ok((url, response)),
            status => return Err(Error::HttpStatus(status.as_u16())),
        }
    }
}

async fn read_wire(response: &mut TransportResponse) -> Result<Vec<u8>> {
    let mut declared = None;
    for value in response.headers.get_all(CONTENT_LENGTH) {
        let value = value.to_str().map_err(|_| Error::InvalidHeader)?;
        for raw in value.split(',').map(str::trim) {
            if !raw.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::InvalidHeader);
            }
            let length = raw.parse::<usize>().map_err(|_| Error::InvalidHeader)?;
            if length > MAX_CONFIG_BYTES {
                return Err(Error::TooLarge);
            }
            if declared.replace(length).is_some_and(|old| old != length) {
                return Err(Error::InvalidHeader);
            }
        }
    }
    let mut bytes = Vec::with_capacity(declared.unwrap_or_default());
    while let Some(chunk) = response.body.next().await {
        let chunk = chunk?;
        if chunk.len() > MAX_CONFIG_BYTES - bytes.len() {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    if declared.is_some_and(|length| bytes.len() != length) {
        return Err(Error::InvalidHeader);
    }
    Ok(bytes)
}

fn inflate(reader: impl Read) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    reader
        .take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_end(&mut output)
        .map_err(|_| Error::InvalidEncoding)?;
    if output.len() > MAX_CONFIG_BYTES {
        return Err(Error::TooLarge);
    }
    Ok(output)
}

fn decompress(headers: &HeaderMap, wire: Vec<u8>) -> Result<Vec<u8>> {
    let mut values = headers.get_all(CONTENT_ENCODING).iter();
    let encoding = values
        .next()
        .map(HeaderValue::to_str)
        .transpose()
        .map_err(|_| Error::InvalidEncoding)?
        .unwrap_or("")
        .trim();
    if values.next().is_some() {
        return Err(Error::InvalidEncoding);
    }
    let mut input = wire.as_slice();
    let zlib =
        matches!(input, [0x78, flags, ..] if (0x7800 | u16::from(*flags)).is_multiple_of(31));
    let sniff = encoding.is_empty() || encoding.eq_ignore_ascii_case("identity");
    let decoded =
        if encoding.eq_ignore_ascii_case("gzip") || (sniff && input.starts_with(&[0x1f, 0x8b])) {
            inflate(MultiGzDecoder::new(&mut input))?
        } else if (sniff || encoding.eq_ignore_ascii_case("deflate")) && zlib {
            inflate(ZlibDecoder::new(&mut input))?
        } else if encoding.eq_ignore_ascii_case("deflate") {
            inflate(DeflateDecoder::new(&mut input))?
        } else if sniff {
            return Ok(wire);
        } else {
            return Err(Error::InvalidEncoding);
        };
    if !input.is_empty() {
        return Err(Error::InvalidEncoding);
    }
    Ok(decoded)
}

async fn download(
    transport: &impl Transport,
    source: &SubscriptionUrl,
    options: &FetchOptions,
    route: TransportRoute,
    proxy: Option<&Url>,
) -> Result<(Vec<u8>, SubscriptionMetadata)> {
    let (url, mut response) = follow(transport, source, options, route, proxy).await?;
    let wire = read_wire(&mut response).await?;
    let bytes = decompress(&response.headers, wire)?;
    Ok((
        bytes,
        SubscriptionMetadata::from_headers(&response.headers, &url),
    ))
}

/// Fetch and validate one profile. Auto tries direct, local core, then system
/// once each, skipping unavailable and equivalent proxy URLs. Every attempt
/// starts with fresh credentials at the original URL.
///
/// # Errors
/// Returns the last network or HTTP failure. Only network failures and HTTP
/// 403, 451 and 5xx advance to another route. Invalid content is terminal.
pub async fn fetch_with_fallback(
    transport: &impl Transport,
    source: &SubscriptionUrl,
    endpoints: &ProxyEndpoints,
    options: &FetchOptions,
    settings: &RuntimeSettings,
) -> Result<FetchedSubscription> {
    let mut last = Error::InvalidProxy;
    for (route, proxy) in routes(options.strategy, endpoints)? {
        match download(transport, source, options, route, proxy.as_ref()).await {
            Ok((bytes, metadata)) => {
                let profile = decode::decode(&bytes, settings, options.mode)?;
                return Ok(FetchedSubscription {
                    route,
                    metadata,
                    kind: profile.kind,
                    yaml: profile.yaml,
                });
            }
            Err(error) => {
                tracing::debug!(url = %source.masked(), ?route, %error, "subscription request failed");
                if !matches!(
                    error,
                    Error::Transport | Error::HttpStatus(403 | 451 | 500..=599)
                ) {
                    return Err(error);
                }
                last = error;
            }
        }
    }
    Err(last)
}
