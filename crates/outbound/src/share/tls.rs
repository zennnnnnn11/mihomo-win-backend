//! URI TLS options with the Hysteria, `AnyTLS`, HTTP and SOCKS ranking.
//! TUIC and Hysteria 2 handle their exceptions before delegating here.

use super::{
    common::EchDraft,
    syntax::{ShareParameter, Slot},
};

pub(super) fn read_sni(sni: &mut Slot<String>, p: &ShareParameter<'_>) {
    match p.key.as_ref() {
        "sni" => sni.offer(1, Some(p.text())),
        "servername" | "serverName" => sni.offer(2, Some(p.text())),
        "peer" => sni.offer(3, Some(p.text())),
        _ => (),
    }
}

#[derive(Default)]
pub(super) struct TlsDraft {
    pub(super) sni: Slot<String>,
    pub(super) skip_cert_verify: Slot<bool>,
    pub(super) fingerprint: Slot<String>,
    pub(super) name_cert_verify: Slot<String>,
    pub(super) certificate: Slot<String>,
    pub(super) private_key: Slot<String>,
    pub(super) ech: EchDraft,
    pub(super) alpn: Slot<Vec<String>>,
}

redacted_debug!(TlsDraft);

impl TlsDraft {
    pub(super) fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "insecure" => self.skip_cert_verify.offer(1, p.flag()),
            "allowInsecure" | "allow-insecure" | "allow_insecure" => {
                self.skip_cert_verify.offer(2, p.flag());
            }
            "skip-cert-verify" | "skip_cert_verify" => self.skip_cert_verify.offer(3, p.flag()),
            "fingerprint" => self.fingerprint.offer(1, Some(p.text())),
            "pinSHA256" | "pin-sha256" => self.fingerprint.offer(2, Some(p.text())),
            "pcs" => self.fingerprint.offer(3, Some(p.text())),
            "name-cert-verify" => self.name_cert_verify.offer(1, Some(p.text())),
            "vcn" => self.name_cert_verify.offer(2, Some(p.text())),
            "certificate" => self.certificate.offer(1, Some(p.text())),
            "private-key" => self.private_key.offer(1, Some(p.text())),
            "alpn" => self.alpn.offer(1, Some(p.list())),
            key if key.starts_with("ech") => self.ech.read(p),
            _ => read_sni(&mut self.sni, p),
        }
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = TlsDraft::default();
    for p in super::syntax::ShareBody::new("?private-key=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
