use tokio::io::duplex;

use super::{envelope, ready_session};
use crate::{
    config::LogLevel,
    controller::{Connections, LogEntry, LogSeverity, Memory, Traffic},
    ipc::{
        ErrorCode, FRAME_TIMEOUT, FrameError, Request, Response, Session, SessionError,
        StreamEvent, StreamTopic, VERSION, read_frame, write_frame,
    },
    lifecycle::CoreState,
};

fn subscribe(topic: StreamTopic) -> Session {
    let mut session = ready_session();
    session
        .on_request(&envelope(2, Request::Subscribe { topic }))
        .unwrap();
    assert_eq!(session.stream_topic(), None);
    session
        .on_response(&envelope(2, Response::Subscribed))
        .unwrap();
    assert_eq!(session.stream_topic(), Some(topic));
    session
}

fn traffic() -> StreamEvent {
    StreamEvent::Traffic(Traffic {
        upload_bytes_per_second: 1,
        download_bytes_per_second: 2,
    })
}

#[tokio::test]
async fn all_topics_accept_repeated_typed_events_after_acknowledgement() {
    for (topic, event) in [
        (StreamTopic::Traffic, traffic()),
        (
            StreamTopic::Memory,
            StreamEvent::Memory(Memory {
                in_use_bytes: 42,
                os_limit_bytes: None,
            }),
        ),
        (
            StreamTopic::Connections {
                interval: 100.try_into().unwrap(),
            },
            StreamEvent::Connections(Connections {
                upload_total_bytes: 1,
                download_total_bytes: 2,
                connections: vec![],
            }),
        ),
        (
            StreamTopic::Logs {
                level: LogLevel::Info,
            },
            StreamEvent::Log(LogEntry {
                received_at_unix_ms: 0,
                severity: LogSeverity::Warning,
                payload: "sample".into(),
            }),
        ),
        (
            StreamTopic::LifecycleEvents,
            StreamEvent::Lifecycle(CoreState::Stopped),
        ),
    ] {
        let mut session = ready_session();
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &envelope(2, Request::Subscribe { topic }))
            .await
            .unwrap();
        write_frame(&mut bytes, &envelope(2, Response::Subscribed))
            .await
            .unwrap();
        let frame = envelope(2, event);
        for _ in 0..2 {
            write_frame(&mut bytes, &frame).await.unwrap();
        }
        let mut reader = bytes.as_slice();
        let request = read_frame::<Request>(&mut reader, FRAME_TIMEOUT)
            .await
            .unwrap()
            .unwrap();
        session.on_request(&request).unwrap();
        let reply = read_frame::<Response>(&mut reader, FRAME_TIMEOUT)
            .await
            .unwrap()
            .unwrap();
        session.on_response(&reply).unwrap();
        assert_eq!(session.stream_topic(), Some(topic));
        for _ in 0..2 {
            let received = read_frame::<StreamEvent>(&mut reader, FRAME_TIMEOUT)
                .await
                .unwrap()
                .unwrap();
            session.on_event(&received).unwrap();
            assert_eq!(received, frame);
            assert_eq!(session.stream_topic(), Some(topic));
        }
        assert!(
            read_frame::<StreamEvent>(&mut reader, FRAME_TIMEOUT)
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn subscription_is_exclusive_and_requires_a_fresh_negotiation() {
    let mut control = ready_session();
    control
        .on_request(&envelope(2, Request::GetGroups))
        .unwrap();
    control
        .on_response(&envelope(2, Response::Groups(vec![])))
        .unwrap();
    assert_eq!(
        control.on_request(&envelope(
            3,
            Request::Subscribe {
                topic: StreamTopic::Traffic
            }
        )),
        Err(SessionError::ControlOnly)
    );
    assert!(control.is_closed());

    for request in [
        Request::Status,
        Request::Subscribe {
            topic: StreamTopic::Memory,
        },
    ] {
        let mut stream = subscribe(StreamTopic::Traffic);
        assert_eq!(
            stream.on_request(&envelope(3, request)),
            Err(SessionError::OutOfTurn)
        );
        assert!(stream.is_closed());
    }
    let mut stream = subscribe(StreamTopic::Traffic);
    assert_eq!(
        stream.on_response(&envelope(2, Response::Subscribed)),
        Err(SessionError::OutOfTurn)
    );
    assert!(stream.is_closed());
}

#[test]
fn an_event_requires_a_successful_subscription() {
    let mut pending = ready_session();
    pending
        .on_request(&envelope(
            2,
            Request::Subscribe {
                topic: StreamTopic::Traffic,
            },
        ))
        .unwrap();
    let mut rejected = ready_session();
    rejected
        .on_request(&envelope(
            2,
            Request::Subscribe {
                topic: StreamTopic::Traffic,
            },
        ))
        .unwrap();
    rejected
        .on_response(&envelope(2, Response::Error(ErrorCode::Busy)))
        .unwrap();
    assert!(rejected.is_closed());

    for mut session in [Session::default(), ready_session(), pending, rejected] {
        assert_eq!(
            session.on_event(&envelope(2, traffic())),
            Err(SessionError::OutOfTurn)
        );
        assert!(session.is_closed());
    }
}

#[test]
fn subscription_id_version_and_topic_are_bound_until_disconnect() {
    let mut future = envelope(2, traffic());
    future.version = VERSION + 1;
    for (event, error) in [
        (future, SessionError::VersionMismatch),
        (envelope(3, traffic()), SessionError::RequestId),
        (
            envelope(2, StreamEvent::Lifecycle(CoreState::Stopped)),
            SessionError::WrongTopic,
        ),
    ] {
        let mut session = subscribe(StreamTopic::Traffic);
        assert_eq!(session.on_event(&event), Err(error));
        assert!(session.is_closed());
        assert_eq!(session.stream_topic(), None);
        assert_eq!(
            session.on_event(&envelope(2, traffic())),
            Err(SessionError::OutOfTurn)
        );
    }
}

#[tokio::test]
async fn snapshots_and_connection_events_have_disjoint_wire_shapes() {
    let snapshot = Connections {
        upload_total_bytes: 0,
        download_total_bytes: 0,
        connections: vec![],
    };
    let mut bytes = Vec::new();
    write_frame(
        &mut bytes,
        &envelope(2, Response::Connections(snapshot.clone())),
    )
    .await
    .unwrap();
    assert!(matches!(
        read_frame::<StreamEvent>(&mut bytes.as_slice(), FRAME_TIMEOUT).await,
        Err(FrameError::Json(_))
    ));
    bytes.clear();
    write_frame(&mut bytes, &envelope(2, StreamEvent::Connections(snapshot)))
        .await
        .unwrap();
    assert!(matches!(
        read_frame::<Response>(&mut bytes.as_slice(), FRAME_TIMEOUT).await,
        Err(FrameError::Json(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn stalled_stream_does_not_block_an_independent_control_connection() {
    let (mut stream_tx, _stream_rx) = duplex(1);
    let (mut control_tx, mut control_rx) = duplex(256);
    let mut stream = subscribe(StreamTopic::Traffic);
    let mut control = ready_session();
    let event = envelope(2, traffic());
    stream.on_event(&event).unwrap();
    let pending_write = write_frame(&mut stream_tx, &event);
    tokio::pin!(pending_write);
    tokio::select! {
        biased;
        _ = &mut pending_write => panic!("stream should be blocked"),
        () = async {} => {}
    }
    control
        .on_request(&envelope(2, Request::GetGroups))
        .unwrap();
    write_frame(&mut control_tx, &envelope(2, Response::Groups(vec![])))
        .await
        .unwrap();
    let reply = read_frame::<Response>(&mut control_rx, FRAME_TIMEOUT)
        .await
        .unwrap()
        .unwrap();
    control.on_response(&reply).unwrap();
    assert!(matches!(pending_write.await, Err(FrameError::Timeout)));
    assert!(!control.is_closed());
}
