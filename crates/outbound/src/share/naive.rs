//! Naive has no upstream converter in v1.19.36. The scheme fixes the
//! protocol and the query uses the adapter's keys and timeout units.

use super::{
    common::{EchDraft, basic},
    syntax::{ShareBody, ShareParameter, ShareUri, Slot},
    tls::read_sni,
};
use crate::NaiveNode;

pub(super) fn parse(body: ShareBody<'_>, protocol: &str) -> Option<NaiveNode> {
    let uri = ShareUri::read(body.endpoint, false)?;
    let mut draft = NaiveDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }

    let (username, password) = uri.credentials();
    Some(NaiveNode {
        name: body.name(),
        server: uri.server(),
        port: uri.port(),
        basic: basic(draft.tfo.value),
        protocol: Some(protocol.to_owned()),
        username: username.or(draft.username.value),
        password: password.or(draft.password.value),
        ech_opts: draft.ech.build(),
        sni: draft.sni.value,
        insecure_concurrency: draft.insecure_concurrency.value,
        extra_headers: draft.extra_headers.value,
        idle_timeout: draft.idle_timeout.value,
        tunnel_timeout: draft.tunnel_timeout.value,
        ca: draft.ca.value,
        udp: draft.udp.value,
        udp_over_tcp: draft.udp_over_tcp.value,
        udp_over_tcp_version: draft.udp_over_tcp_version.value,
        ..NaiveNode::default()
    })
}

#[derive(Default)]
struct NaiveDraft {
    username: Slot<String>,
    password: Slot<String>,
    sni: Slot<String>,
    ech: EchDraft,
    insecure_concurrency: Slot<i64>,
    extra_headers: Slot<String>,
    idle_timeout: Slot<i64>,
    tunnel_timeout: Slot<i64>,
    ca: Slot<String>,
    udp: Slot<bool>,
    udp_over_tcp: Slot<bool>,
    udp_over_tcp_version: Slot<i64>,
    tfo: Slot<bool>,
}

redacted_debug!(NaiveDraft);

impl NaiveDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "username" => self.username.offer(1, Some(p.text())),
            "user" => self.username.offer(2, Some(p.text())),
            "password" => self.password.offer(1, Some(p.text())),
            "insecure-concurrency" => self.insecure_concurrency.offer(1, p.number()),
            "insecure_concurrency" | "insecureConcurrency" => {
                self.insecure_concurrency.offer(2, p.number());
            }
            "extra-headers" => self.extra_headers.offer(1, Some(p.text())),
            "extra_headers" | "extraHeaders" => self.extra_headers.offer(2, Some(p.text())),
            "idle-timeout" => self.idle_timeout.offer(1, p.seconds()),
            "idle_timeout" | "idleTimeout" => self.idle_timeout.offer(2, p.seconds()),
            "tunnel-timeout" => self.tunnel_timeout.offer(1, p.seconds()),
            "tunnel_timeout" | "tunnelTimeout" => self.tunnel_timeout.offer(2, p.seconds()),
            "ca" => self.ca.offer(1, Some(p.text())),
            "udp" => self.udp.offer(1, p.flag()),
            "udp-over-tcp" => self.udp_over_tcp.offer(1, p.flag()),
            "uot" => self.udp_over_tcp.offer(2, p.flag()),
            "udp_over_tcp" => self.udp_over_tcp.offer(3, p.flag()),
            "udp-over-tcp-version" => self.udp_over_tcp_version.offer(1, p.number()),
            "uot-version" => self.udp_over_tcp_version.offer(2, p.number()),
            "udp_over_tcp_version" => self.udp_over_tcp_version.offer(3, p.number()),
            "tfo" => self.tfo.offer(1, p.flag()),
            "fast-open" | "fastopen" => self.tfo.offer(2, p.flag()),
            key if key.starts_with("ech") => self.ech.read(p),
            _ => read_sni(&mut self.sni, p),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = NaiveDraft::default();
    for p in ShareBody::new("?password=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
