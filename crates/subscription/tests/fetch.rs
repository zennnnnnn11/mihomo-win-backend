mod common;

use std::{
    collections::VecDeque,
    io::{self, Read},
    net::SocketAddr,
    sync::Mutex,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::{TestResult, settings};
use flate2::{
    Compression,
    read::{DeflateEncoder, GzEncoder, ZlibEncoder},
};
use futures_util::{StreamExt, stream};
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{CONTENT_ENCODING, CONTENT_LENGTH, LOCATION},
};
use mihomo_config::{compile, parse_mapping};
use mihomo_subscription::{
    FetchOptions, FetchedSubscription, MAX_CONFIG_BYTES, ProxyEndpoints, ProxyStrategy,
    ReqwestTransport, Result, SourceKind, SubscriptionError as Error, SubscriptionUrl,
    SubscriptionUsage, Transport, TransportRequest, TransportResponse,
    TransportRoute::{self, Direct, LocalCore, System},
    fetch_with_fallback,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
    time::timeout,
};

const SOURCE: &str = "https://user:pass@example.com/sub/data&key=hidden#title";
const AUTH: &str = "Basic dXNlcjpwYXNz";
const PROFILE: &[u8] = b"proxies: [{type: direct, name: one}]\nrules: [\"MATCH,one\"]\n";
const LINK: &[u8] = b"trojan://secretCredential@example.com:443#A";

struct Hop {
    url: String,
    authorization: Option<HeaderValue>,
    route: TransportRoute,
    proxy: Option<String>,
}

#[derive(Default)]
struct Mock {
    requests: Mutex<Vec<Hop>>,
    replies: Mutex<VecDeque<Result<TransportResponse>>>,
}

impl Transport for Mock {
    fn get(
        &self,
        request: TransportRequest<'_>,
    ) -> impl Future<Output = Result<TransportResponse>> + Send {
        std::future::ready(self.respond(&request))
    }
}

impl Mock {
    fn respond(&self, request: &TransportRequest<'_>) -> Result<TransportResponse> {
        self.requests
            .lock()
            .map_err(|_| Error::Transport)?
            .push(Hop {
                url: request.url.to_string(),
                authorization: request.authorization.cloned(),
                route: request.route,
                proxy: request.proxy.map(ToString::to_string),
            });
        self.replies
            .lock()
            .map_err(|_| Error::Transport)?
            .pop_front()
            .ok_or(Error::Transport)?
    }
}

struct Outcome {
    fetched: Result<FetchedSubscription>,
    requests: Vec<Hop>,
}

impl Outcome {
    fn routes(&self) -> Vec<TransportRoute> {
        self.requests.iter().map(|hop| hop.route).collect()
    }
}

async fn simulate(
    replies: impl IntoIterator<Item = Result<TransportResponse>>,
    options: &FetchOptions,
    endpoints: &ProxyEndpoints,
) -> TestResult<Outcome> {
    let mock = Mock {
        replies: Mutex::new(replies.into_iter().collect()),
        ..Mock::default()
    };
    let fetched =
        fetch_with_fallback(&mock, &SOURCE.parse()?, endpoints, options, &settings()?).await;
    let requests = mock
        .requests
        .into_inner()
        .map_err(|_| "poisoned request log")?;
    Ok(Outcome { fetched, requests })
}

fn endpoints() -> ProxyEndpoints {
    ProxyEndpoints {
        local_core: Some("127.0.0.1:7890".into()),
        system: Some("http://127.0.0.1:8888".into()),
    }
}

async fn auto(replies: impl IntoIterator<Item = Result<TransportResponse>>) -> TestResult<Outcome> {
    simulate(replies, &FetchOptions::default(), &endpoints()).await
}

fn chunks(items: Vec<Result<Vec<u8>>>) -> TransportResponse {
    TransportResponse {
        status: StatusCode::OK,
        headers: HeaderMap::new(),
        body: stream::iter(items).boxed(),
    }
}

fn response(bytes: &[u8]) -> TransportResponse {
    chunks(vec![Ok(bytes.to_vec())])
}

fn status(code: StatusCode) -> TransportResponse {
    TransportResponse {
        status: code,
        ..response(&[])
    }
}

fn redirect(location: &'static str) -> TransportResponse {
    let mut reply = status(StatusCode::FOUND);
    reply
        .headers
        .insert(LOCATION, HeaderValue::from_static(location));
    reply
}

#[tokio::test]
async fn authorization_follows_only_an_unbroken_chain_of_same_origin_hops() -> TestResult {
    for (location, target) in [
        ("http://example.com/x", "http://example.com/x"),
        (
            "//other:secret@cdn.example.com/x#hide",
            "https://cdn.example.com/x",
        ),
        ("https://example.com:8443/x", "https://example.com:8443/x"),
    ] {
        let outcome = auto([
            Ok(redirect("../second#ignored")),
            Ok(redirect("https://new:bad@EXAMPLE.com:443/third")),
            Ok(redirect(location)),
            Ok(redirect("https://example.com/last%20name.yaml")),
            Ok(response(PROFILE)),
        ])
        .await?;
        let fetched = outcome.fetched?;
        assert_eq!(
            fetched.metadata.suggested_filename.as_deref(),
            Some("last name.yaml")
        );
        let expected = [
            "https://example.com/sub/data?key=hidden",
            "https://example.com/second",
            "https://example.com/third",
            target,
            "https://example.com/last%20name.yaml",
        ];
        assert_eq!(outcome.requests.len(), expected.len());
        for (i, (hop, url)) in outcome.requests.iter().zip(expected).enumerate() {
            assert_eq!(hop.url, url);
            assert_eq!(
                hop.authorization.as_ref().map(HeaderValue::as_bytes),
                (i < 3).then_some(AUTH.as_bytes())
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn five_redirects_are_allowed_and_bad_targets_are_terminal() -> TestResult {
    let mut chain = Vec::new();
    for code in [
        StatusCode::MOVED_PERMANENTLY,
        StatusCode::FOUND,
        StatusCode::SEE_OTHER,
        StatusCode::TEMPORARY_REDIRECT,
        StatusCode::PERMANENT_REDIRECT,
    ] {
        chain.push(Ok(TransportResponse {
            status: code,
            ..redirect("/next")
        }));
    }
    chain.push(Ok(response(PROFILE)));
    let success = auto(chain).await?;
    assert_eq!(success.requests.len(), 6);
    assert_eq!(success.fetched?.yaml, PROFILE);

    let capped = auto((0..6).map(|_| Ok(redirect("/next")))).await?;
    assert_eq!(capped.routes(), [Direct; 6]);
    assert_eq!(capped.fetched.err(), Some(Error::RedirectLimit));
    for reply in [
        redirect("file:///private"),
        redirect("ftp://other/x"),
        redirect("https://"),
        redirect(""),
        status(StatusCode::FOUND),
    ] {
        let outcome = auto([Ok(reply)]).await?;
        assert_eq!(outcome.routes(), [Direct]);
        assert_eq!(outcome.fetched.err(), Some(Error::InvalidRedirect));
    }
    let options = FetchOptions {
        max_redirects: 0,
        ..FetchOptions::default()
    };
    let outcome = simulate([Ok(redirect("/other"))], &options, &endpoints()).await?;
    assert_eq!(outcome.fetched.err(), Some(Error::RedirectLimit));
    Ok(())
}

#[tokio::test]
async fn auto_retries_network_and_selected_status_failures_with_fresh_credentials() -> TestResult {
    for first in [
        Err(Error::Transport),
        Ok(status(StatusCode::FORBIDDEN)),
        Ok(status(StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS)),
        Ok(status(StatusCode::INTERNAL_SERVER_ERROR)),
        Ok(status(StatusCode::from_u16(599)?)),
        Ok(chunks(vec![Ok(b"partial".to_vec()), Err(Error::Transport)])),
    ] {
        let outcome = auto([
            first,
            Ok(status(StatusCode::BAD_GATEWAY)),
            Ok(response(PROFILE)),
        ])
        .await?;
        assert_eq!(outcome.routes(), [Direct, LocalCore, System]);
        let proxies: Vec<_> = outcome
            .requests
            .iter()
            .map(|r| r.proxy.as_deref())
            .collect();
        assert_eq!(
            proxies,
            [
                None,
                Some("http://127.0.0.1:7890/"),
                Some("http://127.0.0.1:8888/")
            ]
        );
        assert!(
            outcome
                .requests
                .iter()
                .all(|r| r.authorization.as_ref().is_some_and(|a| a == AUTH))
        );
        assert_eq!(outcome.fetched?.route, System);
    }
    let outcome = auto([
        Ok(redirect("//cdn.example.com/file")),
        Err(Error::Transport),
        Ok(response(LINK)),
    ])
    .await?;
    assert_eq!(outcome.routes(), [Direct, Direct, LocalCore]);
    assert!(outcome.requests[1].authorization.is_none());
    assert_eq!(outcome.requests[0].url, outcome.requests[2].url);
    assert_eq!(
        outcome.requests[0].authorization,
        outcome.requests[2].authorization
    );
    assert_eq!(outcome.fetched?.route, LocalCore);
    Ok(())
}

#[tokio::test]
async fn equivalent_endpoints_are_deduplicated_and_only_last_error_escapes() -> TestResult {
    let mut proxies = endpoints();
    proxies.system = Some("http://127.0.0.1:7890/".into());
    let outcome = simulate(
        [
            Err(Error::Transport),
            Ok(status(StatusCode::SERVICE_UNAVAILABLE)),
        ],
        &FetchOptions::default(),
        &proxies,
    )
    .await?;
    assert_eq!(outcome.routes(), [Direct, LocalCore]);
    let err = outcome.fetched.err().ok_or("unexpected success")?;
    assert_eq!(err, Error::HttpStatus(503));
    for secret in ["user", "pass", "hidden", "title", AUTH] {
        assert!(!format!("{err:?} {err}").contains(secret));
    }
    let outcome = auto([
        Err(Error::Transport),
        Ok(status(StatusCode::FORBIDDEN)),
        Ok(status(StatusCode::GATEWAY_TIMEOUT)),
    ])
    .await?;
    assert_eq!(outcome.fetched.err(), Some(Error::HttpStatus(504)));
    Ok(())
}

#[tokio::test]
async fn explicit_routes_never_fall_back_or_silently_use_direct() -> TestResult {
    for (strategy, route) in [
        (ProxyStrategy::Direct, Direct),
        (ProxyStrategy::LocalCore, LocalCore),
        (ProxyStrategy::System, System),
    ] {
        let opts = FetchOptions {
            strategy,
            ..FetchOptions::default()
        };
        for failure in [Err(Error::Transport), Ok(status(StatusCode::FORBIDDEN))] {
            let outcome = simulate([failure, Ok(response(PROFILE))], &opts, &endpoints()).await?;
            assert_eq!(outcome.routes(), [route]);
            assert!(outcome.fetched.is_err());
        }
        let success = simulate([Ok(response(PROFILE))], &opts, &endpoints()).await?;
        assert_eq!(success.fetched?.route, route);
        if route != Direct {
            for invalid in [
                None,
                Some(""),
                Some("not-a-url"),
                Some("127.0.0.1:0"),
                Some("http://localhost:0"),
                Some("file:///proxy"),
                Some("http://"),
                Some("http://localhost/bad"),
            ] {
                let proxies = ProxyEndpoints {
                    local_core: invalid.map(String::from),
                    system: invalid.map(String::from),
                };
                let outcome = simulate([], &opts, &proxies).await?;
                assert!(outcome.requests.is_empty());
                assert_eq!(outcome.fetched.err(), Some(Error::InvalidProxy));
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn auto_stops_immediately_on_content_errors_or_other_statuses() -> TestResult {
    for (reply, expected) in [
        (status(StatusCode::NOT_FOUND), Error::HttpStatus(404)),
        (status(StatusCode::NOT_MODIFIED), Error::HttpStatus(304)),
        (
            status(StatusCode::TOO_MANY_REQUESTS),
            Error::HttpStatus(429),
        ),
        (response(b"<html>challenge</html>"), Error::HtmlResponse),
        (
            response(b"proxies: []\nrules: []\ntls: {}\n"),
            Error::InvalidProfile,
        ),
        (response(b"no links"), Error::EmptyNodes),
        (response(&[0x1f, 0x8b, 0]), Error::InvalidEncoding),
    ] {
        let outcome = auto([Ok(reply), Ok(response(PROFILE))]).await?;
        assert_eq!(outcome.routes(), [Direct]);
        assert_eq!(outcome.fetched.err(), Some(expected));
    }
    Ok(())
}

fn encode(mut encoder: impl Read) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    encoder.read_to_end(&mut out)?;
    Ok(out)
}

fn gzip(bytes: &[u8]) -> io::Result<Vec<u8>> {
    encode(GzEncoder::new(bytes, Compression::fast()))
}

fn encodings() -> io::Result<Vec<(&'static str, Vec<u8>)>> {
    let zlib = encode(ZlibEncoder::new(PROFILE, Compression::fast()))?;
    let raw = encode(DeflateEncoder::new(PROFILE, Compression::fast()))?;
    let (a, b) = PROFILE.split_at(23);
    Ok(vec![
        ("gzip", gzip(PROFILE)?),
        ("GZip", [gzip(a)?, gzip(b)?].concat()),
        ("deflate", raw),
        ("deflate", zlib.clone()),
        ("", gzip(PROFILE)?),
        ("", zlib),
    ])
}

fn encoded_response(label: &'static str, wire: &[u8]) -> TransportResponse {
    let mut reply = chunks(wire.chunks(7).map(|part| Ok(part.to_vec())).collect());
    if !label.is_empty() {
        reply
            .headers
            .insert(CONTENT_ENCODING, HeaderValue::from_static(label));
    }
    reply
}

#[tokio::test]
async fn compressed_responses_are_decoded_across_chunk_boundaries_and_require_exact_eof()
-> TestResult {
    for (label, mut bytes) in encodings()? {
        let outcome = auto([Ok(encoded_response(label, &bytes))]).await?;
        assert_eq!(outcome.fetched?.yaml, PROFILE, "{label}");
        let truncated = auto([Ok(encoded_response(label, &bytes[..bytes.len() - 1]))]).await?;
        assert_eq!(
            truncated.fetched.err(),
            Some(Error::InvalidEncoding),
            "{label}"
        );
        bytes.extend_from_slice(b"trailing junk");
        let bad = auto([Ok(encoded_response(label, &bytes))]).await?;
        assert_eq!(bad.routes(), [Direct]);
        assert_eq!(bad.fetched.err(), Some(Error::InvalidEncoding), "{label}");
    }
    for label in ["br", "gzip, deflate", "gzip"] {
        let outcome = auto([Ok(encoded_response(label, PROFILE))]).await?;
        assert_eq!(outcome.fetched.err(), Some(Error::InvalidEncoding));
    }
    Ok(())
}

#[tokio::test]
async fn wire_budget_checks_headers_before_polling_and_stops_at_first_excess_byte() -> TestResult {
    let mut declared = chunks(vec![Err(Error::Transport)]);
    declared
        .headers
        .insert(CONTENT_LENGTH, HeaderValue::from(MAX_CONFIG_BYTES + 1));
    let mut streamed = chunks(vec![
        Ok(vec![0; MAX_CONFIG_BYTES / 2]),
        Ok(vec![0; MAX_CONFIG_BYTES / 2]),
        Ok(vec![1]),
        Err(Error::Transport),
    ]);
    streamed
        .headers
        .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    let mut understated = chunks(vec![Ok(vec![0; MAX_CONFIG_BYTES + 1])]);
    understated
        .headers
        .insert(CONTENT_LENGTH, HeaderValue::from(1));
    for reply in [declared, streamed, understated] {
        let outcome = auto([Ok(reply)]).await?;
        assert_eq!(outcome.routes(), [Direct]);
        assert_eq!(outcome.fetched.err(), Some(Error::TooLarge));
    }
    Ok(())
}

#[tokio::test]
async fn exact_limit_is_inclusive_and_the_inflate_budget_spans_members() -> TestResult {
    let mut bytes = PROFILE.to_vec();
    bytes.push(b'#');
    bytes.resize(MAX_CONFIG_BYTES, b'a');
    let mut exact = response(&bytes);
    exact
        .headers
        .insert(CONTENT_LENGTH, HeaderValue::from(MAX_CONFIG_BYTES));
    let mut wire = gzip(&bytes)?;
    for reply in [exact, encoded_response("gzip", &wire)] {
        let outcome = auto([Ok(reply)]).await?;
        assert_eq!(outcome.fetched?.yaml.len(), MAX_CONFIG_BYTES);
    }
    wire.extend(gzip(b"x")?);
    bytes.push(b'x');
    for reply in [
        encoded_response("gzip", &wire),
        encoded_response("", &gzip(&bytes)?),
    ] {
        let outcome = auto([Ok(reply)]).await?;
        assert_eq!(outcome.routes(), [Direct]);
        assert_eq!(outcome.fetched.err(), Some(Error::TooLarge));
    }
    Ok(())
}

// Each listener accepts exactly one new socket per scripted response. Read
// through the header terminator even if the client splits it across writes.
struct Server {
    address: SocketAddr,
    task: JoinHandle<io::Result<Vec<String>>>,
}

impl Server {
    async fn start(replies: Vec<Vec<u8>>) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut socket, _) = listener.accept().await?;
                let mut request = Vec::new();
                let mut buf = [0; 2048];
                while !request.ends_with(b"\r\n\r\n") {
                    let n = socket.read(&mut buf).await?;
                    if n == 0 || request.len() + n > 16384 {
                        return Err(io::Error::other("missing or oversized request headers"));
                    }
                    request.extend_from_slice(&buf[..n]);
                }
                requests.push(String::from_utf8(request).map_err(io::Error::other)?);
                socket.write_all(&reply).await?;
                socket.shutdown().await?;
            }
            Ok(requests)
        });
        Ok(Self { address, task })
    }

    async fn requests(self) -> TestResult<Vec<String>> {
        Ok(timeout(Duration::from_secs(5), self.task).await???)
    }

    fn source(&self) -> Result<SubscriptionUrl> {
        format!(
            "http://user:pass@{}/sub/data&key=hidden#title",
            self.address
        )
        .parse()
    }
}

fn reply(status: u16, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut wire = format!(
        "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    wire.extend_from_slice(body);
    wire
}

fn header<'a>(request: &'a str, key: &str) -> Option<&'a str> {
    request
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(name, value)| name.eq_ignore_ascii_case(key).then_some(value.trim()))
}

async fn loopback(
    server: &Server,
    endpoints: &ProxyEndpoints,
    opts: &FetchOptions,
) -> TestResult<Result<FetchedSubscription>> {
    let source = server.source()?;
    let runtime = settings()?;
    Ok(timeout(
        Duration::from_secs(10),
        fetch_with_fallback(&ReqwestTransport, &source, endpoints, opts, &runtime),
    )
    .await?)
}

async fn single(wire: Vec<u8>) -> TestResult<Result<FetchedSubscription>> {
    let server = Server::start(vec![wire]).await?;
    let fetched = loopback(
        &server,
        &ProxyEndpoints::default(),
        &FetchOptions::default(),
    )
    .await?;
    assert_eq!(server.requests().await?.len(), 1);
    Ok(fetched)
}

#[tokio::test]
async fn loopback_redirects_auth_and_imports_gzipped_base64_with_metadata() -> TestResult {
    let body = gzip(STANDARD.encode(LINK).as_bytes())?;
    let final_server = Server::start(vec![reply(200, concat!(
        "Content-Encoding: gzip\r\n",
        "subscription-userinfo: upload=11; download=21679083060.1; total=99; expire=4321\r\n",
        "Content-Disposition: attachment; filename=old; filename*=UTF-8''%E4%B8%AD%20A.yaml\r\n",
        "Profile-Update-Interval: 6\r\n",
        "Profile-Web-Page-Url: https://panel.example/path?key=hidden\r\n",
    ), &body)]).await?;
    let origin = Server::start(vec![
        reply(302, "Location: ../step#drop\r\n", b""),
        reply(
            307,
            &format!(
                "Location: http://intruder:other@{}/final#drop\r\n",
                final_server.address
            ),
            b"",
        ),
    ])
    .await?;
    let result = loopback(
        &origin,
        &ProxyEndpoints::default(),
        &FetchOptions::default(),
    )
    .await??;
    let initial = origin.requests().await?;
    assert!(initial[0].starts_with("GET /sub/data?key=hidden HTTP/1.1\r\n"));
    assert!(initial[1].starts_with("GET /step HTTP/1.1\r\n"));
    for request in &initial {
        assert_eq!(header(request, "authorization"), Some(AUTH));
        assert_eq!(header(request, "user-agent"), Some("clash.meta/v1.19.36"));
        assert_eq!(header(request, "accept-encoding"), Some("gzip, deflate"));
        assert!(!request.contains("user:pass"));
    }
    let final_requests = final_server.requests().await?;
    let last = &final_requests[0];
    assert!(last.starts_with("GET /final HTTP/1.1\r\n"));
    assert!(header(last, "authorization").is_none());
    assert!(header(last, "referer").is_none());
    assert!(!last.contains("intruder"));

    assert_eq!(result.route, Direct);
    assert_eq!(result.kind, SourceKind::ShareLinks);
    assert_eq!(
        result.metadata.suggested_filename.as_deref(),
        Some("中 A.yaml")
    );
    assert_eq!(
        result.metadata.usage,
        Some(SubscriptionUsage {
            upload: 11,
            download: 21_679_083_060,
            total: 99,
            expire: 4321,
        })
    );
    assert_eq!(result.metadata.update_interval_minutes, Some(360));
    assert_eq!(
        result.metadata.web_page_url.as_ref().map(url::Url::as_str),
        Some("https://panel.example/path?key=hidden")
    );
    for secret in ["hidden", "secretCredential", "中 A.yaml"] {
        assert!(!format!("{result:?}").contains(secret));
    }
    let compiled = compile(&result.yaml, &settings()?, None)?;
    let root = parse_mapping(compiled.as_bytes())?;
    assert_eq!(root["proxies"][0]["name"], "A");
    assert_eq!(root["proxies"][0]["password"], "secretCredential");
    assert_eq!(root["rules"][7], "MATCH,Proxy");
    Ok(())
}

#[tokio::test]
async fn loopback_rejects_illegal_redirects_and_stops_at_five() -> TestResult {
    let illegal = single(reply(301, "Location: file:///private\r\n", b"")).await?;
    assert_eq!(illegal.err(), Some(Error::InvalidRedirect));
    let server = Server::start(vec![reply(308, "Location: /loop\r\n", b""); 6]).await?;
    let result = loopback(
        &server,
        &ProxyEndpoints::default(),
        &FetchOptions::default(),
    )
    .await?;
    assert_eq!(result.err(), Some(Error::RedirectLimit));
    assert_eq!(server.requests().await?.len(), 6);
    Ok(())
}

#[tokio::test]
async fn loopback_rejects_large_length_chunked_overflow_and_compressed_bomb() -> TestResult {
    let size = MAX_CONFIG_BYTES + 1;
    let declared =
        format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n");
    assert_eq!(
        single(declared.into_bytes()).await?.err(),
        Some(Error::TooLarge)
    );

    let mut chunked =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    let chunk = vec![b'x'; 65536];
    for _ in 0..MAX_CONFIG_BYTES / chunk.len() {
        chunked.extend_from_slice(b"10000\r\n");
        chunked.extend_from_slice(&chunk);
        chunked.extend_from_slice(b"\r\n");
    }
    chunked.extend_from_slice(b"1\r\nx\r\n0\r\n\r\n");
    assert_eq!(single(chunked).await?.err(), Some(Error::TooLarge));

    let bomb = gzip(&vec![b'a'; size])?;
    assert!(bomb.len() < MAX_CONFIG_BYTES);
    assert_eq!(
        single(reply(200, "Content-Encoding: gzip\r\n", &bomb))
            .await?
            .err(),
        Some(Error::TooLarge)
    );
    Ok(())
}

#[tokio::test]
async fn loopback_decodes_both_deflate_formats_and_unlabeled_responses() -> TestResult {
    for (label, mut wire) in encodings()? {
        let headers = if label.is_empty() {
            String::new()
        } else {
            format!("Content-Encoding: {label}\r\n")
        };
        let fetched = single(reply(200, &headers, &wire)).await??;
        assert_eq!(fetched.yaml, PROFILE);
        wire.extend_from_slice(b"junk");
        let bad = single(reply(200, &headers, &wire)).await?;
        assert_eq!(bad.err(), Some(Error::InvalidEncoding), "{label}");
    }
    Ok(())
}

#[tokio::test]
async fn loopback_retries_through_two_explicit_http_proxies_in_order() -> TestResult {
    let origin = Server::start(vec![reply(403, "", b"blocked")]).await?;
    let local = Server::start(vec![reply(451, "", b"unavailable")]).await?;
    let system = Server::start(vec![reply(200, "", PROFILE)]).await?;
    let proxies = ProxyEndpoints {
        local_core: Some(local.address.to_string()),
        system: Some(format!("http://{}", system.address)),
    };
    let opts = FetchOptions {
        user_agent: Some("custom-agent/1".into()),
        ..FetchOptions::default()
    };
    let result = loopback(&origin, &proxies, &opts).await??;
    assert_eq!(result.route, System);
    assert_eq!(result.yaml, PROFILE);
    let target = format!(
        "GET http://{}/sub/data?key=hidden HTTP/1.1\r\n",
        origin.address
    );
    let requests = origin.requests().await?;
    assert!(requests[0].starts_with("GET /sub/data?key=hidden HTTP/1.1\r\n"));
    for proxy in [local, system] {
        let requests = proxy.requests().await?;
        assert!(requests[0].starts_with(&target));
        assert_eq!(header(&requests[0], "authorization"), Some(AUTH));
        assert_eq!(header(&requests[0], "user-agent"), Some("custom-agent/1"));
    }
    Ok(())
}

#[tokio::test]
async fn loopback_network_failure_then_503_does_not_repeat_a_proxy() -> TestResult {
    // Close mid-body to exercise a reqwest stream failure, not just a
    // connect-time error. Repeating the same proxy would get connection refused.
    let origin = Server::start(vec![
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort".to_vec(),
    ])
    .await?;
    let proxy = Server::start(vec![reply(503, "", b"unavailable")]).await?;
    let proxies = ProxyEndpoints {
        local_core: Some(proxy.address.to_string()),
        system: Some(format!("http://{}/", proxy.address)),
    };
    let result = loopback(&origin, &proxies, &FetchOptions::default()).await?;
    assert_eq!(result.err(), Some(Error::HttpStatus(503)));
    assert_eq!(origin.requests().await?.len(), 1);
    assert_eq!(proxy.requests().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn loopback_explicit_routes_only_contact_the_selected_listener() -> TestResult {
    for (strategy, route) in [
        (ProxyStrategy::Direct, Direct),
        (ProxyStrategy::LocalCore, LocalCore),
        (ProxyStrategy::System, System),
    ] {
        let origin = Server::start(vec![reply(200, "", PROFILE)]).await?;
        let local = Server::start(vec![reply(200, "", LINK)]).await?;
        let system = Server::start(vec![reply(200, "", LINK)]).await?;
        let proxies = ProxyEndpoints {
            local_core: Some(local.address.to_string()),
            system: Some(system.address.to_string()),
        };
        let opts = FetchOptions {
            strategy,
            ..FetchOptions::default()
        };
        let result = loopback(&origin, &proxies, &opts).await??;
        assert_eq!(result.route, route);
        for (name, listener) in [(Direct, origin), (LocalCore, local), (System, system)] {
            if name == route {
                let requests = listener.requests().await?;
                assert_eq!(requests.len(), 1);
                assert_eq!(requests[0].starts_with("GET /"), name == Direct);
            } else {
                assert!(!listener.task.is_finished());
                listener.task.abort();
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn loopback_does_not_retry_terminal_failures_even_if_proxy_is_available() -> TestResult {
    // An accidental retry would change the result to a transport failure.
    let proxy = TcpListener::bind(("127.0.0.1", 0)).await?;
    let proxies = ProxyEndpoints {
        local_core: Some(proxy.local_addr()?.to_string()),
        system: None,
    };
    let opts = FetchOptions {
        timeout: Duration::from_secs(2),
        ..FetchOptions::default()
    };
    for (response, err) in [
        (reply(404, "", b"missing"), Error::HttpStatus(404)),
        (reply(200, "", b"<HTML>blocked"), Error::HtmlResponse),
        (reply(200, "", b"proxies: [invalid]"), Error::InvalidProfile),
    ] {
        let origin = Server::start(vec![response]).await?;
        let outcome = loopback(&origin, &proxies, &opts).await?;
        assert_eq!(outcome.err(), Some(err));
        assert_eq!(origin.requests().await?.len(), 1);
    }
    Ok(())
}
