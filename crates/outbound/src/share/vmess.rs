use crate::{MkcpOptions, VmessNode};

use super::{
    common::{CommonDraft, V2Draft, basic, resolve_tls},
    json::{Field, Object},
    syntax::{
        ShareBody, ShareParameter, ShareUri, Slot, boolean, decode, decode_base64, integer,
        packet_encoding, security,
    },
    transport::{TransportDraft, network},
};

pub(super) fn parse(body: ShareBody<'_>) -> Option<VmessNode> {
    let endpoint = body.endpoint;
    let mut legacy = None;
    if !endpoint.contains('@') && !endpoint.is_empty() {
        let decoded = decode_base64(&decode(endpoint))
            .or_else(|| decode_base64(&decode(endpoint.strip_suffix('/')?)));
        if let Some(text) = decoded {
            if text.trim_start().starts_with('{') {
                return structured(&text, body);
            }
            if let Some(node) = quantumult(&text, body) {
                return Some(node);
            }
            if text.contains('@') {
                legacy = Some(text);
            }
        }
        if legacy.is_none() && !endpoint.contains(['.', ':', '[']) {
            return None;
        }
    }
    let uri = ShareUri::read(legacy.as_deref().unwrap_or(endpoint), false)?;
    let (user, password) = uri.credentials();
    let mut draft = VmessDraft::default();
    let uuid = if legacy.is_some() && password.is_some() {
        draft.cipher.offer(1, user.map(cipher));
        password
    } else {
        user
    };
    for p in body.parameters() {
        draft.read(&p);
    }
    let uuid = uuid.or_else(|| draft.shared.uuid.value.take());
    Some(draft.build(body.name(), uri.server(), uri.port(), uuid))
}

fn structured(text: &str, body: ShareBody<'_>) -> Option<VmessNode> {
    let root = Object::parse(text)?;
    if !root
        .field(&[
            "add", "server", "address", "id", "uuid", "ps", "name", "port", "v", "net",
        ])
        .present()
    {
        return None;
    }
    let mut draft = VmessDraft::default();
    draft.read_json(&root);
    Some(draft.build(
        body.name().or_else(|| root.text(&["ps", "name"])),
        root.text(&["add", "server", "address"]),
        root.field(&["port"]).number(),
        root.text(&["id", "uuid"]),
    ))
}

fn cipher(value: String) -> String {
    match value.to_ascii_lowercase().as_str() {
        "chacha20-ietf-poly1305" | "chacha20-poly1305" => "chacha20-poly1305".into(),
        "gcm" | "aead_aes_128_gcm" | "aead-aes-128-gcm" | "aes-128-gcm" => "aes-128-gcm".into(),
        "auto" => "auto".into(),
        "none" => "none".into(),
        _ => value,
    }
}

fn unquote(input: &str) -> &str {
    input
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(input)
}

fn quantumult(text: &str, body: ShareBody<'_>) -> Option<VmessNode> {
    let mut quoted = false;
    let mut columns = text
        .split_terminator(|ch| {
            if ch == '"' {
                quoted = !quoted;
            }
            !quoted && ch == ','
        })
        .map(str::trim_start);
    let (label, kind) = columns.next()?.split_once('=')?;
    if kind.trim() != "vmess" {
        return None;
    }
    let server = columns.next()?.trim_end().to_owned();
    let port = integer(columns.next()?);
    let mut draft = VmessDraft::default();
    if let Some(value) = columns.next() {
        draft
            .cipher
            .offer(1, Some(cipher(unquote(value.trim_end()).into())));
    }
    let uuid = columns
        .next()
        .map(|column| unquote(column.trim_end()).to_owned());
    for column in columns {
        if let Some((key, raw)) = column.split_once('=') {
            draft.read_column(key.trim(), unquote(raw.trim()));
        }
    }
    Some(draft.build(
        body.name().or_else(|| Some(label.trim_end().into())),
        Some(server),
        port,
        uuid,
    ))
}

#[derive(Default)]
struct VmessDraft {
    shared: V2Draft,
    cipher: Slot<String>,
    alter_id: Slot<i64>,
    padding: Slot<bool>,
    authenticated: Slot<bool>,
    seed: Slot<String>,
    verify: Slot<bool>,
}

redacted_debug!(VmessDraft);

impl VmessDraft {
    fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "encryption" => self.cipher.offer(1, Some(cipher(p.text()))),
            "scy" => self.cipher.offer(2, Some(cipher(p.text()))),
            "cipher" => self.cipher.offer(3, Some(cipher(p.text()))),
            "aid" => self.alter_id.offer(1, p.number()),
            "alterId" => self.alter_id.offer(2, p.number()),
            "alter-id" => self.alter_id.offer(3, p.number()),
            "global-padding" => self.padding.offer(1, p.flag()),
            "globalPadding" => self.padding.offer(2, p.flag()),
            "authenticated-length" => self.authenticated.offer(1, p.flag()),
            "authenticatedLength" => self.authenticated.offer(2, p.flag()),
            "seed" => self.seed.offer(1, Some(p.text())),
            "verify_cert" => self.verify.offer(1, p.flag()),
            _ => self.shared.read(p),
        }
    }

    fn read_column(&mut self, key: &str, value: &str) {
        let common = &mut self.shared.common;
        match key {
            "obfs" if matches!(value, "ws" | "wss") => {
                common.transport.network.offer(1, Some("ws".into()));
                if value == "wss" {
                    self.shared.tls.offer(1, Some(true));
                }
            }
            "obfs-path" => common.transport.path.offer(1, Some(value.into())),
            "obfs-header" => {
                if let Some((name, content)) = value.split_once(':')
                    && name.trim() == "Host"
                {
                    common.transport.host.offer(1, Some(content.trim().into()));
                }
            }
            "udp-relay" => common.udp.offer(1, boolean(value)),
            "fast-open" => common.tfo.offer(1, boolean(value)),
            "tls-verification" => self.verify.offer(1, boolean(value)),
            _ => (),
        }
    }

    fn read_json(&mut self, root: &Object<'_>) {
        let field = |keys: &[&str]| root.field(keys);
        let tls = field(&["tls", "security"]);
        // The JSON dialect always offers TLS, even when the key is absent.
        self.shared.tls.offer(
            1,
            tls.text()
                .as_deref()
                .and_then(security)
                .or_else(|| tls.flag()),
        );
        let common = &mut self.shared.common;
        json_transport(&mut common.transport, root);
        json_security(common, root);
        common.udp.offer(1, field(&["udp", "udp-relay"]).flag());
        common
            .tfo
            .offer(1, field(&["tfo", "fast-open", "fastopen"]).flag());
        common.remarks.offer(1, root.text(&["remarks", "remark"]));
        self.shared.packet_encoding.offer(
            1,
            root.text(&["packetEncoding", "packet-encoding"])
                .map(packet_encoding),
        );
        self.shared
            .packet_addr
            .offer(1, field(&["packet-addr", "packetAddr"]).flag());
        self.shared.xudp.offer(1, field(&["xudp"]).flag());
        self.cipher
            .offer(1, root.text(&["scy", "cipher", "encryption"]).map(cipher));
        self.alter_id
            .offer(1, field(&["aid", "alterId", "alter-id"]).number());
        self.padding
            .offer(1, field(&["global-padding", "globalPadding"]).flag());
        self.authenticated.offer(
            1,
            field(&["authenticated-length", "authenticatedLength"]).flag(),
        );
        self.seed.offer(1, root.text(&["seed"]));
        self.verify.offer(1, field(&["verify_cert"]).flag());
    }

    fn build(
        self,
        name: Option<String>,
        server: Option<String>,
        port: Option<i64>,
        uuid: Option<String>,
    ) -> VmessNode {
        let shared = self.shared;
        let mut common = shared.common;
        common.transport.resolve_host();
        let selected = network(&common.transport, false);
        let mkcp_opts = if matches!(selected.as_deref(), Some("mkcp" | "kcp"))
            && (self.seed.value.is_some() || common.transport.camouflage.value.is_some())
        {
            Some(MkcpOptions {
                seed: self.seed.value,
                header: common.transport.camouflage.value.take(),
                ..MkcpOptions::default()
            })
        } else {
            None
        };
        let transport = common.transport.build(selected);
        let (tls, reality_opts) = resolve_tls(shared.tls, common.reality);
        VmessNode {
            basic: basic(common.tfo.value),
            name: name.or(common.remarks.value),
            server,
            port,
            uuid,
            network: transport.network,
            skip_cert_verify: common
                .skip_verify
                .or_else(|| self.verify.value.map(|value| !value)),
            ws_opts: transport.ws,
            http_opts: transport.http,
            h2_opts: transport.h2,
            grpc_opts: transport.grpc,
            mkcp_opts,
            reality_opts,
            ech_opts: common.ech.build(),
            tls,
            servername: common.sni.value,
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
            cipher: self.cipher.value.or_else(|| Some("auto".into())),
            alter_id: Some(self.alter_id.value.unwrap_or_default()),
            global_padding: self.padding.value,
            authenticated_length: self.authenticated.value,
            ..VmessNode::default()
        }
    }
}

fn offer_present<'a, T>(
    slot: &mut Slot<T>,
    field: Field<'a>,
    read: impl FnOnce(Field<'a>) -> Option<T>,
) {
    if field.present() {
        slot.offer(1, read(field));
    }
}

fn offer_valid<T>(slot: &mut Slot<T>, value: Option<T>) {
    if value.is_some() {
        slot.offer(1, value);
    }
}

fn json_security(common: &mut CommonDraft, root: &Object<'_>) {
    let text = |keys: &[&str]| root.text(keys);
    common
        .sni
        .offer(1, text(&["sni", "servername", "serverName", "peer"]));
    offer_present(
        &mut common.skip_verify,
        root.field(&[
            "allowInsecure",
            "insecure",
            "allow-insecure",
            "skip-cert-verify",
        ]),
        Field::flag,
    );
    common
        .client_fp
        .offer(1, text(&["fp", "client-fingerprint", "clientFingerprint"]));
    common
        .fingerprint
        .offer(1, text(&["pcs", "fingerprint", "pinSHA256", "pin-sha256"]));
    common
        .name_verify
        .offer(1, text(&["name-cert-verify", "vcn"]));
    common.certificate.offer(1, text(&["certificate"]));
    common.private_key.offer(1, text(&["private-key"]));
    common.alpn.offer(1, root.field(&["alpn"]).strings());
    offer_valid(
        &mut common.reality.public_key,
        text(&["pbk", "publicKey", "public-key"]),
    );
    offer_valid(
        &mut common.reality.short_id,
        text(&["sid", "shortId", "short-id"]),
    );
    offer_valid(
        &mut common.reality.mlkem,
        root.field(&["support-x25519mlkem768", "supportX25519mlkem768"])
            .flag(),
    );
    offer_valid(&mut common.ech.config, text(&["ech-config", "ech"]));
    offer_valid(&mut common.ech.enable, root.field(&["ech-enable"]).flag());
    offer_valid(&mut common.ech.query, text(&["ech-query-server-name"]));
}

fn json_transport(transport: &mut TransportDraft, root: &Object<'_>) {
    let field = |keys: &[&str]| root.field(keys);
    let path = field(&["path", "wspath"]);
    let primary = field(&["host"]);
    let host = primary.or(field(&["obfsParam"]));
    transport.path_items = path.array();
    transport.host_items = host.array();
    offer_present(
        &mut transport.network,
        field(&["net", "network", "obfs"]),
        Field::text,
    );
    transport
        .camouflage
        .offer(1, root.text(&["type", "headerType", "header-type"]));
    transport.path.offer(1, path.text());
    if primary.string_or_null() {
        transport.host.offer(1, primary.text());
    } else {
        transport.legacy_host.offer(1, host.raw_headers());
    }
    offer_present(
        &mut transport.headers,
        field(&["headers"]),
        Field::raw_headers,
    );
    transport.method.offer(1, root.text(&["method"]));
    transport.service.offer(
        1,
        root.text(&["serviceName", "service-name", "grpc-service-name"]),
    );
    transport
        .agent
        .offer(1, root.text(&["grpc-user-agent", "grpcUserAgent"]));
    transport
        .ping
        .offer(1, field(&["ping-interval", "pingInterval"]).number());
    transport
        .connections
        .offer(1, field(&["max-connections", "maxConnections"]).number());
    transport
        .min_streams
        .offer(1, field(&["min-streams", "minStreams"]).number());
    transport
        .max_streams
        .offer(1, field(&["max-streams", "maxStreams"]).number());
    offer_present(&mut transport.ed, field(&["ed"]), Field::number);
    offer_present(
        &mut transport.maximum,
        field(&["max-early-data", "maxEarlyData"]),
        Field::number,
    );
    offer_present(
        &mut transport.early_header,
        field(&["eh", "early-data-header-name", "earlyDataHeaderName"]),
        Field::text,
    );
    transport
        .upgrade
        .offer(1, field(&["v2ray-http-upgrade", "http-upgrade"]).flag());
    offer_present(
        &mut transport.fast_open,
        field(&["v2ray-http-upgrade-fast-open", "http-upgrade-fast-open"]),
        Field::flag,
    );
    transport.legacy_ws.offer(1, field(&["ws"]).flag());
    transport.legacy_h2.offer(1, field(&["h2"]).flag());
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = VmessDraft::default();
    for p in ShareBody::new("?uuid=Unique_Credential").parameters() {
        draft.read(&p);
    }
    crate::share::tests::redacted(&draft);
}
