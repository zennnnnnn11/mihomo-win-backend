use super::{
    common::basic,
    syntax::{ShareBody, ShareParameter, ShareUri, Slot, decode, duration, integer, known_token},
    tls::TlsDraft,
};
use crate::{Hysteria2Node, Hysteria2RealmOption};

pub(super) fn parse(body: ShareBody<'_>, realm: bool) -> Option<Hysteria2Node> {
    let uri = ShareUri::read(body.endpoint, false)?;
    let mut draft = Hysteria2Draft::default();
    let mut rendezvous = realm.then(RealmDraft::default);
    for p in body.parameters() {
        if let Some(settings) = &mut rendezvous
            && (p.key.starts_with("realm-") || p.key == "stun")
        {
            settings.read(&p);
        } else {
            draft.read(&p);
        }
    }
    let (port, ports) = uri.hopping();
    // The implicit proxy port does not become part of the rendezvous URL.
    let realm_opts = rendezvous.map(|settings| settings.build(uri, port));
    let ports = ports.or(draft.ports.value);
    let port = port.or_else(|| {
        (!uri.host.is_empty() && uri.port_raw.is_empty() && ports.is_none()).then_some(443)
    });
    Some(Hysteria2Node {
        basic: basic(draft.tfo.value),
        name: body.name(),
        server: uri.server(),
        port,
        ports,
        password: if realm {
            draft.auth.value
        } else {
            uri.user_info().or(draft.auth.value)
        },
        obfs: draft
            .obfs
            .value
            .map(|v| if v == "none" { String::new() } else { v }),
        realm_opts,
        ech_opts: draft.tls.ech.build(),
        alpn: draft.tls.alpn.value,
        sni: draft.tls.sni.value,
        skip_cert_verify: draft.tls.skip_cert_verify.value,
        fingerprint: draft.tls.fingerprint.value,
        name_cert_verify: draft.tls.name_cert_verify.value,
        certificate: draft.tls.certificate.value,
        private_key: draft.tls.private_key.value,
        hop_interval: draft.hop_interval.value,
        up: draft.up.value,
        down: draft.down.value,
        obfs_password: draft.obfs_password.value,
        obfs_min_packet_size: draft.obfs_min_packet_size.value,
        obfs_max_packet_size: draft.obfs_max_packet_size.value,
        cwnd: draft.cwnd.value,
        bbr_profile: draft.bbr_profile.value,
        udp_mtu: draft.udp_mtu.value,
        handshake_timeout: draft.handshake_timeout.value,
        initial_stream_receive_window: draft.initial_stream_receive_window.value,
        max_stream_receive_window: draft.max_stream_receive_window.value,
        initial_connection_receive_window: draft.initial_connection_receive_window.value,
        max_connection_receive_window: draft.max_connection_receive_window.value,
        ..Hysteria2Node::default()
    })
}

fn hop(text: String) -> String {
    if integer(&text).is_none()
        && let Some(seconds) = duration(&text, false)
    {
        return seconds.to_string();
    }
    text
}

impl RealmDraft {
    fn build(self, uri: ShareUri<'_>, port: Option<i64>) -> Hysteria2RealmOption {
        let server_url = (!uri.host.is_empty()).then(|| {
            let host = if uri.host.contains(':') {
                format!("[{}]", uri.host)
            } else {
                uri.host.to_owned()
            };
            match port {
                Some(port) => format!("https://{host}:{port}"),
                None => format!("https://{host}"),
            }
        });
        Hysteria2RealmOption {
            enable: Some(true),
            server_url,
            token: uri.user_info(),
            realm_id: uri.path.strip_prefix('/').map(decode),
            stun_servers: (!self.stun.is_empty()).then_some(self.stun),
            sni: self.sni.value,
            skip_cert_verify: self.skip_cert_verify.value,
            fingerprint: self.fingerprint.value,
            alpn: self.alpn.value,
            ..Hysteria2RealmOption::default()
        }
    }
}

#[derive(Default)]
struct RealmDraft {
    sni: Slot<String>,
    skip_cert_verify: Slot<bool>,
    fingerprint: Slot<String>,
    alpn: Slot<Vec<String>>,
    stun: Vec<String>,
}

redacted_debug!(RealmDraft);

impl RealmDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "realm-sni" => self.sni.offer(1, Some(p.text())),
            "realm-insecure" => self.skip_cert_verify.offer(1, p.flag()),
            "realm-skip-cert-verify" => self.skip_cert_verify.offer(2, p.flag()),
            "realm-pinSHA256" => self.fingerprint.offer(1, Some(p.text())),
            "realm-fingerprint" => self.fingerprint.offer(2, Some(p.text())),
            "realm-alpn" => self.alpn.offer(1, Some(p.list())),
            "stun" => self.stun.push(p.text()),
            _ => (),
        }
    }
}

#[test]
fn realm_draft_debug_redacts_credentials() {
    let mut draft = RealmDraft::default();
    for p in ShareBody::new("?realm-fingerprint=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}

#[derive(Default)]
struct Hysteria2Draft {
    tls: TlsDraft,
    ports: Slot<String>,
    hop_interval: Slot<String>,
    up: Slot<String>,
    down: Slot<String>,
    auth: Slot<String>,
    tfo: Slot<bool>,
    obfs: Slot<String>,
    obfs_password: Slot<String>,
    obfs_min_packet_size: Slot<i64>,
    obfs_max_packet_size: Slot<i64>,
    cwnd: Slot<i64>,
    bbr_profile: Slot<String>,
    udp_mtu: Slot<i64>,
    handshake_timeout: Slot<i64>,
    initial_stream_receive_window: Slot<u64>,
    max_stream_receive_window: Slot<u64>,
    initial_connection_receive_window: Slot<u64>,
    max_connection_receive_window: Slot<u64>,
}

redacted_debug!(Hysteria2Draft);

impl Hysteria2Draft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "pinSHA256" => self.tls.fingerprint.offer(1, Some(p.text())),
            "pin-sha256" => self.tls.fingerprint.offer(2, Some(p.text())),
            "fingerprint" => self.tls.fingerprint.offer(3, Some(p.text())),
            "pcs" => self.tls.fingerprint.offer(4, Some(p.text())),
            "mport" => self.ports.offer(1, Some(p.text().replace(';', ","))),
            "ports" => self.ports.offer(2, Some(p.text().replace(';', ","))),
            "hop-interval" => self.hop_interval.offer(1, Some(hop(p.text()))),
            "hop_interval" => self.hop_interval.offer(2, Some(hop(p.text()))),
            "up" => self.up.offer(1, Some(p.text())),
            "upmbps" | "up-mbps" => self.up.offer(2, Some(p.text())),
            "down" => self.down.offer(1, Some(p.text())),
            "downmbps" | "down-mbps" => self.down.offer(2, Some(p.text())),
            "auth" => self.auth.offer(1, Some(p.text())),
            "password" => self.auth.offer(2, Some(p.text())),
            "tfo" => self.tfo.offer(1, p.flag()),
            "obfs" => self.obfs.offer(
                1,
                Some(known_token(p.text(), &["none", "salamander", "gecko"])),
            ),
            "obfs-password" => self.obfs_password.offer(1, Some(p.text())),
            "obfsPassword" | "obfs_password" => self.obfs_password.offer(2, Some(p.text())),
            "obfs-param" | "obfsParam" | "obfsparam" => self.obfs_password.offer(3, Some(p.text())),
            "obfs-min-packet-size" => self.obfs_min_packet_size.offer(1, p.number()),
            "obfs_min_packet_size" => self.obfs_min_packet_size.offer(2, p.number()),
            "obfs-max-packet-size" => self.obfs_max_packet_size.offer(1, p.number()),
            "obfs_max_packet_size" => self.obfs_max_packet_size.offer(2, p.number()),
            "cwnd" => self.cwnd.offer(1, p.number()),
            "bbr-profile" => self.bbr_profile.offer(1, Some(p.text())),
            "bbr_profile" => self.bbr_profile.offer(2, Some(p.text())),
            "udp-mtu" => self.udp_mtu.offer(1, p.number()),
            "udp_mtu" => self.udp_mtu.offer(2, p.number()),
            "handshake-timeout" => self.handshake_timeout.offer(1, p.number()),
            "handshake_timeout" => self.handshake_timeout.offer(2, p.number()),
            "initial-stream-receive-window" => {
                self.initial_stream_receive_window.offer(1, p.unsigned());
            }
            "max-stream-receive-window" => self.max_stream_receive_window.offer(1, p.unsigned()),
            "initial-connection-receive-window" => self
                .initial_connection_receive_window
                .offer(1, p.unsigned()),
            "max-connection-receive-window" => {
                self.max_connection_receive_window.offer(1, p.unsigned());
            }
            _ => self.tls.read(p),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = Hysteria2Draft::default();
    for p in ShareBody::new("?auth=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
