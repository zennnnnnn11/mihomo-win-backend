use std::collections::{BTreeMap, BTreeSet};

use crate::{
    SsGostPluginOptions, SsJlsOptions, SsKcptunOptions, SsNode, SsObfsOptions,
    SsPluginOptions as Plugin, SsRestlsOptions, SsShadowTlsOptions, SsV2rayPluginOptions,
    share::{
        common::EchDraft,
        json::{self, Object},
        syntax::{ShareParameter, ShareParameters, Slot, decode_base64, known_token},
    },
};

pub(super) fn sip003(node: &mut SsNode, text: &str) {
    let (name, params) = text.split_once(';').unwrap_or((text, ""));
    if name.trim().is_empty() {
        return;
    }
    let plugin = match name.to_lowercase().as_str() {
        "obfs" | "obfs-local" | "simple-obfs" => "obfs",
        "v2ray-plugin" => "v2ray-plugin",
        "gost-plugin" => "gost-plugin",
        "shadowtls" | "shadow-tls" => "shadow-tls",
        "restls" => "restls",
        "jls" => "jls",
        "kcptun" => "kcptun",
        _ => name,
    };
    node.plugin = Some(plugin.to_owned());
    if params.is_empty() && !matches!(plugin, "v2ray-plugin" | "gost-plugin") {
        return;
    }
    if plugin == "kcptun" {
        node.plugin_opts = Some(Plugin::Kcptun(kcptun(params)));
        return;
    }
    let mut draft = PluginDraft::default();
    for p in ShareParameters::plugin(params) {
        draft.read(&p, plugin == "obfs");
    }
    node.plugin_opts = draft.build(plugin);
}

pub(super) fn legacy(node: &mut SsNode, name: &str, encoded: &str) {
    let Some(text) = decode_base64(encoded) else {
        return;
    };
    let Some(obj) = Object::parse(&text) else {
        return;
    };
    let host = obj.text(&["host"]);
    let path = obj.text(&["path"]);
    let route = obj
        .text(&["route", "mode"])
        .map(|v| known_token(v, &["ws", "wss", "websocket"]));
    let tls = obj.field(&["tls"]).flag();
    let options = match name {
        "shadow-tls" => Plugin::ShadowTls(SsShadowTlsOptions {
            host,
            password: obj.text(&["password"]),
            version: obj.field(&["version"]).number(),
            alpn: obj.field(&["alpn"]).strings(),
            ..SsShadowTlsOptions::default()
        }),
        "gost-plugin" => {
            let secure = route.as_deref() == Some("wss");
            Plugin::GostPlugin(SsGostPluginOptions {
                host,
                path,
                mode: Some(ws_mode(route, &["ws", "wss"])),
                tls: if secure { Some(true) } else { tls },
                ..SsGostPluginOptions::default()
            })
        }
        _ => Plugin::V2rayPlugin(SsV2rayPluginOptions {
            host,
            path,
            mode: Some(ws_mode(route, &["ws"])),
            tls,
            mux: obj.field(&["mux"]).flag(),
            headers: obj.field(&["headers"]).headers(),
            ..SsV2rayPluginOptions::default()
        }),
    };
    node.plugin = Some(options.plugin().to_owned());
    node.plugin_opts = Some(options);
    if let Some(address) = obj.text(&["address", "server"]) {
        node.server = Some(address);
    }
    if let Some(port) = obj.field(&["port"]).number() {
        node.port = Some(port);
    }
}

fn ws_mode(mode: Option<String>, aliases: &[&str]) -> String {
    mode.filter(|s| !aliases.contains(&s.as_str()))
        .unwrap_or_else(|| "websocket".into())
}

#[derive(Default)]
struct PluginDraft {
    mode: Slot<String>,
    host: Slot<String>,
    path: Slot<String>,
    tls: Slot<bool>,
    mux: Slot<bool>,
    fingerprint: Slot<String>,
    certificate: Slot<String>,
    private_key: Slot<String>,
    name_verify: Slot<String>,
    skip_verify: Slot<bool>,
    headers: Slot<BTreeMap<String, String>>,
    upgrade: Slot<bool>,
    fast_open: Slot<bool>,
    ech: EchDraft,
    password: Slot<String>,
    username: Slot<String>,
    alpn: Slot<Vec<String>>,
    version: Slot<i64>,
    hint: Slot<String>,
    script: Slot<String>,
    force_tls12: Slot<bool>,
}

redacted_debug!(PluginDraft);

impl PluginDraft {
    fn read(&mut self, p: &ShareParameter<'_>, obfs: bool) {
        let (standard, legacy) = if obfs { (2, 1) } else { (1, 2) };
        match p.key.as_ref() {
            "mode" => self.mode.offer(standard, Some(p.text())),
            "obfs" => self.mode.offer(legacy, Some(p.text())),
            "host" => self.host.offer(standard, Some(p.text())),
            "obfs-host" => self.host.offer(legacy, Some(p.text())),
            "path" => self.path.offer(1, Some(p.text())),
            "tls" => self.tls.offer(1, p.flag()),
            "mux" => self.mux.offer(1, p.flag()),
            "fingerprint" => self.fingerprint.offer(1, Some(p.text())),
            "pinSHA256" => self.fingerprint.offer(2, Some(p.text())),
            "pcs" => self.fingerprint.offer(3, Some(p.text())),
            "certificate" => self.certificate.offer(1, Some(p.text())),
            "private-key" => self.private_key.offer(1, Some(p.text())),
            "name-cert-verify" => self.name_verify.offer(1, Some(p.text())),
            "skip-cert-verify" => self.skip_verify.offer(1, p.flag()),
            "allowInsecure" | "allow-insecure" => self.skip_verify.offer(2, p.flag()),
            "insecure" => self.skip_verify.offer(3, p.flag()),
            "headers" => self.headers.offer(1, json::headers(&p.text())),
            "v2ray-http-upgrade" => self.upgrade.offer(1, p.flag()),
            "http-upgrade" => self.upgrade.offer(2, p.flag()),
            "v2ray-http-upgrade-fast-open" => self.fast_open.offer(1, p.flag()),
            "http-upgrade-fast-open" => self.fast_open.offer(2, p.flag()),
            "password" => self.password.offer(1, Some(p.text())),
            "username" => self.username.offer(1, Some(p.text())),
            "alpn" => self.alpn.offer(1, Some(p.list())),
            "version" => self.version.offer(1, p.number()),
            "version-hint" => self.hint.offer(1, Some(p.text())),
            "restls-script" => self.script.offer(1, Some(p.text())),
            "force-tls12" => self.force_tls12.offer(1, p.flag()),
            "force-tls-12" => self.force_tls12.offer(2, p.flag()),
            _ => self.ech.read(p),
        }
    }

    fn build(self, plugin: &str) -> Option<Plugin> {
        let host = self.host.value;
        let mode = self.mode.value;
        let ws = |v| known_token(v, &["ws", "websocket", "httpupgrade"]);
        Some(match plugin {
            "obfs" => Plugin::Obfs(SsObfsOptions {
                host,
                mode: mode.map(|v| known_token(v, &["http", "tls"])),
            }),
            "v2ray-plugin" => {
                let mode = mode.map(ws);
                let upgrade = self
                    .upgrade
                    .or_else(|| (mode.as_deref() == Some("httpupgrade")).then_some(true));
                Plugin::V2rayPlugin(SsV2rayPluginOptions {
                    mode: Some(ws_mode(mode, &["ws", "httpupgrade"])),
                    host,
                    path: self.path.value,
                    tls: self.tls.value,
                    mux: self.mux.value,
                    headers: self.headers.value,
                    ech_opts: self.ech.build(),
                    fingerprint: self.fingerprint.value,
                    certificate: self.certificate.value,
                    private_key: self.private_key.value,
                    skip_cert_verify: self.skip_verify.value,
                    name_cert_verify: self.name_verify.value,
                    v2ray_http_upgrade: upgrade,
                    v2ray_http_upgrade_fast_open: self.fast_open.value,
                })
            }
            "gost-plugin" => Plugin::GostPlugin(SsGostPluginOptions {
                mode: Some(ws_mode(mode.map(ws), &["ws"])),
                host,
                path: self.path.value,
                tls: self.tls.value,
                mux: self.mux.value,
                headers: self.headers.value,
                ech_opts: self.ech.build(),
                fingerprint: self.fingerprint.value,
                certificate: self.certificate.value,
                private_key: self.private_key.value,
                skip_cert_verify: self.skip_verify.value,
                name_cert_verify: self.name_verify.value,
            }),
            "shadow-tls" => Plugin::ShadowTls(SsShadowTlsOptions {
                host,
                password: self.password.value,
                version: self.version.value,
                alpn: self.alpn.value,
                fingerprint: self.fingerprint.value,
                certificate: self.certificate.value,
                private_key: self.private_key.value,
                skip_cert_verify: self.skip_verify.value,
                name_cert_verify: self.name_verify.value,
            }),
            "restls" => Plugin::Restls(SsRestlsOptions {
                host,
                password: self.password.value,
                version_hint: self.hint.value,
                restls_script: self.script.value,
                force_tls12: self.force_tls12.value,
                fingerprint: self.fingerprint.value,
                skip_cert_verify: self.skip_verify.value,
                name_cert_verify: self.name_verify.value,
            }),
            "jls" => Plugin::Jls(SsJlsOptions {
                host,
                username: self.username.value,
                password: self.password.value,
                alpn: self.alpn.value,
            }),
            _ => return None,
        })
    }
}

// All kcptun keys have a single spelling. Track presence separately so even
// an invalid first value blocks subsequent repetitions.
fn kcptun(params: &str) -> SsKcptunOptions {
    let mut opts = SsKcptunOptions::default();
    let mut seen = BTreeSet::new();
    for p in ShareParameters::plugin(params) {
        if !seen.insert(p.key.clone()) {
            continue;
        }
        match p.key.as_ref() {
            "key" => opts.key = Some(p.text()),
            "crypt" => opts.crypt = Some(p.text()),
            "mode" => opts.mode = Some(p.text()),
            "conn" => opts.conn = p.number(),
            "autoexpire" => opts.autoexpire = p.number(),
            "scavengettl" => opts.scavengettl = p.number(),
            "mtu" => opts.mtu = p.number(),
            "ratelimit" => opts.ratelimit = p.number(),
            "sndwnd" => opts.sndwnd = p.number(),
            "rcvwnd" => opts.rcvwnd = p.number(),
            "datashard" => opts.datashard = p.number(),
            "parityshard" => opts.parityshard = p.number(),
            "dscp" => opts.dscp = p.number(),
            "nocomp" => opts.nocomp = p.flag(),
            "acknodelay" => opts.acknodelay = p.flag(),
            "nodelay" => opts.nodelay = p.number(),
            "interval" => opts.interval = p.number(),
            "resend" => opts.resend = p.number(),
            "nc" => opts.nc = p.number(),
            "sockbuf" => opts.sockbuf = p.number(),
            "smuxver" => opts.smuxver = p.number(),
            "smuxbuf" => opts.smuxbuf = p.number(),
            "framesize" => opts.framesize = p.number(),
            "streambuf" => opts.streambuf = p.number(),
            "keepalive" => opts.keepalive = p.number(),
            _ => (),
        }
    }
    opts
}

#[test]
fn draft_debug_redacts_credentials() {
    let mut draft = PluginDraft::default();
    for p in ShareParameters::plugin("password=Unique_Credential") {
        draft.read(&p, false);
    }
    crate::share::tests::redacted(&draft);
}
