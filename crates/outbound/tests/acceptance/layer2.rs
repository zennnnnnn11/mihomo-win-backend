//! Build the entire Layer 2 input matrix on every platform. The only test
//! that can run the kernel is ignored and requires explicit guest opt-in.

use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use mihomo_outbound::{OutboundNode, parse_subscription, to_proxies_json, to_proxies_yaml};

use super::{TestResult, edges, fixtures, simple_modes, snapshots, subscriptions};
use crate::{Expected, LINKS};

fn cases(mut visit: impl FnMut(&str, &[OutboundNode], Expected) -> TestResult) -> TestResult {
    let mut batch = Vec::new();
    for &(id, make) in fixtures::EXAMPLES {
        let (nodes, _) = make();
        visit(id, &nodes, Expected::Accept)?;
        batch.extend(nodes);
    }
    for &(id, make) in fixtures::ADDITIONAL {
        visit(id, &make().0, Expected::Accept)?;
    }
    visit("snell-simple", &simple_modes(), Expected::Accept)?;
    visit("explicit-and-unicode", &snapshots()?, Expected::Accept)?;
    // Each endpoint gets a separate configuration. Equal names in a
    // subscription must not invalidate otherwise independent fixtures.
    let mut links = |id: &str, text: &str, outcome| {
        let nodes = parse_subscription(text);
        assert!(!nodes.is_empty(), "{id}");
        for (i, node) in nodes.iter().enumerate() {
            visit(&format!("{id}/{i}"), std::slice::from_ref(node), outcome)?;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    for &(id, text, outcome) in LINKS {
        links(id, text, outcome)?;
    }
    for (i, (text, _)) in subscriptions::aliases().iter().enumerate() {
        links(&format!("priority/{i}"), text, Expected::Accept)?;
    }
    for (i, text) in subscriptions::subscriptions().iter().enumerate() {
        links(&format!("subscription/{i}"), text, Expected::Accept)?;
    }
    visit(
        "name-duplicates",
        &parse_subscription(edges::DUPLICATES),
        Expected::Reject,
    )?;
    visit(
        "name-reserved",
        &parse_subscription(edges::RESERVED),
        Expected::Reject,
    )?;
    visit("all-protocols", &batch, Expected::Accept)?;
    visit("empty", &[], Expected::Accept)
}

fn documents(mut visit: impl FnMut(&str, &str, &str, Expected) -> TestResult) -> TestResult {
    cases(|id, nodes, outcome| {
        visit(id, "json", &to_proxies_json(nodes)?, outcome)?;
        visit(id, "yaml", &to_proxies_yaml(nodes)?, outcome)
    })
}

#[test]
fn kernel_input_inventory() -> TestResult {
    let mut inputs = BTreeSet::new();
    let mut negatives = BTreeSet::new();
    documents(|id, format, data, expected| {
        let proxies = match format {
            "json" => data
                .strip_prefix(r#"{"proxies":"#)
                .and_then(|s| s.strip_suffix('}')),
            "yaml" => data
                .strip_prefix("proxies: ")
                .and_then(|s| s.strip_suffix('\n')),
            _ => None,
        }
        .ok_or("incorrect proxy document envelope")?;
        let entries: Vec<&serde_json::value::RawValue> = serde_json::from_str(proxies)?;
        assert_eq!(entries.is_empty(), id == "empty");
        for entry in entries {
            super::inventory::verify(entry.get())?;
        }
        assert!(inputs.insert(format!("{id}.{format}")));
        if expected == Expected::Reject {
            negatives.insert(id.to_owned());
        }
        Ok(())
    })?;
    assert_eq!(LINKS.len(), 54);
    assert_eq!(
        negatives,
        BTreeSet::from(
            [
                "hy1_missing_bandwidth/0",
                "unsupported_only/0",
                "incomplete_mieru/0",
                "incomplete_mieru/1",
                "vless_xhttp_conflict/0",
                "name-duplicates",
                "name-reserved"
            ]
            .map(str::to_owned)
        )
    );
    assert_eq!(inputs.len(), 396);
    Ok(())
}

fn validate(
    binary: &Path,
    home: &Path,
    format: &str,
    data: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    let path = home.join(format!("proxies.{format}"));
    fs::write(&path, data)?;
    let mut child = Command::new(binary)
        .current_dir(home)
        .arg("-t")
        .arg("-d")
        .arg(home)
        .arg("-f")
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        if start.elapsed() > Duration::from_secs(30) {
            child.kill()?;
            child.wait()?;
            return Err("kernel validation timed out".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "Hyper-V guest only, requires MIHOMO_VM_OS_TESTS=1 and MIHOMO_VM_BINARY"]
fn guest_kernel_version_profile_and_configs() -> TestResult {
    if env::var("MIHOMO_VM_OS_TESTS").as_deref() != Ok("1") {
        return Err("VM tests require explicit guest opt-in".into());
    }
    let binary = PathBuf::from(env::var_os("MIHOMO_VM_BINARY").ok_or("missing guest binary path")?);
    if !binary.is_absolute() || !binary.is_file() {
        return Err("expected absolute path to guest kernel".into());
    }
    let version = Command::new(&binary).arg("-v").output()?;
    let banner = String::from_utf8(version.stdout)?;
    assert!(
        version.status.success()
            && banner.contains("Mihomo Meta v1.19.36 ")
            && banner.contains("with_gvisor")
    );
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let root = env::temp_dir().join(format!("outbound-{stamp}"));
    fs::create_dir(&root)?;
    let mut index = 0;
    let mut mismatches = Vec::new();
    let result = documents(|id, format, data, expected| {
        index += 1;
        let home = root.join(index.to_string());
        fs::create_dir(&home)?;
        let accepted =
            validate(&binary, &home, format, data).map_err(|e| format!("{id}.{format} - {e}"))?;
        if accepted != (expected == Expected::Accept) {
            mismatches.push(format!("{id}.{format}"));
        }
        Ok(())
    });
    fs::remove_dir_all(&root)?;
    result?;
    assert!(
        mismatches.is_empty(),
        "Unexpected kernel results for {mismatches:?}"
    );
    Ok(())
}
