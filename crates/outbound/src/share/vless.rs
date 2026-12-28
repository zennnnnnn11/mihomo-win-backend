use crate::VlessNode;

use super::{
    common::{V2Draft, basic, resolve_tls},
    syntax::{ShareBody, ShareParameter, ShareUri, Slot, decode, decode_base64, known_token},
    transport::network,
    vless_xhttp::XhttpDraft,
};

#[derive(Default)]
struct VlessDraft {
    shared: V2Draft,
    flow: Slot<String>,
    legacy_flow: Slot<i64>,
    encryption: Slot<String>,
    xhttp: XhttpDraft,
}

redacted_debug!(VlessDraft);

impl VlessDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "flow" => self.flow.offer(
                1,
                Some(known_token(
                    p.text(),
                    &["xtls-rprx-vision", "xtls-rprx-vision-udp443"],
                )),
            ),
            "xtls" => self.legacy_flow.offer(1, p.number()),
            "encryption" => self.encryption.offer(1, Some(p.text())),
            "mode" => self.xhttp.mode.offer(1, Some(p.text())),
            "extra" => self.xhttp.extra.offer(1, Some(p.text())),
            "maxReceiveBufferPerStream" => self.xhttp.buffer.offer(1, p.number()),
            "max-receive-buffer-per-stream" => self.xhttp.buffer.offer(2, p.number()),
            _ => self.shared.read(p),
        }
    }
}

pub(super) fn parse(body: ShareBody<'_>) -> Option<VlessNode> {
    let legacy = if body.endpoint.contains('@') {
        None
    } else {
        decode_base64(&decode(body.endpoint)).filter(|s| s.contains('@'))
    };
    let uri = ShareUri::read(legacy.as_deref().unwrap_or(body.endpoint), false)?;
    let (user, pass) = uri.credentials();
    let mut draft = VlessDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }
    let shared = draft.shared;
    let mut common = shared.common;
    common.transport.resolve_host();
    let selected = network(&common.transport, true);
    let xhttp_opts = if selected.as_deref() == Some("xhttp") {
        draft.xhttp.build(&mut common.transport)
    } else {
        None
    };
    let transport = common.transport.build(selected);
    let (tls, reality_opts) = resolve_tls(shared.tls, common.reality);
    let flow = draft.flow.or_else(|| {
        (legacy.is_some() && draft.legacy_flow.value == Some(2)).then(|| "xtls-rprx-vision".into())
    });
    Some(VlessNode {
        basic: basic(common.tfo.value),
        name: body.name().or(common.remarks.value),
        server: uri.server(),
        port: uri.port(),
        uuid: if legacy.is_some() {
            pass.or(user)
        } else {
            user
        }
        .or(shared.uuid.value),
        network: transport.network,
        flow,
        ws_opts: transport.ws,
        http_opts: transport.http,
        h2_opts: transport.h2,
        grpc_opts: transport.grpc,
        xhttp_opts,
        reality_opts,
        ech_opts: common.ech.build(),
        tls,
        servername: common.sni.value,
        skip_cert_verify: common.skip_verify.value,
        client_fingerprint: common.client_fp.value,
        fingerprint: common.fingerprint.value,
        name_cert_verify: common.name_verify.value,
        certificate: common.certificate.value,
        private_key: common.private_key.value,
        alpn: common.alpn.value,
        udp: common.udp.value,
        packet_encoding: shared.packet_encoding.value,
        packet_addr: shared.packet_addr.value,
        xudp: shared.xudp.value,
        encryption: draft.encryption.value,
        ..VlessNode::default()
    })
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = VlessDraft::default();
    for p in ShareBody::new("?uuid=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
