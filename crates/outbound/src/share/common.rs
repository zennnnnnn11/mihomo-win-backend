//! Options shared by VLESS, `VMess` and Trojan. Keep URI ranks separate from
//! the ordered JSON property lookup used by classic `VMess` records.

use crate::{BasicOption, EchOptions, RealityOptions};

use super::{
    syntax::{ShareParameter, Slot, known_token, packet_encoding, security},
    transport::TransportDraft,
};

#[derive(Default)]
pub(super) struct EchDraft {
    pub(super) config: Slot<String>,
    pub(super) enable: Slot<bool>,
    pub(super) query: Slot<String>,
}

impl EchDraft {
    pub(super) fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "ech-config" => self.config.offer(1, Some(p.text())),
            "ech" => self.config.offer(2, Some(p.text())),
            "ech-enable" => self.enable.offer(1, p.flag()),
            "ech-query-server-name" => self.query.offer(1, Some(p.text())),
            _ => (),
        }
    }

    pub(super) fn build(self) -> Option<EchOptions> {
        if !self.config.is_set() && !self.enable.is_set() && !self.query.is_set() {
            return None;
        }
        let enable = self.enable.or_else(|| self.config.is_set().then_some(true));
        let mut query_server_name = self.query.value;
        let config = self.config.value.filter(|raw| {
            if !raw.contains("://") {
                return true;
            }
            if let Some((domain, resolver)) = raw.split_once('+')
                && !domain.is_empty()
                && resolver.contains("://")
            {
                query_server_name.get_or_insert_with(|| domain.to_owned());
            }
            false
        });
        Some(EchOptions {
            enable,
            config,
            query_server_name,
        })
    }
}

#[derive(Default)]
pub(super) struct RealityDraft {
    pub(super) public_key: Slot<String>,
    pub(super) short_id: Slot<String>,
    pub(super) mlkem: Slot<bool>,
}

impl RealityDraft {
    pub(super) fn build(self) -> Option<RealityOptions> {
        (self.public_key.is_set() || self.short_id.is_set() || self.mlkem.is_set()).then_some(
            RealityOptions {
                public_key: self.public_key.value,
                short_id: self.short_id.value,
                support_x25519mlkem768: self.mlkem.value,
            },
        )
    }
}

#[derive(Default)]
pub(super) struct CommonDraft {
    pub(super) transport: TransportDraft,
    pub(super) ech: EchDraft,
    pub(super) reality: RealityDraft,
    pub(super) sni: Slot<String>,
    pub(super) skip_verify: Slot<bool>,
    pub(super) client_fp: Slot<String>,
    pub(super) fingerprint: Slot<String>,
    pub(super) name_verify: Slot<String>,
    pub(super) certificate: Slot<String>,
    pub(super) private_key: Slot<String>,
    pub(super) alpn: Slot<Vec<String>>,
    pub(super) udp: Slot<bool>,
    pub(super) tfo: Slot<bool>,
    pub(super) remarks: Slot<String>,
}

fn client_fp(p: &ShareParameter<'_>) -> String {
    known_token(
        p.text(),
        &[
            "chrome",
            "firefox",
            "safari",
            "ios",
            "android",
            "edge",
            "360",
            "qq",
            "random",
            "randomized",
        ],
    )
}

impl CommonDraft {
    pub(super) fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "sni" => self.sni.offer(1, Some(p.text())),
            "servername" | "serverName" => self.sni.offer(2, Some(p.text())),
            "peer" => self.sni.offer(3, Some(p.text())),
            "allowInsecure" => self.skip_verify.offer(1, p.flag()),
            "insecure" => self.skip_verify.offer(2, p.flag()),
            "allow-insecure" | "allow_insecure" => self.skip_verify.offer(3, p.flag()),
            "skip-cert-verify" | "skip_cert_verify" => self.skip_verify.offer(4, p.flag()),
            "fp" => self.client_fp.offer(1, Some(client_fp(p))),
            "client-fingerprint" => self.client_fp.offer(2, Some(client_fp(p))),
            "clientFingerprint" => self.client_fp.offer(3, Some(client_fp(p))),
            "pcs" => self.fingerprint.offer(1, Some(p.text())),
            "fingerprint" => self.fingerprint.offer(2, Some(p.text())),
            "pinSHA256" | "pin-sha256" => self.fingerprint.offer(3, Some(p.text())),
            "name-cert-verify" => self.name_verify.offer(1, Some(p.text())),
            "vcn" => self.name_verify.offer(2, Some(p.text())),
            "certificate" => self.certificate.offer(1, Some(p.text())),
            "private-key" => self.private_key.offer(1, Some(p.text())),
            "alpn" => self.alpn.offer(1, Some(p.list())),
            "pbk" => self.reality.public_key.offer(1, Some(p.text())),
            "publicKey" => self.reality.public_key.offer(2, Some(p.text())),
            "public-key" => self.reality.public_key.offer(3, Some(p.text())),
            "sid" => self.reality.short_id.offer(1, Some(p.text())),
            "shortId" => self.reality.short_id.offer(2, Some(p.text())),
            "short-id" => self.reality.short_id.offer(3, Some(p.text())),
            "support-x25519mlkem768" => self.reality.mlkem.offer(1, p.flag()),
            "supportX25519mlkem768" => self.reality.mlkem.offer(2, p.flag()),
            "udp" => self.udp.offer(1, p.flag()),
            "udp-relay" => self.udp.offer(2, p.flag()),
            "tfo" => self.tfo.offer(1, p.flag()),
            "fast-open" | "fastopen" => self.tfo.offer(2, p.flag()),
            "remarks" => self.remarks.offer(1, Some(p.text())),
            "remark" => self.remarks.offer(2, Some(p.text())),
            key if key.starts_with("ech") => self.ech.read(p),
            _ => self.transport.read(p),
        }
    }
}

#[derive(Default)]
pub(super) struct V2Draft {
    pub(super) common: CommonDraft,
    pub(super) uuid: Slot<String>,
    pub(super) tls: Slot<bool>,
    pub(super) packet_encoding: Slot<String>,
    pub(super) packet_addr: Slot<bool>,
    pub(super) xudp: Slot<bool>,
}

impl V2Draft {
    pub(super) fn read(&mut self, p: &ShareParameter<'_>) {
        let transport = &mut self.common.transport;
        match p.key.as_ref() {
            "uuid" => self.uuid.offer(1, Some(p.text())),
            "id" => self.uuid.offer(2, Some(p.text())),
            "headerType" => transport.camouflage.offer(1, Some(p.text())),
            "header-type" => transport.camouflage.offer(2, Some(p.text())),
            "header_type" => transport.camouflage.offer(3, Some(p.text())),
            "security" => self.tls.offer(1, security(&p.text())),
            "tls" => self.tls.offer(2, p.flag().or_else(|| security(&p.text()))),
            "obfsParam" => transport.legacy_host.offer(1, Some(p.text())),
            "method" => transport.method.offer(1, Some(p.text())),
            "h2" => transport.legacy_h2.offer(1, p.flag()),
            "packetEncoding" => self
                .packet_encoding
                .offer(1, Some(packet_encoding(p.text()))),
            "packet-encoding" => self
                .packet_encoding
                .offer(2, Some(packet_encoding(p.text()))),
            "packet_encoding" => self
                .packet_encoding
                .offer(3, Some(packet_encoding(p.text()))),
            "packet-addr" => self.packet_addr.offer(1, p.flag()),
            "packetAddr" => self.packet_addr.offer(2, p.flag()),
            "xudp" => self.xudp.offer(1, p.flag()),
            _ => self.common.read(p),
        }
    }
}

pub(super) fn resolve_tls(
    tls: Slot<bool>,
    reality: RealityDraft,
) -> (Option<bool>, Option<RealityOptions>) {
    if tls.value == Some(false) {
        return (Some(false), None);
    }
    let options = reality.build();
    let enabled = tls.or_else(|| {
        options
            .as_ref()?
            .public_key
            .as_ref()
            .filter(|key| !key.is_empty())
            .map(|_| true)
    });
    (enabled, options)
}

pub(super) fn basic(tfo: Option<bool>) -> BasicOption {
    BasicOption {
        tfo,
        ..BasicOption::default()
    }
}

redacted_debug!(EchDraft, RealityDraft, CommonDraft, V2Draft);
