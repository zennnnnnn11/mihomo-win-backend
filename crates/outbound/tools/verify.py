"""Verify a clean extraction and Rust wire fixtures against both Go build profiles.

Run python -B tools/verify.py --repo <mihomo> from crates/outbound.
Both toolchains must already have their dependencies cached.
"""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

import generate


TOOLS = Path(__file__).resolve().parent
SPEC = TOOLS.parent / "spec" / "outbound.json"
PROFILES = (
    "with_gvisor",
    "with_gvisor no_naive no_tailscale no_zerotier no_easytier",
)


def fixture_value(ty):
    """Nonzero leaf witnesses matching the independent reflection probe."""
    if ty.startswith("Vec<"):
        return f"vec![{fixture_value(ty[4:-1])}]"
    if ty.startswith("BTreeMap<"):
        value = fixture_value(ty.removeprefix("BTreeMap<String, ")[:-1])
        return f'BTreeMap::from([("样本🚀".into(), {value})])'
    return {
        "String": '"样本🚀".into()', "bool": "true", "f64": "0.375",
        "i32": "-12", "i64": "-12", "u16": "17", "u32": "17", "u64": "17",
        "WireGuardReserved": "WireGuardReserved::Bytes(vec![17])",
    }.get(ty, f"{ty}::sample()")


def rust_fixtures(spec):
    yield "use mihomo_outbound::*;"
    yield "use std::collections::BTreeMap;"
    yield "trait Sample { fn sample() -> Self; }"
    for name, fields in generate.catalogue(spec).items():
        yield f"impl Sample for {name} {{ fn sample() -> Self {{ Self {{"
        for f in fields:
            if f.ty in ("SsPluginOptions", "SnellObfsOptions"):
                value = "None"  # Filled separately for every selector below.
            elif f.flatten:
                value = fixture_value(f.ty)
            elif f.key == "ip-version":
                value = 'Some("ipv6-prefer".into())'
            else:
                value = f"Some({fixture_value(f.ty)})"
            yield f"{f.ident}: {value},"
        yield "} } }"
    yield "fn main() -> Result<(), Box<dyn std::error::Error>> {"
    yield "let nodes = ["
    for protocol in spec["protocols"]:
        proto = protocol["type"]
        variant = generate.pascal(proto)
        if proto in generate.SECONDARY:
            for label, name, _ in generate.branches(protocol):
                case = generate.pascal(label)
                if proto == "ss":
                    expr = f"SsNode::sample().with_plugin(SsPluginOptions::{case}({name}::sample()))"
                else:
                    opt = f"SnellObfsOptions::{case}({name}::sample())"
                    expr = f"SnellNode {{ obfs_opts: Some({opt}), ..SnellNode::sample() }}"
                yield f"OutboundNode::{variant}(Box::new({expr})),"
        else:
            yield f"OutboundNode::{variant}(Box::new({variant}Node::sample())),"
    yield "];"
    yield 'std::fs::write("nodes.json", to_proxies_json(&nodes)?)?;'
    yield 'std::fs::write("nodes.yaml", to_proxies_yaml(&nodes)?)?;'
    yield "Ok(()) }"


def render(spec, stage):
    # Keep the standalone fixture binary, lockfile and output in the temporary directory.
    crate = TOOLS.parent.as_posix()
    shutil.copyfile(TOOLS.parents[2] / "Cargo.lock", stage / "Cargo.lock")
    (stage / "Cargo.toml").write_text(
        '[package]\nname = "outbound-probe"\nversion = "0.0.0"\nedition = "2024"\n'
        f'[dependencies]\nmihomo-outbound = {{ path = {json.dumps(crate, ensure_ascii=False)} }}\n',
        "utf-8")
    (stage / "src").mkdir()
    (stage / "src/main.rs").write_text("\n".join(rust_fixtures(spec)), "utf-8")
    subprocess.run(["cargo", "run", "--offline", "--quiet", "--target-dir", stage / "target"],
                   cwd=stage, check=True)


def verify(repo, stage):
    env = dict(os.environ, GOWORK="off", GOTOOLCHAIN="local", GOPROXY="off",
               CGO_ENABLED="0", GOFLAGS="-mod=readonly -buildvcs=false", OUTBOUND_SPEC=str(SPEC),
               OUTBOUND_FIXTURES=str(stage))
    env.setdefault("GOCACHE", str(Path(tempfile.gettempdir()) / "om1-go-build"))
    for name in ("go.mod", "go.sum"):
        shutil.copyfile(repo / name, stage / name)

    def go(*args):
        result = subprocess.run(["go", *args], env=env, cwd=stage, text=True,
                                stdout=subprocess.PIPE, encoding="utf-8")
        if result.returncode:
            raise SystemExit(result.stdout or "Go command failed")
        return result.stdout

    go("run", TOOLS / "extract.go", "-repo", repo, "-out", stage)
    if SPEC.read_text("utf-8") != (stage / SPEC.name).read_text("utf-8"):
        raise SystemExit("outbound.json differs from the pinned Go source")
    spec = json.loads(SPEC.read_text("utf-8"))
    render(spec, stage)
    objects = spec["objects"]
    covered = set()
    template = (TOOLS / "probe" / "contract_test.go").read_text("utf-8")
    virtual = repo / "adapter" / "outbound" / "zz_om1_contract_test.go"
    for tags in PROFILES:
        flags = ["-modfile", stage / "go.mod", "-tags", tags]
        active = go("-C", repo, "list", *flags, "-f", "{{range .GoFiles}}{{println .}}{{end}}",
                    "./adapter/outbound").split()
        registry = {key: obj["go_name"] for key, obj in objects.items()
                    if Path(obj["source"]["file"]).name in active}
        for protocol in spec["protocols"]:
            if sum(v["object"] in registry for v in protocol["build_variants"]) != 1:
                raise SystemExit(f"Ambiguous or missing variant for {protocol['type']} in {tags}")
            for branch in protocol.get("secondary_decoders", []):
                if branch["object"] not in registry:
                    raise SystemExit(f"Missing decoder {branch['object']} in {tags}")
        if spec["shared_secondary_decoder"]["object"] not in registry:
            raise SystemExit("Missing shared decoder")
        probe = stage / virtual.name
        entries = "".join(f'{json.dumps(key)}: reflect.TypeOf({name}{{}}),\n'
                          for key, name in registry.items())
        probe.write_text(template + "\nvar registry = map[string]reflect.Type{\n" + entries + "}\n", "utf-8")
        overlay = stage / "overlay.json"
        overlay.write_text(json.dumps({"Replace": {str(virtual): str(probe)}}), "utf-8")
        output = go("-C", repo, "test", *flags, "-overlay", overlay, "-count=1",
                    "-v", "-run", "^TestOutbound(Contract|Documents)$", "./adapter/outbound")
        passed = output.count("--- PASS: TestOutboundContract/")
        if passed != len(registry):
            raise SystemExit(f"Only {passed}/{len(registry)} object probes passed")
        fixtures = output.count("--- PASS: TestOutboundDocuments/")
        if fixtures != 76:
            raise SystemExit(f"Only {fixtures}/76 wire fixtures passed")
        print(f"{tags}: {len(spec['protocols'])} protocols, {passed} objects, {fixtures} wire checks passed")
        covered.update(registry)

    if missing := objects.keys() - covered:
        raise SystemExit(f"Unverified objects: {sorted(missing)}")
    print(f"Verified {len(covered)} unique decoder objects in {spec['core_version']}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="outbound-probe-") as temp:
        verify(args.repo.resolve(), Path(temp))
