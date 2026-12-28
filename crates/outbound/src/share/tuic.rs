use super::{
    common::basic,
    syntax::{ShareBody, ShareParameter, ShareUri, Slot, known_token},
    tls::TlsDraft,
};
use crate::TuicNode;

pub(super) fn parse(body: ShareBody<'_>) -> Option<TuicNode> {
    let uri = ShareUri::read(body.endpoint, false)?;
    let mut draft = TuicDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }

    let (user, password) = uri.credentials();
    // Only a literal colon in the raw user info selects UUID/password (v5).
    let (token, uuid) = if password.is_some() {
        (None, user)
    } else {
        (user, None)
    };
    Some(TuicNode {
        name: body.name(),
        server: uri.server(),
        port: uri.port(),
        basic: basic(draft.tfo.value),
        token: token.or(draft.token.value),
        uuid: uuid.or(draft.uuid.value),
        password: password.or(draft.password.value),
        ech_opts: draft.tls.ech.build(),
        alpn: draft.tls.alpn.value,
        sni: draft.tls.sni.value,
        skip_cert_verify: draft.tls.skip_cert_verify.value,
        fingerprint: draft.tls.fingerprint.value,
        name_cert_verify: draft.tls.name_cert_verify.value,
        certificate: draft.tls.certificate.value,
        private_key: draft.tls.private_key.value,
        ip: draft.ip.value,
        udp_relay_mode: draft.udp_relay_mode.value,
        congestion_controller: draft.congestion_controller.value,
        disable_sni: draft.disable_sni.value,
        reduce_rtt: draft.reduce_rtt.value,
        fast_open: draft.fast_open.value,
        heartbeat_interval: draft.heartbeat_interval.value,
        request_timeout: draft.request_timeout.value,
        max_udp_relay_packet_size: draft.max_udp_relay_packet_size.value,
        max_open_streams: draft.max_open_streams.value,
        cwnd: draft.cwnd.value,
        bbr_profile: draft.bbr_profile.value,
        recv_window_conn: draft.recv_window_conn.value,
        recv_window: draft.recv_window.value,
        disable_mtu_discovery: draft.disable_mtu_discovery.value,
        max_datagram_frame_size: draft.max_datagram_frame_size.value,
        udp_over_stream: draft.udp_over_stream.value,
        udp_over_stream_version: draft.udp_over_stream_version.value,
        ..TuicNode::default()
    })
}

fn congestion(value: String) -> String {
    let token = known_token(
        value,
        &[
            "cubic",
            "bbr",
            "new_reno",
            "new-reno",
            "bbr_meta_v1",
            "bbr-meta-v1",
            "bbr_meta_v2",
            "bbr-meta-v2",
        ],
    );
    match token.as_str() {
        "new-reno" | "bbr-meta-v1" | "bbr-meta-v2" => token.replace('-', "_"),
        _ => token,
    }
}

#[derive(Default)]
struct TuicDraft {
    tls: TlsDraft,
    token: Slot<String>,
    uuid: Slot<String>,
    password: Slot<String>,
    ip: Slot<String>,
    udp_relay_mode: Slot<String>,
    congestion_controller: Slot<String>,
    disable_sni: Slot<bool>,
    reduce_rtt: Slot<bool>,
    fast_open: Slot<bool>,
    tfo: Slot<bool>,
    heartbeat_interval: Slot<i64>,
    request_timeout: Slot<i64>,
    max_udp_relay_packet_size: Slot<i64>,
    max_open_streams: Slot<i64>,
    cwnd: Slot<i64>,
    bbr_profile: Slot<String>,
    recv_window_conn: Slot<i64>,
    recv_window: Slot<i64>,
    disable_mtu_discovery: Slot<bool>,
    max_datagram_frame_size: Slot<i64>,
    udp_over_stream: Slot<bool>,
    udp_over_stream_version: Slot<i64>,
}

redacted_debug!(TuicDraft);

impl TuicDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "allow_insecure" => self.tls.skip_cert_verify.offer(1, p.flag()),
            "allow-insecure" | "allowInsecure" => self.tls.skip_cert_verify.offer(2, p.flag()),
            "insecure" => self.tls.skip_cert_verify.offer(3, p.flag()),
            "skip-cert-verify" | "skip_cert_verify" => self.tls.skip_cert_verify.offer(4, p.flag()),
            "ip" => self.ip.offer(1, Some(p.text())),
            "udp_relay_mode" => self
                .udp_relay_mode
                .offer(1, Some(known_token(p.text(), &["native", "quic"]))),
            "udp-relay-mode" => self
                .udp_relay_mode
                .offer(2, Some(known_token(p.text(), &["native", "quic"]))),
            "udpRelayMode" => self
                .udp_relay_mode
                .offer(3, Some(known_token(p.text(), &["native", "quic"]))),
            "congestion_control" => self
                .congestion_controller
                .offer(1, Some(congestion(p.text()))),
            "congestion-control" | "congestionControl" => self
                .congestion_controller
                .offer(2, Some(congestion(p.text()))),
            "congestion-controller" => self
                .congestion_controller
                .offer(3, Some(congestion(p.text()))),
            "disable_sni" => self.disable_sni.offer(1, p.flag()),
            "disable-sni" => self.disable_sni.offer(2, p.flag()),
            "disableSni" => self.disable_sni.offer(3, p.flag()),
            "reduce_rtt" => self.reduce_rtt.offer(1, p.flag()),
            "reduce-rtt" => self.reduce_rtt.offer(2, p.flag()),
            "reduceRtt" => self.reduce_rtt.offer(3, p.flag()),
            "zero-rtt-handshake" => self.reduce_rtt.offer(4, p.flag()),
            "fast-open" => self.fast_open.offer(1, p.flag()),
            "fast_open" | "fastopen" | "fastOpen" => self.fast_open.offer(2, p.flag()),
            "tfo" => self.tfo.offer(1, p.flag()),
            "heartbeat-interval" => self.heartbeat_interval.offer(1, p.milliseconds()),
            "heartbeat_interval" | "heartbeatInterval" => {
                self.heartbeat_interval.offer(2, p.milliseconds());
            }
            "heartbeat" => self.heartbeat_interval.offer(3, p.milliseconds()),
            "request-timeout" => self.request_timeout.offer(1, p.milliseconds()),
            "request_timeout" | "requestTimeout" => self.request_timeout.offer(2, p.milliseconds()),
            "max-udp-relay-packet-size" => self.max_udp_relay_packet_size.offer(1, p.number()),
            "max_udp_relay_packet_size" | "maxUdpRelayPacketSize" => {
                self.max_udp_relay_packet_size.offer(2, p.number());
            }
            "max-open-streams" => self.max_open_streams.offer(1, p.number()),
            "max_open_streams" | "maxOpenStreams" => self.max_open_streams.offer(2, p.number()),
            "cwnd" => self.cwnd.offer(1, p.number()),
            "bbr-profile" => self.bbr_profile.offer(1, Some(p.text())),
            "bbr_profile" => self.bbr_profile.offer(2, Some(p.text())),
            "recv-window-conn" => self.recv_window_conn.offer(1, p.number()),
            "recv_window_conn" => self.recv_window_conn.offer(2, p.number()),
            "recv-window" => self.recv_window.offer(1, p.number()),
            "recv_window" => self.recv_window.offer(2, p.number()),
            "disable-mtu-discovery" => self.disable_mtu_discovery.offer(1, p.flag()),
            "disable_mtu_discovery" => self.disable_mtu_discovery.offer(2, p.flag()),
            "max-datagram-frame-size" => self.max_datagram_frame_size.offer(1, p.number()),
            "max_datagram_frame_size" => self.max_datagram_frame_size.offer(2, p.number()),
            "udp-over-stream" => self.udp_over_stream.offer(1, p.flag()),
            "udp_over_stream" => self.udp_over_stream.offer(2, p.flag()),
            "udp-over-stream-version" => self.udp_over_stream_version.offer(1, p.number()),
            "udp_over_stream_version" => self.udp_over_stream_version.offer(2, p.number()),
            "token" => self.token.offer(1, Some(p.text())),
            "uuid" => self.uuid.offer(1, Some(p.text())),
            "password" => self.password.offer(1, Some(p.text())),
            _ => self.tls.read(p),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = TuicDraft::default();
    for p in ShareBody::new("?token=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
