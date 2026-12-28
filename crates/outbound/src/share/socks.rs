use super::{
    common::basic,
    syntax::{ShareBody, ShareParameter, ShareUri, Slot, decode_base64},
    tls::TlsDraft,
};
use crate::Socks5Node;

pub(super) fn parse(body: ShareBody<'_>, legacy: bool, force_tls: bool) -> Option<Socks5Node> {
    let uri = ShareUri::read(body.endpoint, legacy)?;
    let mut draft = SocksDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }

    let (mut username, mut password) = uri.credentials();
    if legacy
        && password.is_none()
        && let Some(decoded) = username.as_deref().and_then(decode_base64)
        && let Some((user, pass)) = decoded.split_once(':')
    {
        username = Some(user.to_owned());
        password = Some(pass.to_owned());
    }
    Some(Socks5Node {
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
        udp: draft.udp.value,
        skip_cert_verify: draft.tls.skip_cert_verify.value,
        name_cert_verify: draft.tls.name_cert_verify.value,
        fingerprint: draft.tls.fingerprint.value,
        certificate: draft.tls.certificate.value,
        private_key: draft.tls.private_key.value,
        ..Socks5Node::default()
    })
}

#[derive(Default)]
struct SocksDraft {
    username: Slot<String>,
    password: Slot<String>,
    enabled: Slot<bool>,
    tfo: Slot<bool>,
    tls: TlsDraft,
    udp: Slot<bool>,
}

redacted_debug!(SocksDraft);

impl SocksDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "username" => self.username.offer(1, Some(p.text())),
            "user" => self.username.offer(2, Some(p.text())),
            "password" => self.password.offer(1, Some(p.text())),
            "tls" => self.enabled.offer(1, p.flag()),
            "tfo" => self.tfo.offer(1, p.flag()),
            "fast-open" | "fastopen" => self.tfo.offer(2, p.flag()),
            "udp" => self.udp.offer(1, p.flag()),
            "udp-relay" => self.udp.offer(2, p.flag()),
            _ => self.tls.read(p),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = SocksDraft::default();
    for p in ShareBody::new("?password=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
