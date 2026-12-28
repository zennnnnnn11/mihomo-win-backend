mod plugin;

use crate::SsNode;

use super::{
    common::basic,
    syntax::{ShareBody, ShareParameter, ShareUri, Slot, decode, decode_base64},
};

#[derive(Default)]
struct SsDraft {
    udp: Slot<bool>,
    tfo: Slot<bool>,
    uot: Slot<bool>,
    uot_version: Slot<i64>,
    client_fp: Slot<String>,
    plugin: Slot<String>,
    shadow_tls: Slot<String>,
    gost: Slot<String>,
    v2ray: Slot<String>,
}

redacted_debug!(SsDraft);

impl SsDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "udp" => self.udp.offer(1, p.flag()),
            "udp-relay" => self.udp.offer(2, p.flag()),
            "tfo" => self.tfo.offer(1, p.flag()),
            "fast-open" | "fastopen" => self.tfo.offer(2, p.flag()),
            "udp-over-tcp" => self.uot.offer(1, p.flag()),
            "uot" => self.uot.offer(2, p.flag()),
            "udp_over_tcp" => self.uot.offer(3, p.flag()),
            "udp-over-tcp-version" => self.uot_version.offer(1, p.number()),
            "uot-version" => self.uot_version.offer(2, p.number()),
            "udp_over_tcp_version" => self.uot_version.offer(3, p.number()),
            "fp" => self.client_fp.offer(1, Some(p.text())),
            "client-fingerprint" => self.client_fp.offer(2, Some(p.text())),
            "clientFingerprint" => self.client_fp.offer(3, Some(p.text())),
            "plugin" => self.plugin.offer(1, Some(p.text())),
            "shadow-tls" => self.shadow_tls.offer(1, Some(p.text())),
            "gost" => self.gost.offer(1, Some(p.text())),
            "v2ray-plugin" => self.v2ray.offer(1, Some(p.text())),
            _ => (),
        }
    }

    fn apply_plugin(&self, node: &mut SsNode) {
        if let Some(text) = &self.plugin.value {
            plugin::sip003(node, text);
        } else if let Some(encoded) = &self.shadow_tls.value {
            plugin::legacy(node, "shadow-tls", encoded);
        } else if let Some(encoded) = &self.gost.value {
            plugin::legacy(node, "gost-plugin", encoded);
        } else if let Some(encoded) = &self.v2ray.value {
            plugin::legacy(node, "v2ray-plugin", encoded);
        }
    }
}

fn legacy_endpoint(endpoint: &str) -> Option<String> {
    if endpoint.contains('@') {
        return None;
    }
    let read = |s: &str| decode_base64(&decode(s)).filter(|s| s.contains('@'));
    read(endpoint).or_else(|| read(endpoint.strip_suffix('/')?))
}

fn credentials(user: &str, legacy: bool) -> Option<(String, String)> {
    if let Some((method, secret)) = user.split_once(':') {
        return Some(if legacy {
            (method.to_owned(), secret.to_owned())
        } else {
            (decode(method), decode(secret))
        });
    }
    let decoded = decode(user);
    let pair = decode_base64(&decoded).unwrap_or(decoded);
    let (method, secret) = pair.split_once(':')?;
    Some((method.to_owned(), secret.to_owned()))
}

pub(super) fn parse(body: ShareBody<'_>) -> Option<SsNode> {
    let decoded = legacy_endpoint(body.endpoint);
    let inner = decoded.as_deref().map(ShareBody::new);
    let endpoint = inner.map_or(body.endpoint, |link| link.endpoint);
    let uri = ShareUri::read(endpoint, true)?;
    if uri.user_raw.is_none() && !endpoint.is_empty() && !endpoint.contains(['.', ':', '[']) {
        return None;
    }
    let mut draft = SsDraft::default();
    for p in body
        .parameters()
        .chain(inner.unwrap_or_default().parameters())
    {
        draft.read(&p);
    }
    let mut node = SsNode {
        name: body.name().or_else(|| inner.and_then(ShareBody::name)),
        server: uri.server(),
        port: uri.port(),
        basic: basic(draft.tfo.value),
        udp: draft.udp.value,
        udp_over_tcp: draft.uot.value,
        udp_over_tcp_version: draft.uot_version.value,
        ..SsNode::default()
    };
    if let Some((method, password)) = uri
        .user_raw
        .and_then(|user| credentials(user, inner.is_some()))
    {
        node.cipher = Some(cipher(method));
        node.password = Some(password);
    }
    draft.apply_plugin(&mut node);
    node.client_fingerprint = draft.client_fp.value;
    Some(node)
}

fn cipher(original: String) -> String {
    let token = original.to_lowercase().replace('_', "-");
    match token.as_str() {
        "chacha20-poly1305" | "aead-chacha20-poly1305" => "chacha20-ietf-poly1305".into(),
        "xchacha20-poly1305" | "aead-xchacha20-poly1305" => "xchacha20-ietf-poly1305".into(),
        "aead-aes-128-gcm" => "aes-128-gcm".into(),
        "aead-aes-192-gcm" => "aes-192-gcm".into(),
        "aead-aes-256-gcm" => "aes-256-gcm".into(),
        "plain" => "none".into(),
        "none"
        | "aes-128-ctr"
        | "aes-192-ctr"
        | "aes-256-ctr"
        | "aes-128-cfb"
        | "aes-192-cfb"
        | "aes-256-cfb"
        | "rc4-md5"
        | "chacha20-ietf"
        | "xchacha20"
        | "chacha20"
        | "aes-128-gcm"
        | "aes-192-gcm"
        | "aes-256-gcm"
        | "chacha20-ietf-poly1305"
        | "xchacha20-ietf-poly1305"
        | "chacha8-ietf-poly1305"
        | "xchacha8-ietf-poly1305"
        | "rabbit128-poly1305"
        | "aes-128-ccm"
        | "aes-192-ccm"
        | "aes-256-ccm"
        | "aes-128-gcm-siv"
        | "aes-256-gcm-siv"
        | "aegis-128l"
        | "aegis-256"
        | "aez-384"
        | "deoxys-ii-256-128"
        | "lea-128-gcm"
        | "lea-192-gcm"
        | "lea-256-gcm"
        | "ascon128"
        | "ascon128a"
        | "2022-blake3-aes-128-gcm"
        | "2022-blake3-aes-256-gcm"
        | "2022-blake3-chacha20-poly1305"
        | "2022-blake3-chacha8-poly1305"
        | "2022-blake3-aes-128-ccm"
        | "2022-blake3-aes-256-ccm" => token,
        _ => original,
    }
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = SsDraft::default();
    for p in ShareBody::new("?plugin=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
