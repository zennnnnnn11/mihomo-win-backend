use super::{
    common::basic,
    syntax::{ShareBody, ShareParameter, ShareUri, Slot},
    tls::TlsDraft,
};
use crate::AnytlsNode;

pub(super) fn parse(body: ShareBody<'_>) -> Option<AnytlsNode> {
    let uri = ShareUri::read(body.endpoint, false)?;
    let mut draft = AnytlsDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }

    let (user, password) = uri.credentials();
    Some(AnytlsNode {
        name: body.name(),
        server: uri.server(),
        port: uri.port(),
        password: password.or(user),
        basic: basic(draft.tfo.value),
        ech_opts: draft.tls.ech.build(),
        alpn: draft.tls.alpn.value,
        sni: draft.tls.sni.value,
        skip_cert_verify: draft.tls.skip_cert_verify.value,
        fingerprint: draft.tls.fingerprint.value,
        name_cert_verify: draft.tls.name_cert_verify.value,
        certificate: draft.tls.certificate.value,
        private_key: draft.tls.private_key.value,
        udp: draft.udp.value,
        client_fingerprint: draft.client_fingerprint.value,
        idle_session_check_interval: draft.idle_session_check_interval.value,
        idle_session_timeout: draft.idle_session_timeout.value,
        min_idle_session: draft.min_idle_session.value,
        disable_reuse: draft.disable_reuse.value,
        client_metadata: draft.client_metadata.value,
        ..AnytlsNode::default()
    })
}

#[derive(Default)]
struct AnytlsDraft {
    tls: TlsDraft,
    client_fingerprint: Slot<String>,
    udp: Slot<bool>,
    tfo: Slot<bool>,
    idle_session_check_interval: Slot<i64>,
    idle_session_timeout: Slot<i64>,
    min_idle_session: Slot<i64>,
    disable_reuse: Slot<bool>,
    client_metadata: Slot<String>,
}

redacted_debug!(AnytlsDraft);

impl AnytlsDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "hpkp" => self.tls.fingerprint.offer(4, Some(p.text())),
            "fp" => self.client_fingerprint.offer(1, Some(p.text())),
            "client-fingerprint" => self.client_fingerprint.offer(2, Some(p.text())),
            "clientFingerprint" => self.client_fingerprint.offer(3, Some(p.text())),
            "udp" => self.udp.offer(1, p.flag()),
            "tfo" => self.tfo.offer(1, p.flag()),
            "fast-open" | "fastopen" => self.tfo.offer(2, p.flag()),
            "idle-session-check-interval" => self.idle_session_check_interval.offer(1, p.seconds()),
            "idle_session_check_interval" | "idleSessionCheckInterval" => {
                self.idle_session_check_interval.offer(2, p.seconds());
            }
            "idle-session-timeout" => self.idle_session_timeout.offer(1, p.seconds()),
            "idle_session_timeout" | "idleSessionTimeout" => {
                self.idle_session_timeout.offer(2, p.seconds());
            }
            "min-idle-session" => self.min_idle_session.offer(1, p.number()),
            "min_idle_session" | "minIdleSession" => self.min_idle_session.offer(2, p.number()),
            "disable-reuse" => self.disable_reuse.offer(1, p.flag()),
            "disable_reuse" | "disableReuse" => self.disable_reuse.offer(2, p.flag()),
            "client-metadata" => self.client_metadata.offer(1, Some(p.text())),
            "client_metadata" | "clientMetadata" => self.client_metadata.offer(2, Some(p.text())),
            "client" => self.client_metadata.offer(3, Some(p.text())),
            _ => self.tls.read(p),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = AnytlsDraft::default();
    for p in ShareBody::new("?client=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
