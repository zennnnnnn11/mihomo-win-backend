use crate::SsrNode;

use super::{
    common::basic,
    syntax::{ShareBody, ShareParameter, Slot, decode, decode_base64, integer},
};

#[derive(Default)]
struct SsrDraft {
    name: Slot<String>,
    obfs: Slot<String>,
    protocol: Slot<String>,
    udp: Slot<bool>,
    tfo: Slot<bool>,
}

redacted_debug!(SsrDraft);

impl SsrDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        let decoded = || decode_base64(&p.text());
        match p.key.as_ref() {
            "remarks" => self.name.offer(1, decoded()),
            "obfsparam" => self.obfs.offer(1, decoded()),
            "obfs-param" => self.obfs.offer(2, decoded()),
            "protoparam" => self.protocol.offer(1, decoded()),
            "protocolparam" | "protocol-param" => self.protocol.offer(2, decoded()),
            "udp" => self.udp.offer(1, p.flag()),
            "udp-relay" => self.udp.offer(2, p.flag()),
            "tfo" => self.tfo.offer(1, p.flag()),
            _ => (), // group is subscription metadata, with no outbound key.
        }
    }
}

pub(super) fn parse(body: ShareBody<'_>) -> Option<SsrNode> {
    let decoded = decode_base64(&decode(body.endpoint))?;
    let inner = ShareBody::new(&decoded);
    let endpoint = if inner.query.is_some() {
        inner.endpoint.strip_suffix('/').unwrap_or(inner.endpoint)
    } else {
        inner.endpoint
    };
    // Split from the right so unbracketed IPv6 addresses also survive.
    let mut parts = endpoint.rsplitn(6, ':');
    let password = decode_base64(parts.next()?);
    let obfs = parts.next()?;
    let cipher = parts.next()?;
    let protocol = parts.next()?;
    let port = integer(parts.next()?);
    let raw = parts.next()?;
    let server = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw);
    let mut draft = SsrDraft::default();
    for p in body.parameters().chain(inner.parameters()) {
        draft.read(&p);
    }
    Some(SsrNode {
        basic: basic(draft.tfo.value),
        name: body.name().or(draft.name.value),
        server: (!server.is_empty()).then(|| server.into()),
        port,
        protocol: Some(protocol.into()),
        cipher: Some(cipher.into()),
        obfs: Some(obfs.into()),
        password,
        obfs_param: draft.obfs.value,
        protocol_param: draft.protocol.value,
        udp: draft.udp.value,
        ..SsrNode::default()
    })
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = SsrDraft::default();
    for p in ShareBody::new("?remarks=VW5pcXVlX0NyZWRlbnRpYWw").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
