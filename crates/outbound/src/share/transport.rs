use std::collections::BTreeMap;

use crate::{GrpcOptions, Http2Options, HttpOptions, WsOptions};

use super::{
    json::{self, Object},
    syntax::{ShareParameter, Slot, decode, integer, known_token, list},
};

#[derive(Default)]
pub(super) struct TransportDraft {
    pub(super) network: Slot<String>,
    pub(super) camouflage: Slot<String>,
    pub(super) legacy_ws: Slot<bool>,
    pub(super) legacy_h2: Slot<bool>,
    pub(super) legacy_host: Slot<String>,
    pub(super) path: Slot<String>,
    pub(super) host: Slot<String>,
    pub(super) headers: Slot<String>,
    pub(super) method: Slot<String>,
    pub(super) path_items: Option<Vec<String>>,
    pub(super) host_items: Option<Vec<String>>,
    pub(super) service: Slot<String>,
    pub(super) agent: Slot<String>,
    pub(super) ping: Slot<i64>,
    pub(super) connections: Slot<i64>,
    pub(super) min_streams: Slot<i64>,
    pub(super) max_streams: Slot<i64>,
    pub(super) ed: Slot<i64>,
    pub(super) maximum: Slot<i64>,
    pub(super) early_header: Slot<String>,
    pub(super) upgrade: Slot<bool>,
    pub(super) fast_open: Slot<bool>,
}

redacted_debug!(TransportDraft);

#[derive(Default)]
pub(super) struct Transport {
    pub(super) network: Option<String>,
    pub(super) ws: Option<WsOptions>,
    pub(super) grpc: Option<GrpcOptions>,
    pub(super) http: Option<HttpOptions>,
    pub(super) h2: Option<Http2Options>,
}

impl TransportDraft {
    pub(super) fn read(&mut self, p: &ShareParameter<'_>) {
        match p.key.as_ref() {
            "type" => self.network.offer(1, Some(p.text())),
            "network" => self.network.offer(2, Some(p.text())),
            "net" => self.network.offer(3, Some(p.text())),
            "obfs" => self.network.offer(4, Some(p.text())),
            "ws" => self.legacy_ws.offer(1, p.flag()),
            "path" => self.path.offer(1, Some(p.text())),
            "wspath" | "wsPath" => self.path.offer(2, Some(p.text())),
            "host" => self.host.offer(1, Some(p.text())),
            "headers" => self.headers.offer(1, Some(p.text())),
            "serviceName" => self.service.offer(1, Some(p.text())),
            "service-name" => self.service.offer(2, Some(p.text())),
            "grpc-service-name" => self.service.offer(3, Some(p.text())),
            "grpc-user-agent" => self.agent.offer(1, Some(p.text())),
            "grpcUserAgent" => self.agent.offer(2, Some(p.text())),
            "ping-interval" => self.ping.offer(1, p.number()),
            "pingInterval" => self.ping.offer(2, p.number()),
            "max-connections" => self.connections.offer(1, p.number()),
            "maxConnections" => self.connections.offer(2, p.number()),
            "min-streams" => self.min_streams.offer(1, p.number()),
            "minStreams" => self.min_streams.offer(2, p.number()),
            "max-streams" => self.max_streams.offer(1, p.number()),
            "maxStreams" => self.max_streams.offer(2, p.number()),
            "ed" => self.ed.offer(1, p.number()),
            "max-early-data" => self.maximum.offer(1, p.number()),
            "maxEarlyData" => self.maximum.offer(2, p.number()),
            "eh" => self.early_header.offer(1, Some(p.text())),
            "early-data-header-name" => self.early_header.offer(2, Some(p.text())),
            "earlyDataHeaderName" => self.early_header.offer(3, Some(p.text())),
            "v2ray-http-upgrade" => self.upgrade.offer(1, p.flag()),
            "http-upgrade" => self.upgrade.offer(2, p.flag()),
            "v2ray-http-upgrade-fast-open" => self.fast_open.offer(1, p.flag()),
            "http-upgrade-fast-open" => self.fast_open.offer(2, p.flag()),
            _ => (),
        }
    }

    pub(super) fn selected_network(&self) -> Option<String> {
        if self.network.is_set() {
            self.network.value.clone()
        } else if self.legacy_ws.value == Some(true) {
            Some("ws".into())
        } else {
            (self.legacy_h2.value == Some(true)).then(|| "h2".into())
        }
    }

    pub(super) fn resolve_host(&mut self) {
        if self.host.is_set() || !self.legacy_host.is_set() {
            return;
        }
        let raw = self.legacy_host.value.take();
        if let Some(headers) = raw.as_deref().and_then(json::headers) {
            self.host.offer(
                2,
                headers.get("Host").or_else(|| headers.get("host")).cloned(),
            );
            self.headers.offer(2, raw);
        } else {
            self.host.offer(2, raw);
        }
    }

    pub(super) fn build(self, network: Option<String>) -> Transport {
        let mut result = Transport {
            network,
            ..Transport::default()
        };
        match result.network.as_deref() {
            Some(kind @ ("ws" | "httpupgrade")) => {
                result.ws = self.web_socket(kind == "httpupgrade");
                result.network = Some("ws".into());
            }
            Some("http") => result.http = self.http(),
            Some("h2") => result.h2 = self.http2(),
            Some("grpc") => result.grpc = self.grpc(),
            _ => (),
        }
        result
    }

    fn web_socket(self, is_upgrade: bool) -> Option<WsOptions> {
        let mut path = self.path.value;
        let (path_data, path_header) = path_early_data(&mut path);
        let size = if self.ed.is_set() {
            self.ed.value
        } else {
            path_data
        };
        let maximum = if is_upgrade {
            self.maximum.value
        } else {
            self.ed.or_else(|| self.maximum.or_else(|| path_data))
        };
        let fast_open = self
            .fast_open
            .or_else(|| (is_upgrade && size.is_some()).then_some(true));
        let header = self.early_header.or_else(|| {
            path_header.or_else(|| {
                (!is_upgrade && size.is_some()).then(|| "Sec-WebSocket-Protocol".into())
            })
        });
        let headers = with_host(
            self.headers.value.as_deref().and_then(json::headers),
            self.host.value,
        );
        let opts = WsOptions {
            path,
            headers,
            max_early_data: maximum,
            early_data_header_name: header,
            v2ray_http_upgrade: if is_upgrade {
                Some(true)
            } else {
                self.upgrade.value
            },
            v2ray_http_upgrade_fast_open: fast_open,
        };
        (opts != WsOptions::default()).then_some(opts)
    }

    fn http(self) -> Option<HttpOptions> {
        let mut headers = self
            .headers
            .value
            .as_deref()
            .and_then(Object::parse)
            .map(|obj| obj.headers(|v| v.text().map(|s| vec![s]).or_else(|| v.array())));
        if let Some(host) = self.host.value {
            headers
                .get_or_insert_with(BTreeMap::new)
                .entry("Host".into())
                .or_insert_with(|| list(&host));
        }
        let path = self
            .path_items
            .or_else(|| self.path.value.as_deref().map(list));
        let opts = HttpOptions {
            headers,
            path,
            method: self.method.value,
        };
        (opts != HttpOptions::default()).then_some(opts)
    }

    fn http2(self) -> Option<Http2Options> {
        let host = self
            .host_items
            .or_else(|| self.host.value.as_deref().map(list));
        let opts = Http2Options {
            host,
            path: self.path.value,
        };
        (opts != Http2Options::default()).then_some(opts)
    }

    fn grpc(self) -> Option<GrpcOptions> {
        let opts = GrpcOptions {
            grpc_service_name: self.service.value.or(self.path.value),
            grpc_user_agent: self.agent.value,
            ping_interval: self.ping.value,
            max_connections: self.connections.value,
            min_streams: self.min_streams.value,
            max_streams: self.max_streams.value,
        };
        (opts != GrpcOptions::default()).then_some(opts)
    }
}

pub(super) fn network(draft: &TransportDraft, split_http: bool) -> Option<String> {
    let token = draft.selected_network().map(|name| {
        known_token(
            name,
            &[
                "tcp",
                "raw",
                "http",
                "h2",
                "http2",
                "ws",
                "websocket",
                "httpupgrade",
                "http-upgrade",
                "grpc",
                "xhttp",
                "splithttp",
                "kcp",
                "mkcp",
                "mekya",
                "none",
            ],
        )
    });
    let http_header = draft
        .camouflage
        .value
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("http"));
    match token.as_deref() {
        None | Some("tcp" | "raw") if http_header => Some("http".into()),
        Some("raw") => Some("tcp".into()),
        Some("http" | "http2") => Some("h2".into()),
        Some("websocket") => Some("ws".into()),
        Some("http-upgrade") => Some("httpupgrade".into()),
        Some("splithttp") if split_http => Some("xhttp".into()),
        _ => token,
    }
}

fn with_host(
    mut headers: Option<BTreeMap<String, String>>,
    host: Option<String>,
) -> Option<BTreeMap<String, String>> {
    if let Some(host) = host {
        headers
            .get_or_insert_with(BTreeMap::new)
            .entry("Host".into())
            .or_insert(host);
    }
    headers
}

// Only valid ed entries are removed. Leave eh and every other component
// (including empty query parts) byte-for-byte intact.
fn path_early_data(path: &mut Option<String>) -> (Option<i64>, Option<String>) {
    let Some((prefix, query)) = path.as_deref().and_then(|s| s.split_once('?')) else {
        return (None, None);
    };
    let mut size = None;
    let mut header = None;
    let mut rebuilt = prefix.to_owned();
    let mut separator = '?';
    for part in query.split('&') {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        if key == "ed"
            && let Some(n) = integer(&decode(value))
        {
            size.get_or_insert(n);
            continue;
        }
        if key == "eh" && header.is_none() {
            header = Some(decode(value));
        }
        rebuilt.push(separator);
        rebuilt.push_str(part);
        separator = '&';
    }
    if size.is_some() {
        *path = Some(rebuilt);
    }
    (size, header)
}
