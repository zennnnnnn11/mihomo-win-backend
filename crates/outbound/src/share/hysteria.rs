use super::{
    syntax::{ShareBody, ShareParameter, ShareUri, Slot, known_token},
    tls::TlsDraft,
};
use crate::HysteriaNode;

pub(super) fn parse(body: ShareBody<'_>) -> Option<HysteriaNode> {
    let uri = ShareUri::read(body.endpoint, false)?;
    let mut draft = HysteriaDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }

    let (port, ports) = uri.hopping();
    Some(HysteriaNode {
        name: body.name(),
        server: uri.server(),
        port,
        ports: ports.or(draft.ports.value),
        obfs: draft.obfs.or_else(|| {
            draft
                .legacy_obfs
                .value
                .filter(|v| !v.eq_ignore_ascii_case("xplus"))
        }),
        ech_opts: draft.tls.ech.build(),
        alpn: draft.tls.alpn.value,
        sni: draft.tls.sni.value,
        skip_cert_verify: draft.tls.skip_cert_verify.value,
        fingerprint: draft.tls.fingerprint.value,
        name_cert_verify: draft.tls.name_cert_verify.value,
        certificate: draft.tls.certificate.value,
        private_key: draft.tls.private_key.value,
        protocol: draft.protocol.value,
        obfs_protocol: draft.obfs_protocol.value,
        up: draft.up.value,
        down: draft.down.value,
        up_speed: draft.up_speed.value,
        down_speed: draft.down_speed.value,
        auth_str: draft.auth_str.value,
        auth: draft.auth.value,
        recv_window_conn: draft.recv_window_conn.value,
        recv_window: draft.recv_window.value,
        disable_mtu_discovery: draft.disable_mtu_discovery.value,
        fast_open: draft.fast_open.value,
        hop_interval: draft.hop_interval.value,
        ..HysteriaNode::default()
    })
}

#[derive(Default)]
struct HysteriaDraft {
    tls: TlsDraft,
    ports: Slot<String>,
    protocol: Slot<String>,
    obfs_protocol: Slot<String>,
    up: Slot<String>,
    down: Slot<String>,
    up_speed: Slot<i64>,
    down_speed: Slot<i64>,
    auth_str: Slot<String>,
    auth: Slot<String>,
    obfs: Slot<String>,
    legacy_obfs: Slot<String>,
    recv_window_conn: Slot<i64>,
    recv_window: Slot<i64>,
    disable_mtu_discovery: Slot<bool>,
    fast_open: Slot<bool>,
    hop_interval: Slot<i64>,
}

redacted_debug!(HysteriaDraft);

impl HysteriaDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "ports" => self.ports.offer(1, Some(p.text().replace(';', ","))),
            "mport" => self.ports.offer(2, Some(p.text().replace(';', ","))),
            "protocol" => self.protocol.offer(
                1,
                Some(known_token(p.text(), &["udp", "wechat-video", "faketcp"])),
            ),
            "obfs-protocol" => self.obfs_protocol.offer(1, Some(p.text())),
            "obfs_protocol" => self.obfs_protocol.offer(2, Some(p.text())),
            "up" => self.up.offer(1, Some(p.text())),
            "upmbps" | "up-mbps" => self.up.offer(2, Some(p.text())),
            "down" => self.down.offer(1, Some(p.text())),
            "downmbps" | "down-mbps" => self.down.offer(2, Some(p.text())),
            "up-speed" => self.up_speed.offer(1, p.number()),
            "up_speed" => self.up_speed.offer(2, p.number()),
            "down-speed" => self.down_speed.offer(1, p.number()),
            "down_speed" => self.down_speed.offer(2, p.number()),
            "auth-str" => self.auth_str.offer(1, Some(p.text())),
            "auth_str" => self.auth_str.offer(2, Some(p.text())),
            "auth" => self.auth_str.offer(3, Some(p.text())),
            "auth-base64" => self.auth.offer(1, Some(p.text())),
            "obfsParam" => self.obfs.offer(1, Some(p.text())),
            "obfs-param" | "obfs_param" => self.obfs.offer(2, Some(p.text())),
            "obfs" => self.legacy_obfs.offer(1, Some(p.text())),
            "recv-window-conn" => self.recv_window_conn.offer(1, p.number()),
            "recv_window_conn" => self.recv_window_conn.offer(2, p.number()),
            "recv-window" => self.recv_window.offer(1, p.number()),
            "recv_window" => self.recv_window.offer(2, p.number()),
            "disable-mtu-discovery" => self.disable_mtu_discovery.offer(1, p.flag()),
            "disable_mtu_discovery" => self.disable_mtu_discovery.offer(2, p.flag()),
            "fast-open" => self.fast_open.offer(1, p.flag()),
            "fastopen" | "fast_open" => self.fast_open.offer(2, p.flag()),
            "hop-interval" => self.hop_interval.offer(1, p.seconds()),
            "hop_interval" => self.hop_interval.offer(2, p.seconds()),
            _ => self.tls.read(p),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = HysteriaDraft::default();
    for p in ShareBody::new("?auth=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
