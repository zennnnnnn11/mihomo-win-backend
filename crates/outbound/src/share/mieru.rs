use super::syntax::{ShareBody, ShareParameter, ShareUri, Slot, integer, known_token};
use crate::MieruNode;

pub(super) fn parse(body: ShareBody<'_>) -> Option<impl Iterator<Item = MieruNode> + use<>> {
    let uri = ShareUri::read(body.endpoint, false)?;
    let mut draft = MieruDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }

    let (username, password) = uri.credentials();
    let base = MieruNode {
        name: body.name().or(draft.profile.value),
        server: uri.server(),
        username: username.or(draft.username.value),
        password: password.or(draft.password.value),
        multiplexing: draft.multiplexing.value,
        handshake_mode: draft.handshake_mode.value,
        traffic_pattern: draft.traffic_pattern.value,
        udp: draft.udp.value,
        ..MieruNode::default()
    };
    // Query ports replace the authority entirely. Pair lists by position,
    // retaining unmatched items without repeating any earlier port or transport.
    let mut ports = draft.ports;
    if ports.is_empty() {
        ports.push(uri.port_raw.to_owned());
    }
    let protocols = if draft.protocols.is_empty() {
        draft.transports
    } else {
        draft.protocols
    };
    let count = ports.len().max(protocols.len());
    let mut ports = ports.into_iter();
    let mut protocols = protocols.into_iter();
    Some((0..count).map(move |_| {
        let raw = ports.next();
        let port = raw.as_deref().and_then(integer);
        MieruNode {
            port,
            port_range: raw.filter(|s| port.is_none() && s.contains('-')),
            transport: protocols.next().map(|s| known_token(s, &["TCP", "UDP"])),
            ..base.clone()
        }
    }))
}

fn handshake(value: String) -> String {
    known_token(
        value,
        &[
            "HANDSHAKE_DEFAULT",
            "HANDSHAKE_STANDARD",
            "HANDSHAKE_NO_WAIT",
        ],
    )
}

#[derive(Default)]
struct MieruDraft {
    username: Slot<String>,
    password: Slot<String>,
    profile: Slot<String>,
    multiplexing: Slot<String>,
    handshake_mode: Slot<String>,
    traffic_pattern: Slot<String>,
    udp: Slot<bool>,
    ports: Vec<String>,
    protocols: Vec<String>,
    transports: Vec<String>,
}

redacted_debug!(MieruDraft);

impl MieruDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "username" => self.username.offer(1, Some(p.text())),
            "user" => self.username.offer(2, Some(p.text())),
            "password" => self.password.offer(1, Some(p.text())),
            "profile" => self.profile.offer(1, Some(p.text())),
            "multiplexing" => self.multiplexing.offer(
                1,
                Some(known_token(
                    p.text(),
                    &[
                        "MULTIPLEXING_DEFAULT",
                        "MULTIPLEXING_OFF",
                        "MULTIPLEXING_LOW",
                        "MULTIPLEXING_MIDDLE",
                        "MULTIPLEXING_HIGH",
                    ],
                )),
            ),
            "handshake-mode" => self.handshake_mode.offer(1, Some(handshake(p.text()))),
            "handshakeMode" | "handshake_mode" => {
                self.handshake_mode.offer(2, Some(handshake(p.text())));
            }
            "traffic-pattern" => self.traffic_pattern.offer(1, Some(p.text())),
            "trafficPattern" | "traffic_pattern" => self.traffic_pattern.offer(2, Some(p.text())),
            "udp" => self.udp.offer(1, p.flag()),
            "port" => self.ports.push(p.text()),
            "protocol" => self.protocols.push(p.text()),
            "transport" => self.transports.push(p.text()),
            _ => (),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = MieruDraft::default();
    for p in ShareBody::new("?password=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
