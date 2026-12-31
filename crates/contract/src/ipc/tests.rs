mod rpc;
mod stream;

use std::{fmt::Debug, io, num::NonZeroU32};

use tokio::io::{AsyncWriteExt, duplex};

use super::{
    Envelope, ErrorCode, FRAME_TIMEOUT, FrameBody, FrameError, MAX_REQUEST_FRAME_SIZE,
    MAX_RESPONSE_FRAME_SIZE, REQUEST_TIMEOUT, Request, RequestId, Response, Session, SessionError,
    StreamEvent, VERSION, read_frame, write_frame,
};
use crate::{
    controller::{LogEntry, LogSeverity, Rule},
    lifecycle::CoreState,
    windows::{ServiceState, ServiceStatus},
};

fn envelope<T>(id: u64, body: T) -> Envelope<T> {
    Envelope::new(RequestId::new(id).unwrap(), body)
}

fn status() -> Response {
    Response::Status(ServiceStatus {
        state: ServiceState::Running,
        core: Some(CoreState::Running {
            pid: NonZeroU32::new(712).unwrap(),
            generation: 0,
            applied: crate::lifecycle::AppliedConfig {
                digest: crate::update::Sha256Digest([7; 32]),
                runtime: crate::lifecycle::LiveRuntime {
                    mixed_port: 7890.try_into().unwrap(),
                    mode: crate::config::RoutingMode::Rule,
                    tun_enabled: false,
                },
            },
            config: "main.yaml".parse().unwrap(),
        }),
    })
}

fn wire(payload: &[u8]) -> Vec<u8> {
    let mut frame = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    frame.extend_from_slice(payload);
    frame
}

async fn decode(mut bytes: &[u8]) -> Result<Option<Envelope<Request>>, FrameError> {
    read_frame(&mut bytes, FRAME_TIMEOUT).await
}

#[tokio::test]
async fn stable_wire_examples_use_big_endian_payload_lengths() {
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &envelope(1, Request::Hello))
        .await
        .unwrap();
    assert_eq!(bytes, wire(br#"{"version":2,"id":1,"body":"hello"}"#));

    bytes.clear();
    let start = Request::Start {
        config: "a.yaml".parse().unwrap(),
    };
    write_frame(&mut bytes, &envelope(2, start)).await.unwrap();
    assert_eq!(
        bytes,
        wire(br#"{"version":2,"id":2,"body":{"start":{"config":"a.yaml"}}}"#)
    );

    bytes.clear();
    let failure = envelope(2, Response::Error(ErrorCode::InvalidConfig));
    write_frame(&mut bytes, &failure).await.unwrap();
    assert_eq!(
        bytes,
        wire(br#"{"version":2,"id":2,"body":{"error":"invalid_config"}}"#)
    );
    let decoded = read_frame::<Response>(&mut bytes.as_slice(), FRAME_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(decoded, Some(failure));
}

#[tokio::test]
async fn fragmented_duplex_round_trip_with_one_byte_capacity() {
    let (mut client, mut server) = duplex(1);
    let request = envelope(2, Request::Status);
    let reply = envelope(2, status());
    let client_side = async {
        write_frame(&mut client, &request).await.unwrap();
        let received = read_frame::<Response>(&mut client, REQUEST_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(received, Some(reply.clone()));
    };
    let server_side = async {
        let received = read_frame::<Request>(&mut server, FRAME_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(received, Some(request.clone()));
        write_frame(&mut server, &reply).await.unwrap();
    };
    tokio::join!(client_side, server_side);
}

#[tokio::test]
async fn consecutive_frames_end_at_clean_eof() {
    let mut bytes = Vec::new();
    let first = envelope(1, Request::Hello);
    let second = envelope(2, Request::Status);
    write_frame(&mut bytes, &first).await.unwrap();
    write_frame(&mut bytes, &second).await.unwrap();
    let mut reader = bytes.as_slice();
    assert_eq!(
        read_frame(&mut reader, FRAME_TIMEOUT).await.unwrap(),
        Some(first)
    );
    assert_eq!(
        read_frame(&mut reader, FRAME_TIMEOUT).await.unwrap(),
        Some(second)
    );
    assert!(
        read_frame::<Request>(&mut reader, FRAME_TIMEOUT)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn every_truncation_boundary_is_distinguishable_from_clean_eof() {
    let json = br#"{"version":2,"id":7,"body":"stop"}"#;
    let valid = wire(json);
    assert!(decode(&[]).await.unwrap().is_none());
    for end in 1..4 {
        assert!(matches!(
            decode(&valid[..end]).await,
            Err(FrameError::TruncatedHeader)
        ));
    }
    for end in 4..valid.len() {
        assert!(matches!(
            decode(&valid[..end]).await,
            Err(FrameError::TruncatedPayload { expected }) if expected == json.len()
        ));
    }
}

#[tokio::test]
async fn invalid_lengths_do_not_consume_or_wait_for_body() {
    assert!(matches!(decode(&[0; 4]).await, Err(FrameError::Empty)));
    reject_oversize_header::<Request>(MAX_REQUEST_FRAME_SIZE).await;
    reject_oversize_header::<Response>(MAX_RESPONSE_FRAME_SIZE).await;
    reject_oversize_header::<StreamEvent>(MAX_RESPONSE_FRAME_SIZE).await;
}

async fn reject_oversize_header<T: FrameBody>(max: usize) {
    for size in [u32::try_from(max + 1).unwrap(), u32::MAX] {
        let bytes = [size.to_be_bytes().as_slice(), b"untouched"].concat();
        let mut reader = bytes.as_slice();
        assert!(matches!(
            read_frame::<T>(&mut reader, FRAME_TIMEOUT).await,
            Err(FrameError::TooLarge { limit }) if limit == max
        ));
        assert_eq!(reader, b"untouched");
    }
}

#[tokio::test]
async fn exact_limits_round_trip_and_oversized_writes_are_atomic() {
    assert_eq!(MAX_REQUEST_FRAME_SIZE, 65_536);
    assert_eq!(MAX_RESPONSE_FRAME_SIZE, 4_194_304);
    check_limit(MAX_REQUEST_FRAME_SIZE, |proxy| Request::TestProxyDelay {
        probe: crate::controller::DelayProbeOverride::default(),
        proxy,
    })
    .await;
    check_limit(MAX_RESPONSE_FRAME_SIZE, |payload| {
        Response::Rules(vec![Rule {
            index: 0,
            kind: "DOMAIN".into(),
            payload,
            target: "DIRECT".into(),
            disabled: false,
        }])
    })
    .await;
    check_limit(MAX_RESPONSE_FRAME_SIZE, |payload| {
        StreamEvent::Log(LogEntry {
            received_at_unix_ms: 0,
            severity: LogSeverity::Info,
            payload,
        })
    })
    .await;
}

async fn check_limit<T: FrameBody + Debug + PartialEq>(max: usize, make: impl Fn(String) -> T) {
    let overhead = serde_json::to_vec(&envelope(1, make(String::new())))
        .unwrap()
        .len();
    let frame = envelope(1, make("a".repeat(max - overhead)));
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &frame).await.unwrap();
    assert_eq!(bytes.len(), max + 4);
    let decoded = read_frame::<T>(&mut bytes.as_slice(), FRAME_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(decoded, Some(frame));

    bytes.clear();
    let oversized = envelope(1, make("a".repeat(max - overhead + 1)));
    assert!(matches!(
        write_frame(&mut bytes, &oversized).await,
        Err(FrameError::TooLarge { limit }) if limit == max
    ));
    assert_eq!(bytes, b"");
}

#[tokio::test]
async fn escaped_bytes_count_toward_the_limit() {
    let frame = envelope(
        1,
        Request::TestProxyDelay {
            probe: crate::controller::DelayProbeOverride::default(),
            proxy: "\n".repeat(MAX_REQUEST_FRAME_SIZE / 2),
        },
    );
    let mut bytes = Vec::new();
    assert!(matches!(
        write_frame(&mut bytes, &frame).await,
        Err(FrameError::TooLarge {
            limit: MAX_REQUEST_FRAME_SIZE
        })
    ));
    assert_eq!(bytes, b"");
}

#[tokio::test]
async fn malformed_or_ambiguous_commands_are_rejected() {
    for invalid in [b"\xff".as_slice(), b"null", br#" [1,1,"stop"]"#] {
        assert!(matches!(
            decode(&wire(invalid)).await,
            Err(FrameError::InvalidEnvelope)
        ));
    }
    for json in [
        b"{".as_slice(),
        b"{\"version\":2,\"id\":1,\"body\":\"\xff\"}",
        br#"{"version":2,"id":0,"body":"hello"}"#,
        br#"{"version":2,"id":1,"id":2,"body":"hello"}"#,
        br#"{"version":2,"id":1,"body":"hello","sid":"SY"}"#,
        br#"{"version":2,"id":1,"body":"hello"}{}"#,
        br#"{"version":2,"id":1,"body":"exec"}"#,
        br#"{"version":2,"id":1,"body":{"start":{"config":"../bad.yaml"}}}"#,
        br#"{"version":2,"id":1,"body":{"start":{"config":"a.yaml","exe":"x"}}}"#,
        br#"{"version":2,"id":1,"body":{"start":{"config":"a.yaml","config":"b.yaml"}}}"#,
        br#"{"version":2,"id":1,"body":{"stop":null,"restart":null}}"#,
    ] {
        assert!(
            matches!(decode(&wire(json)).await, Err(FrameError::Json(_))),
            "{json:?}"
        );
    }
}

#[tokio::test]
async fn check_version_before_interpreting_unknown_body_or_emitting_bytes() {
    let previous = wire(br#"{"version":1,"id":1,"body":"hello"}"#);
    assert!(matches!(decode(&previous).await,
        Err(FrameError::VersionMismatch { received: 1, id }) if id.get() == 1));
    let future = wire(br#"{"version":3,"id":3,"body":{"future":42}}"#);
    assert!(matches!(decode(&future).await,
        Err(FrameError::VersionMismatch { received: 3, id }) if id.get() == 3));
    let mut bytes = Vec::new();
    let mut old = envelope(3, Response::Hello);
    old.version = 0;
    assert!(matches!(
        write_frame(&mut bytes, &old).await,
        Err(FrameError::VersionMismatch { received: 0, .. })
    ));
    assert_eq!(bytes, b"");
}

#[tokio::test(start_paused = true)]
async fn partial_reads_and_blocked_writes_have_deadlines() {
    let (mut client, mut server) = duplex(4);
    client.write_all(&[0, 0, 0, 4]).await.unwrap();
    assert!(matches!(
        read_frame::<Request>(&mut server, FRAME_TIMEOUT).await,
        Err(FrameError::Timeout)
    ));
    assert!(matches!(
        write_frame(&mut server, &envelope(1, Response::Hello)).await,
        Err(FrameError::Timeout)
    ));
}

#[tokio::test]
async fn transport_errors_retain_their_source() {
    let (mut writer, reader) = duplex(1);
    drop(reader);
    assert!(
        matches!(write_frame(&mut writer, &envelope(1, Request::Hello)).await,
        Err(FrameError::Io(err)) if err.kind() == io::ErrorKind::BrokenPipe)
    );
}

fn ready_session() -> Session {
    let mut session = Session::default();
    session.on_request(&envelope(1, Request::Hello)).unwrap();
    session.on_response(&envelope(1, Response::Hello)).unwrap();
    session
}

#[test]
fn handshake_is_required_once_and_requests_are_single_flight() {
    let mut session = Session::default();
    assert_eq!(
        session.on_request(&envelope(1, Request::Stop)),
        Err(SessionError::Handshake)
    );
    assert_eq!(
        session.on_request(&envelope(2, Request::Hello)),
        Err(SessionError::OutOfTurn)
    );
    assert_eq!(
        ready_session().on_request(&envelope(2, Request::Hello)),
        Err(SessionError::Handshake)
    );

    let mut session = Session::default();
    session.on_request(&envelope(1, Request::Hello)).unwrap();
    assert_eq!(
        session.on_request(&envelope(
            2,
            Request::Start {
                config: "a.yaml".parse().unwrap()
            }
        )),
        Err(SessionError::OutOfTurn)
    );
}

#[test]
fn enforce_request_ids_version_and_response_kinds() {
    let mut session = ready_session();
    assert_eq!(
        session.on_request(&envelope(1, Request::Status)),
        Err(SessionError::RequestId)
    );
    let mut session = ready_session();
    session.on_request(&envelope(2, Request::Status)).unwrap();
    assert_eq!(
        session.on_response(&envelope(3, status())),
        Err(SessionError::RequestId)
    );

    let mut session = ready_session();
    session.on_request(&envelope(2, Request::Stop)).unwrap();
    assert_eq!(
        session.on_response(&envelope(2, Response::Validated)),
        Err(SessionError::WrongResponse)
    );

    let mut mismatched = envelope(2, Request::Restart);
    mismatched.version = VERSION + 1;
    assert_eq!(
        ready_session().on_request(&mismatched),
        Err(SessionError::VersionMismatch)
    );
    let mut session = ready_session();
    session.on_request(&envelope(2, Request::Restart)).unwrap();
    let mut response = envelope(2, status());
    response.version = VERSION + 1;
    assert_eq!(
        session.on_response(&response),
        Err(SessionError::VersionMismatch)
    );
}

#[test]
fn application_errors_allow_retry_but_access_denial_is_terminal() {
    let mut session = ready_session();
    let check = Request::Validate {
        config: "a.yaml".parse().unwrap(),
    };
    session.on_request(&envelope(2, check.clone())).unwrap();
    session
        .on_response(&envelope(2, Response::Error(ErrorCode::Busy)))
        .unwrap();
    assert!(!session.is_closed());
    session.on_request(&envelope(3, check)).unwrap();
    session
        .on_response(&envelope(3, Response::Validated))
        .unwrap();
    session.on_request(&envelope(4, Request::Status)).unwrap();
    session.on_response(&envelope(4, status())).unwrap();
    session.on_request(&envelope(5, Request::Stop)).unwrap();
    session
        .on_response(&envelope(5, Response::Error(ErrorCode::AccessDenied)))
        .unwrap();
    assert!(session.is_closed());
    assert_eq!(
        session.on_request(&envelope(6, Request::Status)),
        Err(SessionError::OutOfTurn)
    );
}

#[test]
fn a_failed_hello_or_unsolicited_reply_closes_the_session() {
    let mut session = Session::default();
    session.on_request(&envelope(1, Request::Hello)).unwrap();
    session
        .on_response(&envelope(1, Response::Error(ErrorCode::Busy)))
        .unwrap();
    assert!(session.is_closed());

    let mut session = Session::default();
    assert_eq!(
        session.on_response(&envelope(1, Response::Hello)),
        Err(SessionError::OutOfTurn)
    );
    assert!(session.is_closed());
}

#[tokio::test]
async fn lifecycle_requests_round_trip_with_their_success_responses() {
    let config = || "main.yaml".parse().unwrap();
    let exchanges = [
        (Request::Hello, Response::Hello),
        (Request::Status, status()),
        (Request::Validate { config: config() }, Response::Validated),
        (Request::Start { config: config() }, status()),
        (Request::Reload { config: config() }, status()),
        (Request::Restart, status()),
        (
            Request::Stop,
            Response::Status(ServiceStatus {
                state: ServiceState::Running,
                core: Some(CoreState::Stopped),
            }),
        ),
    ];
    check_exchanges(exchanges).await;
}

async fn check_exchanges(exchanges: impl IntoIterator<Item = (Request, Response)>) {
    let mut session = Session::default();
    for (id, (request, response)) in (1..).zip(exchanges) {
        let request = envelope(id, request);
        let response = envelope(id, response);
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &request).await.unwrap();
        write_frame(&mut bytes, &response).await.unwrap();
        let mut reader = bytes.as_slice();
        let received = read_frame::<Request>(&mut reader, FRAME_TIMEOUT)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, request);
        session.on_request(&received).unwrap();
        let reply = read_frame::<Response>(&mut reader, REQUEST_TIMEOUT)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply, response);
        session.on_response(&reply).unwrap();
    }
    assert!(!session.is_closed());
}

#[test]
fn handshake_and_stream_setup_are_neither_read_retries_nor_mutations() {
    for request in [
        Request::Hello,
        Request::Subscribe {
            topic: super::StreamTopic::LifecycleEvents,
        },
    ] {
        assert!(!request.is_read_only());
        assert!(!request.mutates());
    }
    assert!(Request::Status.is_read_only());
    assert!(!Request::Status.mutates());
    for request in [
        Request::Restart,
        Request::SetRoutingMode {
            mode: crate::config::RoutingMode::Global,
        },
    ] {
        assert!(!request.is_read_only());
        assert!(request.mutates());
    }
}
