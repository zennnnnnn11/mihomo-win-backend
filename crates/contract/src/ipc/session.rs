use thiserror::Error;

use super::{Envelope, ErrorCode, Request, RequestId, Response, StreamEvent, StreamTopic, VERSION};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SessionError {
    #[error("unsupported protocol version")]
    VersionMismatch,
    #[error("expected exactly one initial hello")]
    Handshake,
    #[error("request IDs must increase and replies must echo the pending or subscribed ID")]
    RequestId,
    #[error("unexpected message direction or closed session")]
    OutOfTurn,
    #[error("response does not match request")]
    WrongResponse,
    #[error("subscription requires a fresh connection after hello")]
    ControlOnly,
    #[error("event does not match the subscribed topic")]
    WrongTopic,
}

// Keep only the response shape and subscription options while awaiting a reply.
#[derive(Debug, Clone, Copy)]
enum Expected {
    Hello,
    Validated,
    Status,
    CoreVersion,
    Proxies,
    Groups,
    ProxyProviders,
    RuleProviders,
    ProxyDelay,
    GroupDelay,
    Rules,
    Connections,
    DnsResult,
    FirewallStatus,
    UwpLoopback,
    Capabilities,
    UpdateStatus,
    UpdateAccepted,
    Applied,
    Subscribed(StreamTopic),
}

impl From<&Request> for Expected {
    fn from(request: &Request) -> Self {
        match request {
            Request::Hello => Self::Hello,
            Request::Validate { .. } => Self::Validated,
            Request::Status
            | Request::Start { .. }
            | Request::Reload { .. }
            | Request::Stop
            | Request::Restart => Self::Status,
            Request::GetCoreVersion => Self::CoreVersion,
            Request::GetProxies => Self::Proxies,
            Request::GetGroups => Self::Groups,
            Request::TestProxyDelay { .. } => Self::ProxyDelay,
            Request::TestGroupDelay { .. } => Self::GroupDelay,
            Request::GetProxyProviders => Self::ProxyProviders,
            Request::GetRuleProviders => Self::RuleProviders,
            Request::GetRules => Self::Rules,
            Request::GetConnections => Self::Connections,
            Request::DnsQuery { .. } => Self::DnsResult,
            Request::GetFirewallStatus | Request::ApplyFirewall | Request::RemoveFirewall => {
                Self::FirewallStatus
            }
            Request::ListUwpLoopback => Self::UwpLoopback,
            Request::GetCapabilities => Self::Capabilities,
            Request::GetUpdateStatus => Self::UpdateStatus,
            Request::TriggerUpdate { .. } => Self::UpdateAccepted,
            Request::SelectProxy { .. }
            | Request::UnfixProxy { .. }
            | Request::SetRoutingMode { .. }
            | Request::SetRulesDisabled { .. }
            | Request::CloseConnection { .. }
            | Request::CloseAllConnections
            | Request::UpdateProxyProvider { .. }
            | Request::UpdateRuleProvider { .. }
            | Request::HealthcheckProxyProvider { .. }
            | Request::RunCoreGc
            | Request::FlushDnsCache
            | Request::FlushFakeIpCache
            | Request::SetUwpLoopbackExemption { .. } => Self::Applied,
            Request::Subscribe { topic } => Self::Subscribed(*topic),
        }
    }
}

#[derive(Debug, Default)]
enum Phase {
    #[default]
    AwaitHello,
    Negotiated(RequestId),
    Control(RequestId),
    Pending(RequestId, Expected),
    Streaming(RequestId, StreamTopic),
    Closed,
}

/// Both peers validate the same sequence. Each transition defaults to closed
/// until the entire message is validated. Authentication belongs to the transport.
#[derive(Debug, Default)]
pub struct Session {
    phase: Phase,
}

impl Session {
    /// A fatal reply is still a valid response. Close the transport after sending it.
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        matches!(self.phase, Phase::Closed)
    }

    /// Only an acknowledged subscription enables event frames.
    #[must_use]
    pub const fn stream_topic(&self) -> Option<StreamTopic> {
        match self.phase {
            Phase::Streaming(_, topic) => Some(topic),
            _ => None,
        }
    }

    /// Register a sent or received request before dispatch.
    ///
    /// # Errors
    /// Rejects incompatible versions, bad handshakes, pipelining, replay and mode changes.
    pub fn on_request(&mut self, request: &Envelope<Request>) -> Result<(), SessionError> {
        let phase = std::mem::replace(&mut self.phase, Phase::Closed);
        if request.version != VERSION {
            return Err(SessionError::VersionMismatch);
        }
        match phase {
            Phase::AwaitHello if request.body != Request::Hello => {
                return Err(SessionError::Handshake);
            }
            Phase::Negotiated(_) | Phase::Control(_) if request.body == Request::Hello => {
                return Err(SessionError::Handshake);
            }
            Phase::Control(_) if matches!(request.body, Request::Subscribe { .. }) => {
                return Err(SessionError::ControlOnly);
            }
            Phase::Negotiated(last) | Phase::Control(last) if request.id <= last => {
                return Err(SessionError::RequestId);
            }
            Phase::Pending(..) | Phase::Streaming(..) | Phase::Closed => {
                return Err(SessionError::OutOfTurn);
            }
            Phase::AwaitHello | Phase::Negotiated(_) | Phase::Control(_) => {}
        }
        self.phase = Phase::Pending(request.id, Expected::from(&request.body));
        Ok(())
    }

    /// Register the corresponding reply. Failed hello and subscription attempts
    /// always close the connection, even for recoverable application errors.
    ///
    /// # Errors
    /// Rejects unsolicited, mismatched or incompatible responses.
    pub fn on_response(&mut self, response: &Envelope<Response>) -> Result<(), SessionError> {
        let Phase::Pending(id, expected) = std::mem::replace(&mut self.phase, Phase::Closed) else {
            return Err(SessionError::OutOfTurn);
        };
        check_reply(id, response)?;
        self.phase = match (expected, &response.body) {
            (Expected::Hello | Expected::Subscribed(_), Response::Error(_))
            | (
                _,
                Response::Error(
                    ErrorCode::VersionMismatch
                    | ErrorCode::AccessDenied
                    | ErrorCode::InvalidRequest,
                ),
            ) => Phase::Closed,
            (Expected::Hello, Response::Hello) => Phase::Negotiated(id),
            (Expected::Subscribed(topic), Response::Subscribed) => Phase::Streaming(id, topic),
            (Expected::Validated, Response::Validated)
            | (Expected::Status, Response::Status(_))
            | (Expected::CoreVersion, Response::CoreVersion(_))
            | (Expected::Proxies, Response::Proxies(_))
            | (Expected::Groups, Response::Groups(_))
            | (Expected::ProxyDelay, Response::ProxyDelay { .. })
            | (Expected::GroupDelay, Response::GroupDelay { .. })
            | (Expected::RuleProviders, Response::RuleProviders(_))
            | (Expected::ProxyProviders, Response::ProxyProviders(_))
            | (Expected::Rules, Response::Rules(_))
            | (Expected::Connections, Response::Connections(_))
            | (Expected::DnsResult, Response::DnsResult(_))
            | (Expected::FirewallStatus, Response::FirewallStatus(_))
            | (Expected::UwpLoopback, Response::UwpLoopback(_))
            | (Expected::Capabilities, Response::Capabilities(_))
            | (Expected::UpdateStatus, Response::UpdateStatus(_))
            | (Expected::UpdateAccepted, Response::UpdateAccepted)
            | (Expected::Applied, Response::Applied)
            | (_, Response::Error(_)) => Phase::Control(id),
            _ => return Err(SessionError::WrongResponse),
        };
        Ok(())
    }

    /// Register one server event. Drop this session and its transport to cancel.
    ///
    /// # Errors
    /// Rejects events before subscription or with a wrong version, ID or topic.
    pub fn on_event(&mut self, event: &Envelope<StreamEvent>) -> Result<(), SessionError> {
        let Phase::Streaming(id, topic) = std::mem::replace(&mut self.phase, Phase::Closed) else {
            return Err(SessionError::OutOfTurn);
        };
        check_reply(id, event)?;
        let matches_topic = match topic {
            StreamTopic::Traffic => matches!(event.body, StreamEvent::Traffic(_)),
            StreamTopic::Memory => matches!(event.body, StreamEvent::Memory(_)),
            StreamTopic::Connections { .. } => matches!(event.body, StreamEvent::Connections(_)),
            StreamTopic::Logs { .. } => matches!(event.body, StreamEvent::Log(_)),
            StreamTopic::LifecycleEvents => matches!(event.body, StreamEvent::Lifecycle(_)),
        };
        if !matches_topic {
            return Err(SessionError::WrongTopic);
        }
        self.phase = Phase::Streaming(id, topic);
        Ok(())
    }
}

fn check_reply<T>(id: RequestId, frame: &Envelope<T>) -> Result<(), SessionError> {
    if frame.version != VERSION {
        return Err(SessionError::VersionMismatch);
    }
    if frame.id != id {
        return Err(SessionError::RequestId);
    }
    Ok(())
}
