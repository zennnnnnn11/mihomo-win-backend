use super::{
    json::Object,
    syntax::{ShareBody, ShareParameter, ShareUri, Slot, integer},
};
use crate::{AmneziaWgOption, WireGuardNode, WireGuardReserved};

pub(super) fn parse(body: ShareBody<'_>) -> Option<WireGuardNode> {
    let uri = ShareUri::read(body.endpoint, true)?;
    let mut draft = WireGuardDraft::default();
    for p in body.parameters() {
        draft.read(&p);
    }

    Some(WireGuardNode {
        name: body.name(),
        server: uri.server(),
        port: uri.port(),
        private_key: draft.private_key.or_else(|| uri.user_info()),
        reserved: draft.reserved.value.map(reserved),
        amnezia_wg_option: draft.amnezia.value.as_deref().and_then(amnezia),
        ip: draft.ip.value,
        ipv6: draft.ipv6.value,
        public_key: draft.public_key.value,
        pre_shared_key: draft.pre_shared_key.value,
        mtu: draft.mtu.value,
        workers: draft.workers.value,
        persistent_keepalive: draft.persistent_keepalive.value,
        udp: draft.udp.value,
        remote_dns_resolve: draft.remote_dns_resolve.value,
        dns: draft.dns.value,
        allowed_ips: draft.allowed_ips.value,
        refresh_server_ip_interval: draft.refresh_server_ip_interval.value,
        ..WireGuardNode::default()
    })
}

fn reserved(value: String) -> WireGuardReserved {
    if value.is_empty() {
        return WireGuardReserved::Bytes(Vec::new());
    }
    let bytes = value
        .split(',')
        .map(|part| u8::try_from(integer(part)?).ok())
        .collect::<Option<Vec<_>>>();
    match bytes {
        Some(bytes) => WireGuardReserved::Bytes(bytes),
        None => WireGuardReserved::Base64(value),
    }
}

fn amnezia(text: &str) -> Option<AmneziaWgOption> {
    let obj = Object::parse(text)?;
    let number = |key| obj.field(&[key]).number();
    let scalar = |key| obj.field(&[key]).scalar();
    Some(AmneziaWgOption {
        version: number("version"),
        jc: number("jc"),
        jmin: number("jmin"),
        jmax: number("jmax"),
        s1: number("s1"),
        s2: number("s2"),
        s3: number("s3"),
        s4: number("s4"),
        itime: number("itime"),
        h1: scalar("h1"),
        h2: scalar("h2"),
        h3: scalar("h3"),
        h4: scalar("h4"),
        i1: scalar("i1"),
        i2: scalar("i2"),
        i3: scalar("i3"),
        i4: scalar("i4"),
        i5: scalar("i5"),
        j1: scalar("j1"),
        j2: scalar("j2"),
        j3: scalar("j3"),
        header_protection_key: scalar("header-protection-key"),
        content_padding_addition: scalar("content-padding-addition"),
        rekey_after_time: scalar("rekey-after-time"),
        rekey_timeout: scalar("rekey-timeout"),
        reject_after_time: scalar("reject-after-time"),
        keepalive_timeout: scalar("keepalive-timeout"),
        max_handshake_attempts: scalar("max-handshake-attempts"),
        random_trailers: obj.field(&["random-trailers"]).flag(),
        disable_cookies: obj.field(&["disable-cookies"]).flag(),
    })
}

impl WireGuardDraft {
    fn addresses(&mut self, value: &str, rank: u8) {
        for address in value.split(',').map(str::trim) {
            let address = match address.strip_prefix('[').and_then(|s| s.split_once(']')) {
                Some((ip, suffix)) => format!("{ip}{suffix}"),
                None => address.to_owned(),
            };
            let target = if address.contains(':') {
                &mut self.ipv6
            } else {
                &mut self.ip
            };
            target.offer(rank, Some(address));
        }
    }
}

#[derive(Default)]
struct WireGuardDraft {
    private_key: Slot<String>,
    public_key: Slot<String>,
    pre_shared_key: Slot<String>,
    mtu: Slot<i64>,
    workers: Slot<i64>,
    persistent_keepalive: Slot<i64>,
    udp: Slot<bool>,
    remote_dns_resolve: Slot<bool>,
    dns: Slot<Vec<String>>,
    allowed_ips: Slot<Vec<String>>,
    refresh_server_ip_interval: Slot<i64>,
    reserved: Slot<String>,
    ip: Slot<String>,
    ipv6: Slot<String>,
    amnezia: Slot<String>,
}

redacted_debug!(WireGuardDraft);

impl WireGuardDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "private-key" => self.private_key.offer(1, Some(p.text())),
            "privateKey" | "privatekey" | "private_key" => {
                self.private_key.offer(2, Some(p.text()));
            }
            "public-key" => self.public_key.offer(1, Some(p.text())),
            "publicKey" | "publickey" | "public_key" => self.public_key.offer(2, Some(p.text())),
            "pre-shared-key" => self.pre_shared_key.offer(1, Some(p.text())),
            "presharedkey" | "preSharedKey" | "preshared-key" | "pre_shared_key" => {
                self.pre_shared_key.offer(2, Some(p.text()));
            }
            "mtu" => self.mtu.offer(1, p.number()),
            "workers" => self.workers.offer(1, p.number()),
            "persistent-keepalive" => self.persistent_keepalive.offer(1, p.number()),
            "persistent_keepalive" | "persistentKeepalive" => {
                self.persistent_keepalive.offer(2, p.number());
            }
            "keepalive" => self.persistent_keepalive.offer(3, p.number()),
            "udp" => self.udp.offer(1, p.flag()),
            "remote-dns-resolve" => self.remote_dns_resolve.offer(1, p.flag()),
            "remote_dns_resolve" => self.remote_dns_resolve.offer(2, p.flag()),
            "dns" => self.dns.offer(1, Some(p.list())),
            "allowed-ips" => self.allowed_ips.offer(1, Some(p.list())),
            "allowedIps" | "allowedips" | "allowed_ips" => {
                self.allowed_ips.offer(2, Some(p.list()));
            }
            "refresh-server-ip-interval" => self.refresh_server_ip_interval.offer(1, p.number()),
            "refresh_server_ip_interval" => self.refresh_server_ip_interval.offer(2, p.number()),
            "reserved" => self.reserved.offer(1, Some(p.text())),
            "ipv6" => self.ipv6.offer(1, Some(p.text())),
            "amnezia-wg-option" => self.amnezia.offer(1, Some(p.text())),
            "address" => self.addresses(&p.text(), 2),
            "ip" => self.addresses(&p.text(), 3),
            _ => (),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = WireGuardDraft::default();
    for p in ShareBody::new("?private-key=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
