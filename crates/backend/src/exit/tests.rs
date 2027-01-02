use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

#[test]
fn parses_all_provider_formats_and_canonicalizes_addresses() {
    for (input, expected) in [
        ("192.0.2.1", "192.0.2.1"),
        ("2001:db8::1", "2001:db8::1"),
        ("::ffff:192.0.2.1", "192.0.2.1"),
    ] {
        let bodies = [
            format!("fl=123\r\nip={input}\r\nloc=gB\r\ntls=TLSv1.3\r\n"),
            format!(r#"{{"ip":"{input}","country":"United Kingdom","country_code":"gB"}}"#),
            format!(r#"{{"country":"gB","ip":"{input}","country_code":"FR"}}"#),
            format!(r#"{{"ip":"{input}","country":"gB"}}"#),
            format!(r#"{{"ip":"{input}","country_code":"gB","country":"United Kingdom"}}"#),
            format!(r#"{{"ip":"{input}","cc":"gB","country":"United Kingdom"}}"#),
        ];
        for (source, body) in SOURCES.into_iter().zip(bodies) {
            assert_eq!(
                source.format.parse(body.as_bytes()),
                Some((expected.parse().unwrap(), Some("GB".into()))),
                "{}",
                source.name
            );
        }
    }
}

#[test]
fn missing_or_invalid_country_does_not_hide_a_valid_ip() {
    for code in ["", "-", "XX", "xx", "T1", "USA", "A", "ZZ", "é", "1A", "A!"] {
        let trace = format!("ip=192.0.2.1\nloc={code}");
        let json = format!(
            r#"{{"ip":"192.0.2.1","country":"{code}","country_code":"{code}","cc":"{code}"}}"#
        );
        for (source, body) in SOURCES
            .into_iter()
            .zip([&trace, &json, &json, &json, &json, &json])
        {
            assert_eq!(
                source.format.parse(body.as_bytes()),
                Some(("192.0.2.1".parse().unwrap(), None)),
                "{} {code:?}",
                source.name
            );
        }
    }

    let json = r#"{"ip":"192.0.2.1"}"#;
    for (source, body) in SOURCES.into_iter().zip([
        "ip=192.0.2.1",
        json,
        r#"{"ip":"192.0.2.1","country":5}"#,
        json,
        json,
        r#"{"ip":"192.0.2.1","cc":5}"#,
    ]) {
        assert_eq!(
            source.format.parse(body.as_bytes()),
            Some(("192.0.2.1".parse().unwrap(), None))
        );
    }
}

#[test]
fn rejects_malformed_and_missing_addresses() {
    for body in [
        &b""[..],
        b"loc=US",
        b"xip=192.0.2.1",
        b"ip=",
        b"ip=192.0.2.256",
        b"ip=192.0.2.1:80",
        b"ip=192.0.2.1\n\xff",
    ] {
        assert_eq!(SOURCES[0].format.parse(body), None);
    }
    for source in &SOURCES[1..] {
        for body in [
            "",
            "{",
            "[]",
            r#"{"country":"GB"}"#,
            r#"{"ip":null}"#,
            r#"{"ip":1}"#,
            r#"{"ip":""}"#,
            r#"{"ip":"invalid"}"#,
            r#"{"ip":"::1"} trailing"#,
        ] {
            assert_eq!(
                source.format.parse(body.as_bytes()),
                None,
                "{} {body}",
                source.name
            );
        }
    }
}

// Exercise the real HTTP proxy path. Only the tests substitute cleartext
// targets, all loopback, so the mock can supply the upstream response.
const LOCAL: [Source; 4] = [
    Source {
        url: "http://127.0.0.1/trace",
        ..SOURCES[0]
    },
    Source {
        url: "http://127.0.0.1/sb",
        ..SOURCES[1]
    },
    Source {
        url: "http://127.0.0.1/info",
        ..SOURCES[2]
    },
    Source {
        url: "http://127.0.0.1/country",
        ..SOURCES[3]
    },
];
const TUNNEL: Source = Source {
    url: "https://127.0.0.1/trace",
    ..SOURCES[0]
};
const SHORT: Duration = Duration::from_millis(40);
const LIMIT: Duration = Duration::from_millis(700);
const TRACE: &str = "ip=192.0.2.7\nloc=ca\n";
const JSON: &str = r#"{"ip":"2001:db8::7","country_code":"jp","country":"jp"}"#;

struct Proxy(TcpListener);

impl Proxy {
    async fn bind() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    fn client(&self) -> Client {
        let port = NonZeroU16::new(self.0.local_addr().unwrap().port()).unwrap();
        client_builder(port)
            .unwrap()
            .https_only(false)
            .build()
            .unwrap()
    }

    async fn accept(&self, source: Source) -> TcpStream {
        let (socket, _) = self.0.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let target = if source.url == TUNNEL.url {
            "CONNECT 127.0.0.1:443".to_owned()
        } else {
            format!("GET {}", source.url)
        };
        assert_eq!(line, format!("{target} HTTP/1.1\r\n"));
        let mut encodings = Vec::new();
        while line != "\r\n" {
            line.clear();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("accept-encoding")
            {
                encodings.push(value.trim().to_owned());
            }
        }
        if source.url != TUNNEL.url {
            assert_eq!(encodings, ["identity"]);
        }
        reader.into_inner()
    }

    async fn reply(&self, source: Source, status: u16, body: &str) {
        let mut socket = self.accept(source).await;
        let response = format!(
            "HTTP/1.1 {status} test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    }

    async fn check(
        &self,
        sources: &[Source],
        stagger: Duration,
        serve: impl Future<Output = ()>,
    ) -> Result<ExitIp> {
        let start = Instant::now();
        let (result, ()) = timeout(LIMIT, async {
            let client = self.client();
            tokio::join!(race(&client, start, sources, stagger), serve)
        })
        .await
        .unwrap();
        assert!(
            timeout(Duration::from_millis(10), self.0.accept())
                .await
                .is_err()
        );
        result
    }
}

async fn closed(mut socket: TcpStream) {
    match socket.read_u8().await {
        Err(error) => assert!(
            matches!(
                error.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
            ),
            "{error}"
        ),
        Ok(byte) => panic!("expected socket closure, received {byte}"),
    }
}

#[tokio::test]
async fn fast_primary_does_not_start_backups() {
    let proxy = Proxy::bind().await;
    let exit = proxy
        .check(&LOCAL, STAGGER, proxy.reply(LOCAL[0], 200, TRACE))
        .await
        .unwrap();
    assert_eq!(exit.source, "Cloudflare Trace");
    assert_eq!(exit.ip, "192.0.2.7".parse::<IpAddr>().unwrap());
    assert_eq!(exit.country.as_deref(), Some("CA"));
}

#[tokio::test]
async fn only_accepts_identity_encoding_and_rejects_large_lengths_before_reading() {
    let proxy = Proxy::bind().await;
    let exit = proxy
        .check(&LOCAL, STAGGER, async {
            for (source, headers) in [
                (LOCAL[0], "Content-Encoding: gzip"),
                (
                    LOCAL[1],
                    "Content-Encoding: identity\r\nContent-Encoding: deflate",
                ),
                (LOCAL[2], "Content-Length: 65537"),
            ] {
                let mut socket = proxy.accept(source).await;
                let response = format!("HTTP/1.1 200 OK\r\n{headers}\r\n\r\n");
                socket.write_all(response.as_bytes()).await.unwrap();
                // No body or EOF: the headers alone must end this attempt.
                closed(socket).await;
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: Identity\r\nContent-Length: {}\r\n\r\n{JSON}",
                JSON.len()
            );
            proxy
                .accept(LOCAL[3])
                .await
                .write_all(response.as_bytes())
                .await
                .unwrap();
        })
        .await
        .unwrap();
    assert_eq!(exit.source, "Country.is");
}

#[tokio::test]
async fn staggered_backup_wins_and_closes_the_slow_primary() {
    let proxy = Proxy::bind().await;
    let exit = proxy
        .check(&LOCAL, SHORT, async {
            let slow = proxy.accept(LOCAL[0]).await;
            proxy.reply(LOCAL[1], 200, JSON).await;
            closed(slow).await;
        })
        .await
        .unwrap();
    assert_eq!(exit.source, "IP.SB");
    assert_eq!(exit.country.as_deref(), Some("JP"));
    assert!(Duration::from_millis(exit.elapsed_ms) >= SHORT);
}

#[tokio::test]
async fn provider_failures_advance_immediately_in_priority_order() {
    let proxy = Proxy::bind().await;
    // The whole script must finish before even one stagger expires.
    let exit = proxy
        .check(&LOCAL, STAGGER, async {
            proxy.reply(LOCAL[0], 429, TRACE).await;
            proxy.reply(LOCAL[1], 500, JSON).await;
            proxy.reply(LOCAL[2], 200, "{").await;
            proxy.reply(LOCAL[3], 200, JSON).await;
        })
        .await
        .unwrap();
    assert_eq!(exit.source, "Country.is");
    assert_eq!(exit.ip, "2001:db8::7".parse::<IpAddr>().unwrap());
}

#[tokio::test]
async fn rejects_redirect_partial_content_and_exhausted_providers() {
    let proxy = Proxy::bind().await;
    let result = proxy
        .check(&LOCAL, STAGGER, async {
            let redirect = b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/other\r\nContent-Length: 0\r\n\r\n";
            proxy.accept(LOCAL[0]).await.write_all(redirect).await.unwrap();
            proxy.reply(LOCAL[1], 206, JSON).await;
            proxy.reply(LOCAL[2], 200, "{}").await;
            proxy.reply(LOCAL[3], 200, r#"{"ip":"bad"}"#).await;
        })
        .await;
    assert!(matches!(result, Err(Error::ExitUnavailable)));
}

#[tokio::test]
async fn accepts_exact_limit_and_aborts_unfinished_chunked_overflow() {
    let proxy = Proxy::bind().await;
    let body = format!("{TRACE}{}", "x".repeat(MAX_BODY - TRACE.len()));
    let exact = proxy
        .check(&LOCAL, STAGGER, proxy.reply(LOCAL[0], 200, &body))
        .await
        .unwrap();
    assert_eq!(exact.source, "Cloudflare Trace");

    let exit = proxy
        .check(&LOCAL, STAGGER, async {
            let mut socket = proxy.accept(LOCAL[0]).await;
            let overflow = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10000\r\n{body}\r\n1\r\nx\r\n"
            );
            socket.write_all(overflow.as_bytes()).await.unwrap();
            // Never send a terminal chunk. The size check must end the read.
            closed(socket).await;
            proxy.reply(LOCAL[1], 200, JSON).await;
        })
        .await
        .unwrap();
    assert_eq!(exit.source, "IP.SB");
}

#[tokio::test]
async fn refused_loopback_port_stops_before_any_provider() {
    // Reserve a port without listening so another test cannot reuse it.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
    let port = NonZeroU16::new(socket.local_addr().unwrap().port()).unwrap();
    let result = timeout(LIMIT, lookup(port, Instant::now())).await.unwrap();
    assert!(matches!(result, Err(Error::ExitProxy)));
}

#[tokio::test]
async fn primary_tls_reset_immediately_promotes_the_backup() {
    let proxy = Proxy::bind().await;
    let mut sources = LOCAL;
    sources[0] = TUNNEL;
    let exit = proxy
        .check(&sources, STAGGER, async {
            let mut socket = proxy.accept(TUNNEL).await;
            socket
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await
                .unwrap();
            // Close during the TLS handshake without forwarding anything.
            assert_eq!(socket.read_u8().await.unwrap(), 0x16);
            drop(socket);
            proxy.reply(LOCAL[1], 200, JSON).await;
        })
        .await
        .unwrap();
    assert_eq!(exit.source, "IP.SB");
}

#[tokio::test]
async fn late_primary_failure_preserves_an_in_flight_backup() {
    let proxy = Proxy::bind().await;
    let exit = proxy
        .check(&LOCAL, SHORT, async {
            let primary = proxy.accept(LOCAL[0]).await;
            let mut backup = proxy.accept(LOCAL[1]).await;
            // Neither request has returned headers. Observe the next request
            // before answering the already running backup.
            drop(primary);
            let third = proxy.accept(LOCAL[2]).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{JSON}",
                JSON.len()
            );
            backup.write_all(response.as_bytes()).await.unwrap();
            closed(third).await;
        })
        .await
        .unwrap();
    assert_eq!(exit.source, "IP.SB");
}

#[tokio::test]
async fn exhaustion_distinguishes_no_headers_from_an_invalid_response() {
    for answered in [false, true] {
        let proxy = Proxy::bind().await;
        let mut sources = LOCAL;
        sources[0] = TUNNEL;
        let result = proxy
            .check(&sources, STAGGER, async {
                // A proxy CONNECT rejection is not a provider HTTP response.
                proxy.reply(TUNNEL, 502, "").await;
                for source in LOCAL[1..].iter().copied() {
                    if answered && source.name == "IPinfo" {
                        proxy.reply(source, 429, "").await;
                    } else {
                        drop(proxy.accept(source).await);
                    }
                }
            })
            .await;
        if answered {
            assert!(matches!(result, Err(Error::ExitUnavailable)));
        } else {
            assert!(matches!(result, Err(Error::ExitProxy)));
        }
    }
}

#[tokio::test]
async fn tunnel_failure_after_upstream_headers_keeps_the_race_alive() {
    let proxy = Proxy::bind().await;
    let mut sources = LOCAL;
    sources[1] = TUNNEL;
    let exit = proxy
        .check(&sources, SHORT, async {
            let mut slow = proxy.accept(LOCAL[0]).await;
            slow.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nip=")
                .await
                .unwrap();
            proxy.reply(TUNNEL, 502, "").await;
            proxy.reply(LOCAL[2], 200, JSON).await;
            closed(slow).await;
        })
        .await
        .unwrap();
    assert_eq!(exit.source, "IPinfo");
}

#[tokio::test]
async fn dropping_lookup_closes_every_in_flight_request() {
    let proxy = Proxy::bind().await;
    timeout(LIMIT, async {
        let client = proxy.client();
        let (first, second) = tokio::select! {
            result = race(&client, Instant::now(), &LOCAL, SHORT) =>
                panic!("lookup unexpectedly completed: {result:?}"),
            sockets = async {
                let first = proxy.accept(LOCAL[0]).await;
                let second = proxy.accept(LOCAL[1]).await;
                (first, second)
            } => sockets,
        };
        tokio::join!(closed(first), closed(second));
    })
    .await
    .unwrap();
}
