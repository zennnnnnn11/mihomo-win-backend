use std::{convert::Infallible, io, num::NonZeroU16, path::Path, time::Duration};

use async_tungstenite::{
    WebSocketStream,
    tokio::{TokioAdapter, accept_hdr_async},
    tungstenite::{
        Message,
        handshake::server::{Request as WsRequest, Response as WsResponse},
    },
};
use futures_util::StreamExt;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{AUTHORIZATION, HOST},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use mihomo_contract::{
    config::{LogLevel, RoutingMode},
    ipc::MAX_RESPONSE_FRAME_SIZE,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, DuplexStream, duplex},
    sync::{broadcast::error::RecvError, mpsc, oneshot},
    time::{Instant, timeout},
};

use crate::{
    Client, Connector, ControllerError as Error, Timeouts,
    model::{ConnectionIntervalMs, DnsRecordType, GroupKind, LogSeverity, RuleChange},
};

const SECOND: Duration = Duration::from_secs(1);
const VERSION: &str = r#"{"version":"v1.19.36","meta":true}"#;
const ID: &str = "0e96f8f0-7595-43cd-b1ce-e26e042c84e3";
const GROUP: &str = "北 A#%/b";
const ENCODED: &str = "%E5%8C%97%20A%23%25%2Fb";

struct Mock(mpsc::UnboundedSender<DuplexStream>);
struct Server(mpsc::UnboundedReceiver<DuplexStream>);

impl Connector for Mock {
    type Stream = DuplexStream;

    fn connect(&self) -> impl Future<Output = io::Result<Self::Stream>> + Send {
        let (client, server) = duplex(8192);
        std::future::ready(
            self.0
                .send(server)
                .map(|()| client)
                .map_err(|_| io::ErrorKind::BrokenPipe.into()),
        )
    }
}

fn pair(auth: bool) -> (Client<Mock>, Server) {
    let (tx, rx) = mpsc::unbounded_channel();
    let client = if auth {
        Client::authenticated(Mock(tx), NonZeroU16::new(1234).unwrap(), "token").unwrap()
    } else {
        Client::named_pipe(Mock(tx))
    };
    (client, Server(rx))
}

fn check_headers(headers: &hyper::HeaderMap, auth: bool) {
    if auth {
        assert_eq!(headers[HOST], "127.0.0.1:1234");
        assert_eq!(headers[AUTHORIZATION], "Bearer token");
    } else {
        assert_eq!(headers[HOST], "localhost");
        assert!(!headers.contains_key(AUTHORIZATION));
    }
}

struct Seen {
    route: String,
    headers: hyper::HeaderMap,
    body: Value,
}

impl Server {
    async fn accept(&mut self) -> DuplexStream {
        timeout(SECOND, self.0.recv()).await.unwrap().unwrap()
    }

    async fn begin(&mut self) -> (Seen, oneshot::Sender<Response<Full<Bytes>>>) {
        let stream = self.accept().await;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let service = service_fn(move |request: Request<Incoming>| {
                let tx = tx.clone();
                async move {
                    let (parts, data) = request.into_parts();
                    let bytes = data.collect().await.unwrap().to_bytes();
                    let (reply, wait) = oneshot::channel();
                    let record = Seen {
                        route: format!("{} {}", parts.method, parts.uri),
                        headers: parts.headers,
                        body: if bytes.is_empty() {
                            Value::Null
                        } else {
                            serde_json::from_slice(&bytes).unwrap()
                        },
                    };
                    tx.send((record, reply)).unwrap();
                    Ok::<_, Infallible>(wait.await.unwrap())
                }
            });
            let _ = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
        let mut rx = rx;
        rx.recv().await.unwrap()
    }

    async fn answer(&mut self, status: StatusCode, bytes: impl Into<Bytes>) -> Seen {
        let (seen, reply) = self.begin().await;
        reply
            .send(
                Response::builder()
                    .status(status)
                    .body(Full::new(bytes.into()))
                    .unwrap(),
            )
            .unwrap();
        seen
    }

    async fn check(&mut self, route: &str, body: Value, response: &'static str) {
        let seen = self.answer(StatusCode::OK, response).await;
        check_headers(&seen.headers, false);
        assert_eq!(seen.route, route);
        assert_eq!(seen.body, body);
    }

    async fn websocket(
        &mut self,
        path: &str,
        auth: bool,
    ) -> WebSocketStream<TokioAdapter<DuplexStream>> {
        accept_hdr_async(
            self.accept().await,
            |req: &WsRequest, response: WsResponse| {
                assert_eq!(req.uri().to_string(), path);
                check_headers(req.headers(), auth);
                Ok(response)
            },
        )
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn proxy_and_group_shapes_and_selection() {
    let (client, mut server) = pair(false);
    let (adapters, ()) = tokio::join!(
        client.proxies(),
        server.check(
            "GET /proxies",
            Value::Null,
            r#"{"proxies":{
        "a":{"type":"SS","alive":true,"udp":false,"history":[{"delay":3},{"delay":14}]},
        "b":{"type":"Direct","alive":false,"udp":true,"history":[{"delay":0}]},
        "c":{"type":"Other","alive":true,"udp":true,"history":null}
    }}"#
        )
    );
    let proxies = adapters.unwrap();
    assert_eq!(proxies[0].delay_ms.unwrap().get(), 14);
    assert!(proxies[0].alive && !proxies[0].udp);
    assert_eq!(proxies[1].delay_ms, None);
    assert_eq!(proxies[2].name, "c");
    let (groups, ()) =
        tokio::join!(client.groups(), server.check("GET /group", Value::Null,
        r#"{"proxies":[{"type":"URLTest","name":"G","all":["a","b"],"now":"b","fixed":"a"}]}"#));
    let groups = groups.unwrap();
    assert_eq!(groups[0].kind, GroupKind::UrlTest);
    assert_eq!(groups[0].members, ["a", "b"]);
    assert_eq!(groups[0].selected.as_deref(), Some("b"));
    assert_eq!(groups[0].fixed.as_deref(), Some("a"));
    let route = format!("PUT /proxies/{ENCODED}");
    let (result, ()) = tokio::join!(
        client.select_proxy(GROUP, "a"),
        server.check(&route, json!({"name":"a"}), "")
    );
    result.unwrap();
    let route = format!("DELETE /proxies/{ENCODED}");
    let (result, ()) = tokio::join!(
        client.unfix_proxy(GROUP),
        server.check(&route, Value::Null, "")
    );
    result.unwrap();
}

#[tokio::test]
async fn group_order_is_independent_of_map_iteration_and_preserves_members() -> crate::Result<()> {
    let (client, mut server) = pair(false);
    let expected = [
        ("手动选择", "Selector", ["Tokyo", "Paris"]),
        ("节点选择", "Selector", ["自动测速", "DIRECT"]),
        ("Backup", "Fallback", ["Zurich", "Paris"]),
        ("自动测速", "URLTest", ["Tokyo", "Berlin"]),
        ("GLOBAL", "Selector", ["节点选择", "DIRECT"]),
    ];
    let mut upstream =
        expected.map(|(name, kind, all)| json!({"name": name, "type": kind, "all": all}));
    for _ in 0..upstream.len() {
        upstream.rotate_left(1);
        let body = json!({"proxies": upstream}).to_string();
        let (groups, seen) = tokio::join!(client.groups(), server.answer(StatusCode::OK, body));
        assert_eq!(seen.route, "GET /group");
        let groups = groups?;
        assert_eq!(groups.len(), expected.len());
        for (group, (name, _, members)) in groups.iter().zip(expected) {
            assert_eq!(group.name, name);
            assert_eq!(group.members, members);
        }
    }
    Ok(())
}

#[tokio::test]
async fn probe_queries_and_failed_measurements() {
    let (client, mut server) = pair(false);
    let url = "https://a.test/x?a=b&c=d";
    let query = "url=https%3A%2F%2Fa.test%2Fx%3Fa%3Db%26c%3Dd&timeout=1000&expected=200-299";
    for fixed in [true, false] {
        let route = format!("GET /group/{ENCODED}/delay?{query}&keep-fixed={fixed}");
        let (result, ()) = tokio::join!(
            client.test_group_delay(GROUP, url, SECOND, Some("200-299"), fixed),
            server.check(&route, Value::Null, r#"{"a":21,"b":0,"c":null}"#)
        );
        let values = result.unwrap();
        assert_eq!(values["a"].unwrap().get(), 21);
        assert_eq!(values["b"], None);
        assert_eq!(values["c"], None);
    }
    let route = format!("GET /proxies/{ENCODED}/delay?{query}");
    for response in [r#"{"delay":0}"#, r#"{"message":"failed"}"#] {
        let (result, ()) = tokio::join!(
            client.test_proxy_delay(GROUP, url, SECOND, Some("200-299")),
            server.check(&route, Value::Null, response)
        );
        assert!(matches!(result, Err(Error::DelayUnavailable)));
    }
    let (result, _) = tokio::join!(
        client.test_proxy_delay("a", url, SECOND, None),
        server.answer(StatusCode::SERVICE_UNAVAILABLE, "unexpected error")
    );
    assert!(matches!(
        result,
        Err(Error::Status(StatusCode::SERVICE_UNAVAILABLE))
    ));
    let (result, ()) = tokio::join!(
        client.test_proxy_delay(GROUP, url, SECOND, Some("200-299")),
        server.check(&route, Value::Null, r#"{"delay":25}"#)
    );
    assert_eq!(result.unwrap().get(), 25);
    assert!(matches!(
        client
            .test_proxy_delay("a", url, Duration::from_millis(32_768), None)
            .await,
        Err(Error::InvalidRequest)
    ));
    let (result, ()) = tokio::join!(
        client.test_group_delay("a", "https://x", Duration::from_millis(32_768), None, false),
        server.check(
            "GET /group/a/delay?url=https%3A%2F%2Fx&timeout=32768&keep-fixed=false",
            Value::Null,
            "{}"
        )
    );
    result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn reload_gate_is_shared_by_clones_and_mode_is_a_single_field() {
    const STAGE: &str = if cfg!(windows) {
        r"C:\stage\active.yaml"
    } else {
        "/stage/active.yaml"
    };
    let (client, mut server) = pair(false);
    assert!(matches!(
        client.reload_config(Path::new("relative.yaml")).await,
        Err(Error::InvalidRequest)
    ));
    let reload = |client: Client<Mock>| {
        tokio::spawn(async move { client.reload_config(Path::new(STAGE)).await })
    };
    let first = reload(client.clone());
    let (seen, reply) = server.begin().await;
    let second = reload(client.clone());
    assert!(timeout(SECOND, server.0.recv()).await.is_err());
    assert_eq!(seen.route, "PUT /configs?force=true");
    assert_eq!(seen.body, json!({"path":STAGE}));
    reply.send(Response::new(Full::default())).unwrap();
    first.await.unwrap().unwrap();
    server.check(&seen.route, seen.body, "").await;
    second.await.unwrap().unwrap();
    let (result, ()) = tokio::join!(
        client.set_routing_mode(RoutingMode::Direct),
        server.check("PATCH /configs", json!({"mode":"direct"}), "")
    );
    result.unwrap();
}

#[tokio::test]
async fn rules_cache_and_dns() {
    let (client, mut server) = pair(false);
    let (rules, ()) = tokio::join!(client.rules(), server.check("GET /rules", Value::Null,
        r#"{"rules":[{"index":4,"type":"Domain","payload":"a","proxy":"G","extra":{"disabled":true}}]}"#));
    assert!(rules.unwrap()[0].disabled);
    let change = RuleChange {
        index: 4,
        disabled: false,
    };
    assert!(matches!(
        client.set_rules_disabled(&[change, change]).await,
        Err(Error::InvalidRequest)
    ));
    let changes = [change];
    let (result, ()) = tokio::join!(
        client.set_rules_disabled(&changes),
        server.check("PATCH /rules/disable", json!({"4":false}), "")
    );
    result.unwrap();
    let (result, ()) = tokio::join!(
        client.flush_dns_cache(),
        server.check("POST /cache/dns/flush", Value::Null, "")
    );
    result.unwrap();
    let (result, ()) = tokio::join!(
        client.flush_fakeip_cache(),
        server.check("POST /cache/fakeip/flush", Value::Null, "")
    );
    result.unwrap();
    let (result, ()) = tokio::join!(
        client.dns_query("a&b", DnsRecordType::Aaaa),
        server.check(
            "GET /dns/query?name=a%26b&type=AAAA",
            Value::Null,
            r#"{"Status":0,"Answer":[{"type":28,"TTL":60,"name":"a.","data":"::1"}]}"#
        )
    );
    assert_eq!(result.unwrap().answers[0].ttl_seconds, 60);
}

#[tokio::test]
async fn provider_keys_are_authoritative_and_only_real_sets_are_listed() {
    let (client, mut server) = pair(false);
    let (sets, ()) = tokio::join!(
        client.rule_providers(),
        server.check("GET /providers/rules", Value::Null, r#"{"providers":{
            "z":{"name":"alias","type":"Rule","behavior":"Future","vehicleType":"Other","ruleCount":4294967297},
            "a":{"vehicleType":"HTTP","behavior":"Domain","format":"MRS","ruleCount":3,"updatedAt":"2026-01-01T00:00:00Z"}
        }}"#)
    );
    let sets = sets.unwrap();
    assert_eq!(sets[0].name, "a");
    assert_eq!(sets[0].format.as_deref(), Some("MRS"));
    assert_eq!(sets[1].name, "z");
    assert_eq!(sets[1].behavior, "Future");
    assert_eq!(sets[1].rule_count, 4_294_967_297);
    assert_eq!(sets[1].format, None);

    let (sets, ()) = tokio::join!(
        client.proxy_providers(),
        server.check("GET /providers/proxies", Value::Null, r#"{"providers":{
            "group":{"vehicleType":"Compatible","proxies":[{"name":"A"}]},
            "z":{"vehicleType":"Inline","proxies":null,"subscriptionInfo":{"Total":-1}},
            "remote":{"name":"alias","vehicleType":"HTTP","updatedAt":"2026-01-01T00:00:00Z",
                "proxies":[{"name":"東京","extra":true},{"name":"B"}],
                "subscriptionInfo":{"Upload":7,"Download":8,"Total":9007199254740993,"Expire":123,"future":1}},
            "a":{"vehicleType":"Future","updatedAt":"0001-01-01T00:00:00Z","subscriptionInfo":null}
        }}"#)
    );
    let sets = sets.unwrap();
    assert_eq!(sets.len(), 3);
    assert_eq!(sets[0].updated_at, None);
    assert_eq!(sets[1].name, "remote");
    assert_eq!(sets[1].proxies, ["東京", "B"]);
    assert_eq!(
        sets[1].usage,
        Some(crate::model::SubscriptionUsage {
            upload: 7,
            download: 8,
            total: 9_007_199_254_740_993,
            expire: 123,
        })
    );
    assert_eq!(sets[2].proxies, Vec::<String>::new());
    assert_eq!(sets[2].usage, None);
    let (result, _) = tokio::join!(
        client.rule_providers(),
        server.answer(
            StatusCode::OK,
            r#"{"providers":{"bad":{"ruleCount":-1,"vehicleType":"File","behavior":"Domain"}}}"#
        )
    );
    assert!(matches!(result, Err(Error::InvalidResponse)));
}

#[tokio::test]
async fn provider_routes_encode_one_segment_and_accept_empty_replies() {
    let (client, mut server) = pair(false);
    let (result, seen) = tokio::join!(
        client.update_rule_provider(GROUP),
        server.answer(StatusCode::NO_CONTENT, "")
    );
    result.unwrap();
    assert_eq!(seen.route, format!("PUT /providers/rules/{ENCODED}"));
    let (result, seen) = tokio::join!(
        client.update_proxy_provider(GROUP),
        server.answer(StatusCode::SERVICE_UNAVAILABLE, "private")
    );
    assert!(matches!(
        result,
        Err(Error::Status(StatusCode::SERVICE_UNAVAILABLE))
    ));
    assert_eq!(seen.route, format!("PUT /providers/proxies/{ENCODED}"));
    let (result, seen) = tokio::join!(
        client.healthcheck_proxy_provider(GROUP),
        server.answer(StatusCode::NO_CONTENT, "")
    );
    result.unwrap();
    assert_eq!(
        seen.route,
        format!("GET /providers/proxies/{ENCODED}/healthcheck")
    );
    assert_eq!(seen.body, Value::Null);
    let (result, ()) = tokio::join!(client.gc(), server.check("PUT /debug/gc", Value::Null, ""));
    result.unwrap();
    for name in ["", ".", ".."] {
        assert!(matches!(
            client.update_rule_provider(name).await,
            Err(Error::InvalidRequest)
        ));
        assert!(matches!(
            client.healthcheck_proxy_provider(name).await,
            Err(Error::InvalidRequest)
        ));
    }
    assert!(server.0.try_recv().is_err());
}

#[test]
fn connection_process_prefers_the_path() -> Result<(), Box<dyn std::error::Error>> {
    let path = r"C:\Program Files\浏览器\chrome.exe";
    for (process, process_path, expected) in [
        (Some("chrome.exe"), Some(path), Some(path)),
        (None, Some(path), Some(path)),
        (Some("chrome.exe"), Some(""), Some("chrome.exe")),
        (Some("chrome.exe"), None, Some("chrome.exe")),
        (None, None, None),
    ] {
        let mut metadata = json!({"network":"tcp","destinationPort":443});
        if let Some(value) = process {
            metadata["process"] = json!(value);
        }
        if let Some(value) = process_path {
            metadata["processPath"] = json!(value);
        }
        let data = json!({"uploadTotal":1,"downloadTotal":2,"connections":[{
            "id":ID,"metadata":metadata,"upload":1,"download":2,"start":"2026-12-31T12:00:00Z"
        }]});
        let snapshot = crate::wire::connections(&serde_json::to_vec(&data)?)?;
        assert_eq!(snapshot.connections[0].process.as_deref(), expected);
    }
    Ok(())
}

#[tokio::test]
async fn connection_normalization_and_close_scope() {
    let (client, mut server) = pair(false);
    for source in [None, Some("bad ip"), Some("::1")] {
        let mut metadata = json!({"network":"udp","sourcePort":"42","destinationPort":"53","destinationIP":"1.1.1.1"});
        if let Some(src) = source {
            metadata["sourceIP"] = json!(src);
        }
        let mut data = json!({"uploadTotal":1,"downloadTotal":2,"connections":[{
            "id":ID, "metadata":metadata, "upload":1, "download":2,
            "start":"1970-01-01T08:00:01.123456789+08:00","chains":null
        }]});
        if source.is_some() {
            data["connections"][0]["rulePayload"] = json!("google");
        }
        if source == Some("::1") {
            data["connections"][0]["rule"] = json!("RuleSet");
        }
        let (result, seen) = tokio::join!(
            client.connections(),
            server.answer(StatusCode::OK, data.to_string())
        );
        assert_eq!(seen.route, "GET /connections");
        let conn = result.unwrap().connections.remove(0);
        assert_eq!(conn.started_at_unix_ms, 1123);
        assert_eq!(conn.destination_port, 53);
        assert_eq!(
            conn.rule,
            if source == Some("::1") { "RuleSet" } else { "" }
        );
        assert_eq!(
            conn.rule_payload,
            if source.is_some() { "google" } else { "" }
        );
        assert_eq!(conn.chains, Vec::<String>::new());
        assert_eq!(
            conn.source,
            (source == Some("::1")).then(|| "[::1]:42".parse().unwrap())
        );
    }
    let route = format!("DELETE /connections/{ID}");
    let (result, ()) = tokio::join!(
        client.close_connection(ID.parse().unwrap()),
        server.check(&route, Value::Null, "")
    );
    result.unwrap();
    let (result, ()) = tokio::join!(
        client.close_all_connections(),
        server.check("DELETE /connections", Value::Null, "")
    );
    result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn bearer_limits_deadline_and_http_cancellation() {
    let (client, mut server) = pair(true);
    let client = client.with_timeouts(Timeouts {
        request: SECOND,
        idle: SECOND,
        ..Timeouts::default()
    });
    let (result, seen) = tokio::join!(client.version(), server.answer(StatusCode::OK, VERSION));
    assert_eq!(result.unwrap().version, "v1.19.36");
    assert_eq!(seen.route, "GET /version");
    check_headers(&seen.headers, true);
    let (result, _) = tokio::join!(
        client.version(),
        server.answer(StatusCode::OK, vec![b'x'; MAX_RESPONSE_FRAME_SIZE + 1])
    );
    assert!(matches!(result, Err(Error::TooLarge)));
    let (result, mut socket) = tokio::join!(client.version(), server.accept());
    assert!(matches!(result, Err(Error::Timeout)));
    timeout(SECOND, socket.read_to_end(&mut Vec::new()))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn memory_discards_only_tick_zero_and_cancels_without_a_close_handshake() {
    let (client, mut server) = pair(false);
    let mut rx = client.stream_memory();
    for _ in 0..2 {
        let mut socket = server.websocket("/memory", false).await;
        socket
            .send(Message::text(r#"{"inuse":0,"oslimit":0}"#))
            .await
            .unwrap();
        assert!(timeout(Duration::from_millis(50), rx.recv()).await.is_err());
        socket
            .send(Message::text(r#"{"inuse":128,"oslimit":0}"#))
            .await
            .unwrap();
        let sample = timeout(SECOND, rx.recv()).await.unwrap().unwrap();
        assert_eq!(sample.in_use_bytes, 128);
        assert_eq!(sample.os_limit_bytes, None);
        socket.send(Message::text(r#"{"inuse":0}"#)).await.unwrap();
        assert_eq!(
            timeout(SECOND, rx.recv())
                .await
                .unwrap()
                .unwrap()
                .in_use_bytes,
            0
        );
    }
    let mut socket = server.websocket("/memory", false).await;
    drop(rx);
    let end = timeout(Duration::from_millis(1), socket.next())
        .await
        .unwrap();
    assert!(!matches!(end, Some(Ok(_))));
    assert!(
        timeout(Duration::from_secs(20), server.0.recv())
            .await
            .is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn idle_reconnect_bearer_and_bounded_snapshot_lag() {
    let (client, mut server) = pair(true);
    let client = client.with_timeouts(Timeouts {
        request: SECOND,
        idle: SECOND,
        ..Timeouts::default()
    });
    let mut rx = client.stream_traffic();
    let mut silent = server.websocket("/traffic", true).await;
    let started = Instant::now();
    assert!(!matches!(
        timeout(2 * SECOND, silent.next()).await.unwrap(),
        Some(Ok(_))
    ));
    let mut socket = server.websocket("/traffic", true).await;
    assert!(started.elapsed() >= SECOND + Duration::from_millis(250));
    for i in 1..=8 {
        socket
            .send(Message::text(json!({"up":i,"down":12}).to_string()))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(matches!(rx.recv().await, Err(RecvError::Lagged(7))));
    let latest = rx.recv().await.unwrap();
    assert_eq!(latest.upload_bytes_per_second, 8);
    assert_eq!(latest.download_bytes_per_second, 12);
    drop(rx);
    assert!(!matches!(
        timeout(SECOND, socket.next()).await.unwrap(),
        Some(Ok(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn quiet_logs_survive_periodic_idle_timeout_and_reconnect_on_eof() {
    let (client, mut server) = pair(false);
    let mut logs = client.stream_logs(LogLevel::Warning);
    let mut original = server.websocket("/logs?level=warning", false).await;
    let traffic = client.stream_traffic();
    let mut silent = server.websocket("/traffic", false).await;
    assert!(!matches!(
        timeout(11 * SECOND, silent.next()).await.unwrap(),
        Some(Ok(_))
    ));
    let _retry = server.websocket("/traffic", false).await;
    drop(traffic);

    // Several minutes without a log entry must leave the original socket open.
    assert!(timeout(300 * SECOND, server.0.recv()).await.is_err());
    original
        .send(Message::text(
            r#"{"type":"warning","payload":"still here"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(
        timeout(SECOND, logs.recv()).await.unwrap().unwrap().payload,
        "still here"
    );

    drop(original);
    let mut new = server.websocket("/logs?level=warning", false).await;
    drop(logs);
    assert!(!matches!(
        timeout(Duration::from_millis(1), new.next()).await.unwrap(),
        Some(Ok(_))
    ));
    assert!(timeout(SECOND, server.0.recv()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn explicit_log_idle_is_independent_of_periodic_timeout() {
    let (client, mut server) = pair(false);
    let client = client.with_timeouts(Timeouts {
        log_idle: Some(2 * SECOND),
        ..Timeouts::default()
    });
    let _logs = client.stream_logs(LogLevel::Error);
    let mut silent = server.websocket("/logs?level=error", false).await;
    let started = Instant::now();
    assert!(!matches!(
        timeout(3 * SECOND, silent.next()).await.unwrap(),
        Some(Ok(_))
    ));
    assert!(started.elapsed() >= 2 * SECOND);
    let _retry = server.websocket("/logs?level=error", false).await;
}

#[tokio::test(start_paused = true)]
async fn typed_connection_and_log_streams() {
    let (client, mut server) = pair(false);
    assert!(ConnectionIntervalMs::try_from(99).is_err());
    let mut connections = client.stream_connections(100.try_into().unwrap());
    let mut socket = server.websocket("/connections?interval=100", false).await;
    socket
        .send(Message::text(
            r#"{"connections":null,"uploadTotal":3,"downloadTotal":4}"#,
        ))
        .await
        .unwrap();
    assert_eq!(
        timeout(SECOND, connections.recv())
            .await
            .unwrap()
            .unwrap()
            .upload_total_bytes,
        3
    );
    drop(connections);
    let mut logs = client.stream_logs(LogLevel::Warning);
    let mut socket = server.websocket("/logs?level=warning", false).await;
    socket
        .send(Message::text(r#"{"type":"warning","payload":"offline"}"#))
        .await
        .unwrap();
    let entry = timeout(SECOND, logs.recv()).await.unwrap().unwrap();
    assert_eq!(entry.severity, LogSeverity::Warning);
    assert_eq!(entry.payload, "offline");
    assert!(entry.received_at_unix_ms > 0);
}

#[tokio::test(start_paused = true)]
async fn receiver_drop_interrupts_handshake() {
    let (client, mut server) = pair(false);
    let rx = client.stream_traffic();
    let mut socket = server.accept().await;
    drop(rx);
    timeout(
        Duration::from_millis(1),
        socket.read_to_end(&mut Vec::new()),
    )
    .await
    .unwrap()
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn websocket_failure_backoff_caps_and_is_cancellable() {
    let (client, mut server) = pair(false);
    let receiver = client.stream_traffic();
    let mut socket = server.accept().await;
    for millis in [250, 500, 1000, 2000, 4000, 8000, 8000] {
        let started = Instant::now();
        drop(socket);
        socket = timeout(Duration::from_millis(millis + 10), server.0.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(millis));
    }
    drop(socket);
    tokio::task::yield_now().await;
    drop(receiver);
    assert!(timeout(10 * SECOND, server.0.recv()).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn oversized_websocket_message_is_dropped_before_reconnect() {
    let (client, mut server) = pair(false);
    let mut logs = client.stream_logs(LogLevel::Debug);
    let mut socket = server.websocket("/logs?level=debug", false).await;
    let large = json!({"type":"info","payload":"x".repeat(MAX_RESPONSE_FRAME_SIZE)}).to_string();
    // The client can close as soon as it receives the length in the frame header.
    let _ = socket.send(Message::text(large)).await;
    let mut retry = server.websocket("/logs?level=debug", false).await;
    retry
        .send(Message::text(r#"{"type":"debug","payload":"fresh"}"#))
        .await
        .unwrap();
    assert_eq!(
        timeout(SECOND, logs.recv()).await.unwrap().unwrap().payload,
        "fresh"
    );
}

#[tokio::test]
async fn chunked_response_limit_counts_across_frames_without_content_length() {
    let (client, mut server) = pair(false);
    let serve = async {
        let stream = server.accept().await;
        let chunks = service_fn(|_: Request<Incoming>| async {
            let stream = futures_util::stream::iter([
                Ok::<_, Infallible>(hyper::body::Frame::data(Bytes::from(
                    vec![b' '; MAX_RESPONSE_FRAME_SIZE],
                ))),
                Ok(hyper::body::Frame::data(Bytes::from_static(b"x"))),
            ]);
            Ok::<_, Infallible>(Response::new(http_body_util::StreamBody::new(stream)))
        });
        let _ = http1::Builder::new()
            .serve_connection(TokioIo::new(stream), chunks)
            .await;
    };
    let (response, ()) = tokio::join!(client.version(), serve);
    assert!(matches!(response, Err(Error::TooLarge)));
}

#[tokio::test]
async fn runtime_requires_a_listener_mode_and_tun_readback() {
    let (client, mut server) = pair(false);
    let valid = r#"{"mode":"direct","mixed-port":7890,"tun":{"enable":true,"stack":"system"},"other":"ignored"}"#;
    let (reply, ()) = tokio::join!(
        client.runtime(),
        server.check("GET /configs", Value::Null, valid)
    );
    let runtime = reply.unwrap().unwrap();
    assert_eq!(runtime.mixed_port.get(), 7890);
    assert_eq!(runtime.mode, RoutingMode::Direct);
    assert!(runtime.tun_enabled);

    for body in [
        r#"{"mixed-port":7890,"tun":{"enable":true}}"#,
        r#"{"mode":"global","mixed-port":7890,"tun":{}}"#,
    ] {
        let (reply, ()) = tokio::join!(
            client.runtime(),
            server.check("GET /configs", Value::Null, body)
        );
        assert!(matches!(reply, Err(Error::InvalidResponse)));
    }
}

#[tokio::test(start_paused = true)]
async fn startup_waits_for_both_listeners_with_one_deadline() {
    const EARLY: &str = r#"{"mode":"rule","mixed-port":0,"tun":{"enable":false}}"#;
    const BINDING: &str = r#"{"mode":"rule","mixed-port":7890,"tun":{"enable":false}}"#;
    const READY: &str = r#"{"mode":"rule","mixed-port":7890,"tun":{"enable":true}}"#;
    let expected = mihomo_contract::lifecycle::LiveRuntime {
        mixed_port: NonZeroU16::new(7890).unwrap(),
        mode: RoutingMode::Rule,
        tun_enabled: true,
    };
    let (client, mut server) = pair(false);
    let client = client.with_timeouts(Timeouts {
        request: SECOND,
        ..Timeouts::default()
    });
    let (result, ()) = tokio::join!(client.wait_for_runtime(expected), async {
        for body in [EARLY, BINDING, READY] {
            server.check("GET /configs", Value::Null, body).await;
        }
    });
    result.unwrap();
    let (result, ()) = tokio::join!(
        client.wait_for_runtime(expected),
        server.check("GET /configs", Value::Null, "{}")
    );
    assert!(matches!(result, Err(Error::InvalidResponse)));
    let start = Instant::now();
    let (result, ()) = tokio::join!(
        client.wait_for_runtime(expected),
        server.check("GET /configs", Value::Null, BINDING)
    );
    assert!(matches!(result, Err(Error::Timeout)));
    assert_eq!(start.elapsed(), SECOND);
}
