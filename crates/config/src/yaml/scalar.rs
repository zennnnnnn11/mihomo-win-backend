//! Destination-aware YAML scalar resolution after alias expansion and merges.
//!
//! Preserves original plain scalar spelling for known Mihomo textual fields
//! (such as REALITY `short-id`, proxy/group names, and credentials) while
//! retaining existing null, boolean, and JSON-number inference elsewhere.

use serde_json::{Number, Value};

use super::{Mapping, Node};
use crate::policy;

#[derive(Clone, Copy)]
enum Context {
    Root,
    Inferred,
    Text,
    TextOrList,
    TextList,
    HeaderMap,
    ProxiesList,
    Proxy,
    RealityOpts,
    XhttpOpts,
    TransportOpts,
    ProxyProvidersMap,
    ProxyProvider,
    ProxyGroupsList,
    ProxyGroup,
}

pub(super) fn resolve_root(entries: Vec<(String, Node)>) -> Mapping {
    resolve_mapping(entries, Context::Root)
}

/// Preserve existing alias-as-mapping-key eligibility: only scalars that
/// infer to strings (quoted scalars or plain non-null/bool/number scalars)
/// may be referenced as YAML mapping keys.
pub(super) fn is_key_scalar(text: &str, plain: bool) -> bool {
    matches!(
        resolve_scalar(text.to_owned(), plain, false),
        Value::String(_)
    )
}

fn resolve_scalar(text: String, plain: bool, preserve_text: bool) -> Value {
    if !plain {
        return Value::String(text);
    }
    if matches!(text.as_str(), "" | "~" | "null" | "Null" | "NULL") {
        return Value::Null;
    }
    if preserve_text {
        return Value::String(text);
    }
    match text.as_str() {
        "true" | "True" | "TRUE" => return Value::Bool(true),
        "false" | "False" | "FALSE" => return Value::Bool(false),
        _ => {}
    }
    match text.parse::<Number>() {
        Ok(number) => Value::Number(number),
        Err(_) => Value::String(text),
    }
}

fn resolve_node(node: Node, ctx: Context) -> Value {
    match node {
        Node::Scalar { text, plain } => {
            let preserve_text = matches!(ctx, Context::Text | Context::TextOrList);
            resolve_scalar(text, plain, preserve_text)
        }
        Node::Sequence(items) => {
            let item_ctx = match ctx {
                Context::ProxiesList => Context::Proxy,
                Context::ProxyGroupsList => Context::ProxyGroup,
                Context::TextList | Context::TextOrList => Context::Text,
                Context::Root
                | Context::Inferred
                | Context::Text
                | Context::HeaderMap
                | Context::Proxy
                | Context::RealityOpts
                | Context::XhttpOpts
                | Context::TransportOpts
                | Context::ProxyProvidersMap
                | Context::ProxyProvider
                | Context::ProxyGroup => Context::Inferred,
            };
            Value::Array(
                items
                    .into_iter()
                    .map(|item| resolve_node(item, item_ctx))
                    .collect(),
            )
        }
        Node::Mapping(entries) => Value::Object(resolve_mapping(entries, ctx)),
    }
}

fn resolve_mapping(entries: Vec<(String, Node)>, ctx: Context) -> Mapping {
    let mut map = Mapping::with_capacity(entries.len());
    for (key, value) in entries {
        let child_ctx = child_context(ctx, &key);
        map.insert(key, resolve_node(value, child_ctx));
    }
    map
}

fn child_context(ctx: Context, key: &str) -> Context {
    match ctx {
        Context::Root => match key {
            "proxies" => Context::ProxiesList,
            "proxy-providers" => Context::ProxyProvidersMap,
            "proxy-groups" => Context::ProxyGroupsList,
            _ => Context::Inferred,
        },
        Context::ProxyProvidersMap => Context::ProxyProvider,
        Context::ProxyProvider => match policy::field(key).as_ref() {
            "payload" => Context::ProxiesList,
            "filter" | "exclude-filter" | "exclude-type" | "url" | "path" => Context::Text,
            "header" => Context::HeaderMap,
            _ => Context::Inferred,
        },
        Context::ProxyGroup => match policy::field(key).as_ref() {
            "name" | "filter" | "exclude-filter" | "exclude-type" | "url" | "icon" => Context::Text,
            "proxies" | "use" => Context::TextList,
            _ => Context::Inferred,
        },
        Context::Proxy => proxy_child_context(key),
        Context::RealityOpts => match policy::field(key).as_ref() {
            "short-id" | "public-key" => Context::Text,
            _ => Context::Inferred,
        },
        Context::XhttpOpts => match policy::field(key).as_ref() {
            "download-settings" => Context::Proxy,
            "headers" => Context::HeaderMap,
            "host" | "path" | "mode" | "x-padding-bytes" => Context::TextOrList,
            _ => Context::Inferred,
        },
        Context::TransportOpts => match policy::field(key).as_ref() {
            "headers" => Context::HeaderMap,
            "grpc-service-name"
            | "method"
            | "mode"
            | "password"
            | "cipher"
            | "config"
            | "early-data-header-name" => Context::Text,
            "host" | "path" => Context::TextOrList,
            _ => Context::Inferred,
        },
        Context::HeaderMap => Context::TextOrList,
        Context::Inferred
        | Context::Text
        | Context::TextOrList
        | Context::TextList
        | Context::ProxiesList
        | Context::ProxyGroupsList => Context::Inferred,
    }
}

fn proxy_child_context(key: &str) -> Context {
    match policy::field(key).as_ref() {
        "reality-opts" => Context::RealityOpts,
        "xhttp-opts" => Context::XhttpOpts,
        "ws-opts" | "h2-opts" | "http-opts" | "grpc-opts" | "ss-opts" | "ech-opts"
        | "plugin-opts" => Context::TransportOpts,
        "alpn" => Context::TextList,
        "headers" => Context::HeaderMap,
        "host" | "path" => Context::TextOrList,
        "name" | "server" | "dialer-proxy" | "interface-name" | "password" | "username"
        | "uuid" | "token" | "cipher" | "encryption" | "flow" | "auth" | "auth-str" | "obfs"
        | "obfs-password" | "obfs-param" | "protocol" | "protocol-param" | "sni" | "servername"
        | "client-fingerprint" | "fingerprint" | "certificate" | "private-key" | "public-key"
        | "pre-shared-key" | "network" | "plugin" | "ports" => Context::Text,
        _ => Context::Inferred,
    }
}
