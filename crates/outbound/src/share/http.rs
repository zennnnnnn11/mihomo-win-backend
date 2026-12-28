use super::{
    common::basic,
    json,
    syntax::{ShareBody, ShareParameter, ShareUri, Slot},
    tls::TlsDraft,
};
use crate::HttpNode;
use std::collections::BTreeMap;

pub(super) fn parse(body: ShareBody<'_>, force_tls: bool) -> Option<HttpNode> {
    let uri = ShareUri::read(body.endpoint, false)?;
    let mut draft = HttpDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }

    let (username, password) = uri.credentials();
    Some(HttpNode {
        name: body.name(),
        server: uri.server(),
        port: uri.port(),
        username: username.or(draft.username.value),
        password: password.or(draft.password.value),
        basic: basic(draft.tfo.value),
        tls: if force_tls {
            Some(true)
        } else {
            draft.enabled.value
        },
        sni: draft.tls.sni.value,
        headers: draft.headers.value,
        skip_cert_verify: draft.tls.skip_cert_verify.value,
        name_cert_verify: draft.tls.name_cert_verify.value,
        fingerprint: draft.tls.fingerprint.value,
        certificate: draft.tls.certificate.value,
        private_key: draft.tls.private_key.value,
        ..HttpNode::default()
    })
}

#[derive(Default)]
struct HttpDraft {
    username: Slot<String>,
    password: Slot<String>,
    enabled: Slot<bool>,
    tfo: Slot<bool>,
    tls: TlsDraft,
    headers: Slot<BTreeMap<String, String>>,
}

redacted_debug!(HttpDraft);

impl HttpDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "username" => self.username.offer(1, Some(p.text())),
            "user" => self.username.offer(2, Some(p.text())),
            "password" => self.password.offer(1, Some(p.text())),
            "tls" => self.enabled.offer(1, p.flag()),
            "tfo" => self.tfo.offer(1, p.flag()),
            "fast-open" | "fastopen" => self.tfo.offer(2, p.flag()),
            "headers" => self.headers.offer(1, json::headers(&p.text())),
            _ => self.tls.read(p),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = HttpDraft::default();
    for p in ShareBody::new("?password=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
