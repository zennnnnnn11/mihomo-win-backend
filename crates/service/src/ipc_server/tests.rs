use super::*;
use mihomo_contract::ipc::REQUEST_TIMEOUT;
use mihomo_contract::windows::{ServiceState, ServiceStatus};
use tokio::{
    io::{DuplexStream, duplex},
    sync::broadcast,
};

struct Mock(broadcast::Sender<CoreState>);

#[allow(clippy::unused_async_trait_impl, reason = "synchronous test double")]
impl Backend for Mock {
    async fn request(&self, request: Request) -> Rpc {
        match request {
            Request::Status => Ok(Response::Status(ServiceStatus {
                state: ServiceState::Running,
                core: Some(CoreState::Stopped),
            })),
            Request::GetCapabilities => Ok(Response::Capabilities(
                mihomo_contract::ipc::Capabilities::default(),
            )),
            Request::GetRules => Ok(Response::Rules(vec![])),
            _ => Err(Error::InvalidState),
        }
    }
    async fn list(&self) -> Result<Vec<LoopbackStatus>, Error> {
        Ok(vec![LoopbackStatus {
            app_container_sid: "S-1-15-2-42".into(),
            display_name: "demo".into(),
            exempt: false,
        }])
    }
    async fn exempt(&self, sid: String, value: bool) -> Rpc {
        assert_eq!(sid, "S-1-15-2-42");
        assert!(value);
        Ok(Response::Applied)
    }
    fn subscribe(&self, topic: StreamTopic) -> Result<Subscription, Error> {
        assert_eq!(topic, StreamTopic::LifecycleEvents);
        Ok(Subscription {
            feed: Feed::Lifecycle(self.0.subscribe()),
            generation: None,
        })
    }
}

fn pair(max_frames: usize) -> (DuplexStream, broadcast::Sender<CoreState>) {
    let (io, client) = duplex(8192);
    let mock = Mock(broadcast::channel(2).0);
    let tx = mock.0.clone();
    tokio::spawn(async move {
        let mut frames = 0;
        connection(io, &mock, &Limits::default(), |_| {
            frames += 1;
            if frames <= max_frames {
                Admission::Allow
            } else {
                Admission::Deny
            }
        })
        .await;
    });
    (client, tx)
}

async fn rpc(client: &mut DuplexStream, n: u64, request: Request) -> Response {
    let id = NonZeroU64::new(n).unwrap();
    write_frame(client, &Envelope::new(id, request))
        .await
        .unwrap();
    let reply = read_frame::<Response>(client, REQUEST_TIMEOUT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply.id, id);
    reply.body
}

#[tokio::test]
async fn handshake_order_dispatch_monotone_ids_and_per_frame_auth() {
    let (mut c, _) = pair(10);
    assert_eq!(
        rpc(&mut c, 1, Request::Status).await,
        Response::Error(Error::InvalidRequest)
    );
    let (mut c, _) = pair(10);
    assert_eq!(rpc(&mut c, 1, Request::Hello).await, Response::Hello);
    assert!(matches!(
        rpc(&mut c, 2, Request::Status).await,
        Response::Status(_)
    ));
    assert_eq!(
        rpc(&mut c, 3, Request::GetRules).await,
        Response::Rules(vec![])
    );
    assert_eq!(
        rpc(&mut c, 3, Request::Status).await,
        Response::Error(Error::InvalidRequest)
    );
    assert!(
        read_frame::<Response>(&mut c, FRAME_TIMEOUT)
            .await
            .unwrap()
            .is_none()
    );
    let (mut c, _) = pair(1);
    assert_eq!(rpc(&mut c, 1, Request::Hello).await, Response::Hello);
    assert_eq!(
        rpc(&mut c, 2, Request::Status).await,
        Response::Error(Error::AccessDenied)
    );
}

#[tokio::test]
async fn policy_capabilities_are_read_only_and_authenticated_on_each_frame() {
    assert!(!Request::GetCapabilities.mutates());
    let (mut c, _) = pair(2);
    assert_eq!(rpc(&mut c, 1, Request::Hello).await, Response::Hello);
    assert!(matches!(
        rpc(&mut c, 2, Request::GetCapabilities).await,
        Response::Capabilities(_)
    ));
    assert_eq!(
        rpc(&mut c, 3, Request::GetCapabilities).await,
        Response::Error(Error::AccessDenied)
    );
}

async fn list(c: &mut DuplexStream, n: u64) -> AppContainerId {
    let Response::UwpLoopback(items) = rpc(c, n, Request::ListUwpLoopback).await else {
        panic!("list")
    };
    items[0].id
}

#[tokio::test]
async fn only_latest_enumeration_on_this_connection_can_change_loopback() {
    let (mut a, _) = pair(10);
    let (mut b, _) = pair(10);
    for c in [&mut a, &mut b] {
        assert_eq!(rpc(c, 1, Request::Hello).await, Response::Hello);
    }
    let id = list(&mut a, 2).await;
    assert_ne!(id, list(&mut b, 2).await);
    let set = Request::SetUwpLoopbackExemption { id, exempt: true };
    assert_eq!(rpc(&mut a, 3, set.clone()).await, Response::Applied);
    assert_eq!(
        rpc(&mut b, 3, set.clone()).await,
        Response::Error(Error::InvalidRequest)
    );
    assert_ne!(id, list(&mut a, 4).await);
    assert_eq!(
        rpc(&mut a, 5, set).await,
        Response::Error(Error::InvalidRequest)
    );
}

#[tokio::test]
async fn subscription_is_exclusive_and_reuses_the_subscription_id() {
    let request = Request::Subscribe {
        topic: StreamTopic::LifecycleEvents,
    };
    let (mut c, tx) = pair(100);
    rpc(&mut c, 1, Request::Hello).await;
    assert_eq!(rpc(&mut c, 7, request.clone()).await, Response::Subscribed);
    tx.send(CoreState::Stopped).unwrap();
    let frame = read_frame::<StreamEvent>(&mut c, FRAME_TIMEOUT)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(frame.id.get(), 7);
    assert_eq!(frame.body, StreamEvent::Lifecycle(CoreState::Stopped));
    write_frame(
        &mut c,
        &Envelope::new(NonZeroU64::new(8).unwrap(), Request::Status),
    )
    .await
    .unwrap();
    assert!(
        read_frame::<StreamEvent>(&mut c, FRAME_TIMEOUT)
            .await
            .unwrap()
            .is_none()
    );
    let (mut c, _) = pair(10);
    rpc(&mut c, 1, Request::Hello).await;
    rpc(&mut c, 2, Request::Status).await;
    assert_eq!(
        rpc(&mut c, 3, request).await,
        Response::Error(Error::InvalidRequest)
    );
}

#[test]
fn owner_rate_window_and_control_reserve() {
    let limits = Limits::default();
    let now = Instant::now();
    let mut limiter = limits.mutations.lock().unwrap();
    for _ in 0..30 {
        assert!(limiter.take(now));
    }
    assert!(!limiter.take(now));
    assert!(limiter.take(now + Duration::from_secs(10)));
    assert_eq!(limits.streams.available_permits(), 6);
    assert!(
        Request::TestGroupDelay {
            group: "g".into(),
            probe: mihomo_contract::controller::DelayProbeOverride::default(),
            keep_fixed: false
        }
        .mutates()
    );
    assert!(!Request::Status.mutates());
    assert!(!Request::GetRuleProviders.mutates());
    assert!(!Request::GetProxyProviders.mutates());
    assert!(Request::RunCoreGc.mutates());
    assert!(Request::HealthcheckProxyProvider { name: "p".into() }.mutates());
}

#[tokio::test(start_paused = true)]
async fn incomplete_request_expires_before_dispatch() {
    use tokio::io::AsyncWriteExt;
    let (mut c, _) = pair(1);
    c.write_all(&[0, 0, 0, 10, b'{']).await.unwrap();
    let start = Instant::now();
    assert!(
        read_frame::<Response>(&mut c, REQUEST_TIMEOUT)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(start.elapsed(), FRAME_TIMEOUT);
}

#[tokio::test]
async fn inactive_owner_gets_eof_instead_of_terminal_rejection() -> std::io::Result<()> {
    let (server, mut client) = duplex(8192);
    let task = tokio::spawn(async move {
        connection(
            server,
            &Mock(broadcast::channel(2).0),
            &Limits::default(),
            |_| Admission::Disconnected,
        )
        .await;
    });
    write_frame(&mut client, &Envelope::new(NonZeroU64::MIN, Request::Hello))
        .await
        .map_err(std::io::Error::other)?;
    assert!(matches!(
        read_frame::<Response>(&mut client, REQUEST_TIMEOUT).await,
        Ok(None)
    ));
    task.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn inactive_stream_is_revoked_on_idle_tick_or_before_event() -> std::io::Result<()> {
    for send in [false, true] {
        // Hello, subscribe and the interval's immediate first tick are allowed.
        let (mut client, events) = pair(3);
        assert_eq!(rpc(&mut client, 1, Request::Hello).await, Response::Hello);
        assert_eq!(
            rpc(
                &mut client,
                2,
                Request::Subscribe {
                    topic: StreamTopic::LifecycleEvents
                }
            )
            .await,
            Response::Subscribed
        );
        let start = Instant::now();
        if send {
            events
                .send(CoreState::Stopped)
                .map_err(std::io::Error::other)?;
        }
        assert!(matches!(
            read_frame::<StreamEvent>(&mut client, FRAME_TIMEOUT).await,
            Ok(None)
        ));
        assert_eq!(
            start.elapsed(),
            if send {
                Duration::ZERO
            } else {
                Duration::from_secs(1)
            }
        );
    }
    Ok(())
}
