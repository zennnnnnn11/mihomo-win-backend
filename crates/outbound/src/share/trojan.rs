use crate::{TrojanNode, TrojanSsOption};

use super::{
    common::{CommonDraft, basic},
    syntax::{ShareBody, ShareParameter, ShareUri, Slot, known_token},
};

#[derive(Default)]
struct TrojanDraft {
    common: CommonDraft,
    enabled: Slot<bool>,
    method: Slot<String>,
    password: Slot<String>,
}

redacted_debug!(TrojanDraft);

impl TrojanDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "ss-enabled" => self.enabled.offer(1, p.flag()),
            "ss-method" => self.method.offer(1, Some(p.text())),
            "ss-password" => self.password.offer(1, Some(p.text())),
            "obfsParam" => self.common.transport.host.offer(2, Some(p.text())),
            _ => self.common.read(p),
        }
    }
}

fn network(value: String) -> String {
    let token = known_token(
        value,
        &[
            "ws",
            "websocket",
            "httpupgrade",
            "http-upgrade",
            "grpc",
            "tcp",
        ],
    );
    match token.as_str() {
        "websocket" => "ws".into(),
        "http-upgrade" => "httpupgrade".into(),
        _ => token,
    }
}

pub(super) fn parse(body: ShareBody<'_>) -> Option<TrojanNode> {
    let uri = ShareUri::read(body.endpoint, false)?;
    let mut draft = TrojanDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }
    let common = draft.common;
    let selected = common.transport.selected_network().map(network);
    let transport = common.transport.build(selected);
    let ss_opts = (draft.enabled.is_set() || draft.method.is_set() || draft.password.is_set())
        .then_some(TrojanSsOption {
            enabled: draft.enabled.value,
            method: draft.method.value,
            password: draft.password.value,
        });
    Some(TrojanNode {
        basic: basic(common.tfo.value),
        name: body.name().or(common.remarks.value),
        server: uri.server(),
        port: uri.port(),
        password: uri.user_info(),
        network: transport.network,
        ws_opts: transport.ws,
        grpc_opts: transport.grpc,
        ss_opts,
        reality_opts: common.reality.build(),
        ech_opts: common.ech.build(),
        sni: common.sni.value,
        skip_cert_verify: common.skip_verify.value,
        client_fingerprint: common.client_fp.value,
        fingerprint: common.fingerprint.value,
        name_cert_verify: common.name_verify.value,
        certificate: common.certificate.value,
        private_key: common.private_key.value,
        alpn: common.alpn.value,
        udp: common.udp.value,
        ..TrojanNode::default()
    })
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = TrojanDraft::default();
    for p in ShareBody::new("?ss-password=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
