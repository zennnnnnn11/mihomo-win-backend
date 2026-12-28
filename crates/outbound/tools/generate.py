"""Generate the outbound wire types from the pinned AST snapshot (Python 3.10+)."""

import argparse
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import subprocess


ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "src" / "models.rs"
SCALARS = {
    "bool": "bool", "string": "String", "text": "String",
    "int": "i64", "int64": "i64", "int32": "i32", "float64": "f64",
    "uint8": "u8", "uint16": "u16", "uint32": "u32", "uint64": "u64",
}
NAMES = {
    "wireguard": "WireGuard", "shadowquic": "ShadowQuic", "trusttunnel": "TrustTunnel",
    "openvpn": "OpenVpn", "zerotier": "ZeroTier", "easytier": "EasyTier",
}
ACRONYMS = {
    "XHTTP": "Xhttp", "HTTP": "Http", "TLS": "Tls", "JLS": "Jls", "WS": "Ws",
    "MKCP": "Mkcp", "ECH": "Ech", "IPStack": "IpStack", "TrojanSS": "TrojanSs",
    "AmneziaWG": "AmneziaWg",
}
SECONDARY = {
    "ss": ("plugin-opts", "SsPluginOptions", "Options"),
    "snell": ("obfs-opts", "SnellObfsOptions", "ObfsOptions"),
}


@dataclass(frozen=True)
class Field:
    key: str
    ty: str
    required: bool = False
    pointer: bool = False
    flatten: bool = False

    @property
    def ident(self):
        return re.sub(r"([A-Z])", r"_\1", self.key).lower().replace("-", "_")


def pascal(key):
    return NAMES.get(key, "".join(part.capitalize() for part in key.split("-")))


def option_name(obj):
    name = obj["go_name"]
    for old, new in ACRONYMS.items():
        name = name.replace(old, new)
    return name


def branches(protocol):
    proto = protocol["type"]
    key, _, suffix = SECONDARY[proto]
    for branch in protocol["secondary_decoders"]:
        values = branch.get("selector_values", [])
        if key != branch["key"] or len(values) > 1 or (not values and proto != "snell"):
            raise ValueError(f"Unsupported branch {branch}")
        label = values[0] if values else "simple"
        yield label, pascal(proto) + pascal(label) + suffix, branch["object"]


def catalogue(spec):
    """Walk every build and decoder, coalescing only identical Rust contracts."""
    objects = spec["objects"]
    definitions = {}
    visited = set()
    visiting = set()
    shared = spec["shared_secondary_decoder"]

    def lower(shape):
        match shape["kind"]:
            case "object":
                ref = shape["object"]
                name = option_name(objects[ref])
                visit(ref, name)
                return name
            case "list":
                return f'Vec<{lower(shape["element"])}>'
            case "map":
                if lower(shape["key"]) != "String":
                    raise ValueError(f"Unsupported map key {shape}")
                return f'BTreeMap<String, {lower(shape["element"])}>'
            case kind:
                return SCALARS[kind]  # Reject unbound "any" and new scalar kinds.

    def visit(ref, name, protocol=None):
        if ref in visiting:
            raise ValueError(f"Recursive object {ref}")
        if (ref, name) in visited:
            return
        visiting.add(ref)
        fields = []
        for field in objects[ref]["fields"]:
            if field.get("excluded"):
                continue
            key, shape = field["key"], field["shape"]
            if field.get("flatten"):
                embedded = lower(shape)
                if embedded == "BasicOption":
                    fields.append(Field("basic", embedded, flatten=True))
                else:
                    # A peer is both embedded in WireGuard and used in its peers list.
                    fields.extend(definitions[embedded])
                continue
            if protocol in SECONDARY and key == SECONDARY[protocol][0]:
                if shape["go_type"] != "map[string]any":
                    raise ValueError(f"Unexpected secondary decoder shape {shape}")
                ty = SECONDARY[protocol][1]
            else:
                ty = lower(shape)
                if key == "reserved":
                    if ty != "Vec<u8>":
                        raise ValueError(f"Unexpected reserved type {ty}")
                    ty = "WireGuardReserved"
            fields.append(Field(key, ty, field["required_when_object_decoded"], shape.get("pointer", False)))
        if protocol:
            fields.append(Field(shared["key"], option_name(objects[shared["object"]])))
        if len({field.ident for field in fields}) != len(fields):
            raise ValueError(f"Duplicate field in {name}")
        if definitions.setdefault(name, fields) != fields:
            raise ValueError(f"Diverging build or decoder contracts for {name}")
        visiting.remove(ref)
        visited.add((ref, name))

    visit(shared["object"], option_name(objects[shared["object"]]))
    for p in spec["protocols"]:
        proto = p["type"]
        for variant in p["build_variants"]:
            visit(variant["object"], pascal(proto) + "Node", proto)
        if "secondary_decoders" in p:
            for _, name, ref in branches(p):
                visit(ref, name)
    if missing := objects.keys() - {ref for ref, _ in visited}:
        raise ValueError(f"Unreachable objects {sorted(missing)}")
    return definitions


def struct_lines(name, fields):
    yield "#[derive(Clone, Default, PartialEq, Serialize)]"
    yield '#[serde(rename_all = "kebab-case")]'
    yield f"pub struct {name} {{"
    for field in fields:
        if field.flatten:
            yield "    /// Common dialing options serialized at the top level."
            yield "    #[serde(flatten)]"
            yield f"    pub {field.ident}: {field.ty},"
            continue
        if field.required:
            yield f"    /// Mihomo requires `{field.key}` when decoding this object."
        attrs = ['skip_serializing_if = "Option::is_none"']
        if field.key != field.ident.replace("_", "-"):
            attrs.append(f'rename = "{field.key}"')
        if field.ty == "f64":
            attrs.append('serialize_with = "crate::serialization::finite"')
        yield f'    #[serde({", ".join(attrs)})]'
        yield f"    pub {field.ident}: Option<{field.ty}>,"
    yield "}"
    yield ""


def generate(source):
    spec = json.loads(source)
    definitions = catalogue(spec)
    protocols = {p["type"]: p for p in spec["protocols"]}
    if (spec["core_version"], len(protocols), len(spec["objects"])) != ("v1.19.36", 29, 75):
        raise ValueError("Unexpected outbound snapshot")
    yield "// Generated by tools/generate.py. Edit the generator, then regenerate."
    yield f'// spec/outbound.json ({spec["core_version"]}) SHA-256 {hashlib.sha256(source.encode()).hexdigest()}'
    yield ""
    yield "use std::collections::BTreeMap;"
    yield ""
    yield "use serde::Serialize;"
    yield ""
    yield "/// A single outbound proxy, identified by its canonical mihomo type."
    yield "#[derive(Clone, PartialEq, Serialize)]"
    yield '#[serde(tag = "type")]'
    yield "pub enum OutboundNode {"
    for proto in protocols:
        yield f'    #[serde(rename = "{proto}")]'
        yield f"    {pascal(proto)}(Box<{pascal(proto)}Node>),"
    yield "}"
    yield ""
    yield "/// Reserved octets, either an array of numbers or a Base64 string."
    yield "#[derive(Clone, PartialEq, Eq, Serialize)]"
    yield "#[serde(untagged)]"
    yield "pub enum WireGuardReserved {"
    yield "    Bytes(Vec<u8>),"
    yield "    Base64(String),"
    yield "}"
    yield ""

    for proto, (_, enum, _) in SECONDARY.items():
        if proto == "ss":
            yield "/// Untagged plugin options. Use [`SsNode::with_plugin`] to set the matching selector."
        else:
            yield "/// Snell obfuscation options. Specialized variants include their own `mode`."
        yield "#[derive(Clone, PartialEq, Serialize)]"
        yield "#[serde(untagged)]" if proto == "ss" else '#[serde(tag = "mode")]'
        yield f"pub enum {enum} {{"
        # Snell's initial decode accepts an absent, empty, http or tls mode.
        # Only the three follow-up decoders supply a fixed mode.
        for label, name, _ in sorted(branches(protocols[proto]), key=lambda b: b[0] == "simple"):
            if proto == "snell":
                yield "    #[serde(untagged)]" if label == "simple" else f'    #[serde(rename = "{label}")]'
            yield f"    {pascal(label)}({name}),"
        yield "}"
        yield ""

    yield "impl SsPluginOptions {"
    yield "    /// The sibling `plugin` key selecting this decoder."
    yield "    #[must_use]"
    yield "    pub const fn plugin(&self) -> &'static str {"
    yield "        match self {"
    for label, _, _ in branches(protocols["ss"]):
        yield f'            Self::{pascal(label)}(_) => "{label}",'
    yield "        }"
    yield "    }"
    yield "}"
    yield ""
    for name, fields in sorted(definitions.items()):
        yield from struct_lines(name, fields)
    yield "redacted_debug!("
    for name in ["OutboundNode", "SsPluginOptions", "SnellObfsOptions", "WireGuardReserved", *sorted(definitions)]:
        yield f"    {name},"
    yield ");"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail if models.rs would change")
    args = parser.parse_args()
    source = (ROOT / "spec" / "outbound.json").read_text("utf-8")
    rust = "\n".join(generate(source)) + "\n"
    formatted = subprocess.run(["rustfmt", "--edition", "2024", "--emit", "stdout"], cwd=ROOT,
                               input=rust, text=True, encoding="utf-8", stdout=subprocess.PIPE,
                               check=True).stdout
    if args.check:
        if not OUTPUT.exists() or OUTPUT.read_text("utf-8") != formatted:
            parser.exit(1, "models.rs is stale. Run python tools/generate.py from crates/outbound.\n")
    else:
        OUTPUT.write_text(formatted, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
