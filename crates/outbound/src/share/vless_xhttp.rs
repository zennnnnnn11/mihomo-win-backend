use crate::{EchOptions, RealityOptions, XhttpDownloadSettings, XhttpOptions, XhttpReuseSettings};

use super::{
    common::EchDraft,
    json::{self, Field, Object},
    syntax::{Slot, known_token, security},
    transport::TransportDraft,
};

const REUSE: &[&str] = &["xmux", "reuseSettings", "reuse-settings"];
const BUFFER: &[&str] = &["maxReceiveBufferPerStream", "max-receive-buffer-per-stream"];

#[derive(Default)]
pub(super) struct XhttpDraft {
    pub(super) mode: Slot<String>,
    pub(super) extra: Slot<String>,
    pub(super) buffer: Slot<i64>,
}

redacted_debug!(XhttpDraft);

impl XhttpDraft {
    pub(super) fn build(self, transport: &mut TransportDraft) -> Option<XhttpOptions> {
        let doc = self.extra.value.as_deref().and_then(Object::parse);
        if doc.is_none()
            && !transport.path.is_set()
            && !transport.host.is_set()
            && !transport.headers.is_set()
            && !self.mode.is_set()
            && !self.buffer.is_set()
        {
            return None;
        }
        let root = doc.unwrap_or_default();
        let text = |keys: &[&str]| root.text(keys);
        let scalar = |keys: &[&str]| root.field(keys).scalar();
        let mode = self.mode.or_else(|| text(&["mode"]));
        let headers = if transport.headers.is_set() {
            transport.headers.value.as_deref().and_then(json::headers)
        } else {
            root.field(&["headers"]).headers()
        };

        Some(XhttpOptions {
            path: std::mem::take(&mut transport.path).or_else(|| text(&["path"])),
            host: std::mem::take(&mut transport.host).or_else(|| text(&["host"])),
            mode: mode
                .map(|value| known_token(value, &["auto", "packet-up", "stream-up", "stream-one"])),
            headers,
            no_grpc_header: root
                .field(&["noGRPCHeader", "noGrpcHeader", "no-grpc-header"])
                .flag(),
            x_padding_bytes: scalar(&["xPaddingBytes", "x-padding-bytes"]),
            x_padding_obfs_mode: root
                .field(&["xPaddingObfsMode", "x-padding-obfs-mode"])
                .flag(),
            x_padding_key: text(&["xPaddingKey", "x-padding-key"]),
            x_padding_header: text(&["xPaddingHeader", "x-padding-header"]),
            x_padding_placement: text(&["xPaddingPlacement", "x-padding-placement"]),
            x_padding_method: text(&["xPaddingMethod", "x-padding-method"]),
            uplink_http_method: text(&[
                "uplinkHTTPMethod",
                "uplinkHttpMethod",
                "uplink-http-method",
            ]),
            session_placement: text(&[
                "sessionIDPlacement",
                "sessionPlacement",
                "session-placement",
            ]),
            session_key: text(&["sessionIDKey", "sessionKey", "session-key"]),
            session_table: text(&["sessionIDTable", "sessionTable", "session-table"]),
            session_length: scalar(&["sessionIDLength", "sessionLength", "session-length"]),
            seq_placement: text(&["seqPlacement", "seq-placement"]),
            seq_key: text(&["seqKey", "seq-key"]),
            uplink_data_placement: text(&["uplinkDataPlacement", "uplink-data-placement"]),
            uplink_data_key: text(&["uplinkDataKey", "uplink-data-key"]),
            uplink_chunk_size: scalar(&["uplinkChunkSize", "uplink-chunk-size"]),
            sc_max_each_post_bytes: scalar(&["scMaxEachPostBytes", "sc-max-each-post-bytes"]),
            sc_min_posts_interval_ms: scalar(&["scMinPostsIntervalMs", "sc-min-posts-interval-ms"]),
            max_receive_buffer_per_stream: self.buffer.or_else(|| root.field(BUFFER).number()),
            reuse_settings: reuse(root.field(REUSE)),
            download_settings: download(root.field(&["downloadSettings", "download-settings"])),
        })
    }
}

fn reuse(field: Field<'_>) -> Option<XhttpReuseSettings> {
    let obj = field.object()?;
    let scalar = |keys: &[&str]| obj.field(keys).scalar();
    Some(XhttpReuseSettings {
        max_connections: scalar(&["maxConnections", "max-connections"]),
        max_concurrency: scalar(&["maxConcurrency", "max-concurrency"]),
        c_max_reuse_times: scalar(&["cMaxReuseTimes", "c-max-reuse-times"]),
        h_max_request_times: scalar(&["hMaxRequestTimes", "h-max-request-times"]),
        h_max_reusable_secs: scalar(&["hMaxReusableSecs", "h-max-reusable-secs"]),
        h_keep_alive_period: obj
            .field(&["hKeepAlivePeriod", "h-keep-alive-period"])
            .number(),
    })
}

fn download(field: Field<'_>) -> Option<XhttpDownloadSettings> {
    let source = field.object()?;
    let xhttp = source
        .field(&["xhttpSettings", "splithttpSettings"])
        .object()
        .unwrap_or_default();
    let extra = xhttp.field(&["extra"]).object().unwrap_or_default();
    let tls = source.field(&["tlsSettings"]).object().unwrap_or_default();
    let reality = source.field(&["realitySettings", "reality-opts"]).object();
    let security_field = source.field(&["security"]);
    let enabled = if security_field.present() {
        security_field.text().as_deref().and_then(security)
    } else {
        source.field(&["tls"]).flag()
    };
    let reality_field = |keys: &[&str]| {
        reality
            .as_ref()
            .map_or_else(Field::default, |r| r.field(keys))
    };
    let nested = |keys: &[&str]| {
        extra
            .field(keys)
            .or(xhttp.field(keys))
            .or(source.field(keys))
    };
    let prefer_tls = |head: &[&str], tail: &[&str]| tls.field(head).or(source.field(tail));
    Some(XhttpDownloadSettings {
        server: source.text(&["address", "server"]),
        port: source.field(&["port"]).number(),
        tls: enabled,
        path: xhttp.field(&["path"]).or(source.field(&["path"])).text(),
        host: xhttp.field(&["host"]).or(source.field(&["host"])).text(),
        headers: xhttp
            .field(&["headers"])
            .or(extra.field(&["headers"]))
            .or(source.field(&["headers"]))
            .headers(),
        reuse_settings: reuse(nested(REUSE)),
        max_receive_buffer_per_stream: nested(BUFFER).number(),
        servername: tls
            .field(&["serverName", "sni", "servername"])
            .or(reality_field(&["serverName"]))
            .or(source.field(&["servername", "sni"]))
            .text(),
        client_fingerprint: tls
            .field(&["fingerprint", "client-fingerprint"])
            .or(reality_field(&["fingerprint"]))
            .or(source.field(&["client-fingerprint", "fp"]))
            .text(),
        alpn: prefer_tls(&["alpn"], &["alpn"]).strings(),
        skip_cert_verify: prefer_tls(
            &["allowInsecure", "skip-cert-verify"],
            &["skip-cert-verify", "insecure"],
        )
        .flag(),
        name_cert_verify: prefer_tls(&["name-cert-verify", "vcn"], &["name-cert-verify"]).text(),
        fingerprint: prefer_tls(&["pcs", "pinSHA256"], &["fingerprint"]).text(),
        certificate: prefer_tls(&["certificate"], &["certificate"]).text(),
        private_key: prefer_tls(&["private-key"], &["private-key"]).text(),
        ech_opts: download_ech(
            source.field(&["ech-opts"]),
            tls.field(&["echConfigList", "ech"]),
        ),
        reality_opts: reality
            .filter(|_| enabled != Some(false))
            .map(|r| RealityOptions {
                public_key: r.text(&["publicKey", "pbk", "public-key"]),
                short_id: r.text(&["shortId", "sid", "short-id"]),
                support_x25519mlkem768: r
                    .field(&["support-x25519mlkem768", "supportX25519mlkem768"])
                    .flag(),
            }),
        ..XhttpDownloadSettings::default()
    })
}

fn download_ech(field: Field<'_>, xray: Field<'_>) -> Option<EchOptions> {
    if let Some(obj) = field.object() {
        return Some(EchOptions {
            config: obj.text(&["config"]),
            enable: obj.field(&["enable"]).flag(),
            query_server_name: obj.text(&["query-server-name"]),
        });
    }
    let mut draft = EchDraft::default();
    draft.config.offer(1, Some(xray.text()?));
    draft.build()
}
