use super::*;
use std::{
    os::windows::fs::OpenOptionsExt,
    path::PathBuf,
    time::{Duration, SystemTime},
};
use tempfile::TempDir;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

// Test only the reconciliation logic, inside a private temporary tree.
// Use Windows share denial to catch replacing a still-open destination.
struct TempTree(PathBuf);

impl Directory for TempTree {
    fn path(&self) -> &Path {
        &self.0
    }
    fn pin(path: &Path) -> mihomo_platform::Result<Self> {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(PlatformError::Denied("test directory"));
        }
        Ok(Self(path.into()))
    }
    fn open(&self, name: &str) -> mihomo_platform::Result<File> {
        let path = self.path().join(name);
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(PlatformError::Denied("test leaf"));
        }
        Ok(File::options().read(true).share_mode(0).open(path)?)
    }
}

struct Fixture {
    assets: TempTree,
    home: TempTree,
    root: TempDir,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let assets = TempTree(root.path().join("assets"));
        let home = TempTree(root.path().join("live"));
        fs::create_dir(&home.0)?;
        fs::create_dir(&assets.0)?;
        Ok(Self { assets, home, root })
    }
    fn sync(&self) {
        provision(&self.assets, &self.home, true, &[], None, true).unwrap();
    }
}

fn backdate(path: &Path) -> io::Result<SystemTime> {
    let file = File::options().write(true).open(path)?;
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(3600))?;
    file.metadata()?.modified()
}

#[test]
fn same_size_and_time_are_insufficient_but_unchanged_files_are_untouched() -> TestResult {
    let f = Fixture::new()?;
    let source = f.assets.0.join("geoip.dat");
    let target = f.home.0.join("geoip.dat");
    let manifest = f.home.0.join(MANIFEST);
    fs::write(&source, b"first")?;
    let original = backdate(&source)?;
    f.sync();
    let modified = backdate(&target)?;
    let saved = backdate(&manifest)?;
    f.sync();
    assert_eq!(target.metadata()?.modified()?, modified);
    assert_eq!(manifest.metadata()?.modified()?, saved);

    fs::write(&source, b"other")?;
    assert_eq!(backdate(&source)?, original);
    f.sync();
    assert_eq!(fs::read(&target)?, b"other");
    fs::write(&target, b"wrong")?;
    backdate(&target)?;
    f.sync();
    assert_eq!(fs::read(&target)?, b"other");
    fs::remove_file(&target)?;
    f.sync();
    assert_eq!(fs::read(&target)?, b"other");
    fs::remove_file(&source)?;
    f.sync();
    assert!(!target.exists());
    Ok(())
}

#[test]
fn nested_providers_and_catalog_reconcile_without_touching_runtime_state() -> TestResult {
    let f = Fixture::new()?;
    let source = f.assets.0.join("providers");
    let target = f.home.0.join("providers");
    let catalog: Entry = serde_json::from_value(serde_json::json!({
        "asset": {"mrs":{"key":"sample"}}, "version":"v1", "size_bytes":3,
        "sha256":"ab".repeat(32), "url":"https://example.org/rules"
    }))?;
    let stage = || {
        provision(
            &f.assets,
            &f.home,
            true,
            std::slice::from_ref(&catalog),
            None,
            true,
        )
    };
    fs::create_dir_all(source.join("nested"))?;
    fs::write(source.join("nested/rule"), b"one")?;
    fs::write(f.assets.0.join("mrs-sample.mrs"), b"mrs")?;
    stage().unwrap();
    let rule = target.join("nested/rule");
    let mrs = target.join("mrs-sample.mrs");
    let modified = backdate(&rule)?;
    let mrs_time = backdate(&mrs)?;
    stage().unwrap();
    assert_eq!(rule.metadata()?.modified()?, modified);
    assert_eq!(mrs.metadata()?.modified()?, mrs_time);
    fs::write(source.join("nested/rule"), b"two")?;
    fs::write(source.join("added"), b"new")?;
    fs::write(f.assets.0.join("Country.mmdb"), b"mmdb")?;
    for name in ["cache.db", "active.yaml", "rules/cache", "proxies/cache"] {
        fs::write(f.home.0.join(name), b"keep")?;
    }
    f.sync();
    assert_eq!(fs::read(&rule)?, b"two");
    assert_eq!(fs::read(target.join("added"))?, b"new");
    assert_eq!(fs::read(f.home.0.join("Country.mmdb"))?, b"mmdb");
    assert!(!mrs.exists());
    fs::remove_file(source.join("nested/rule"))?;
    fs::remove_dir(source.join("nested"))?;
    f.sync();
    assert!(!target.join("nested").exists());
    provision(&f.assets, &f.home, false, &[], None, true).unwrap();
    assert!(!target.join("added").exists());
    for name in ["cache.db", "active.yaml", "rules/cache", "proxies/cache"] {
        assert_eq!(fs::read(f.home.0.join(name))?, b"keep");
    }
    Ok(())
}

#[test]
fn provider_type_changes_prune_bottom_up_and_catalog_collisions_fail_closed() -> TestResult {
    let f = Fixture::new()?;
    let source = f.assets.0.join("providers");
    let target = f.home.0.join("providers");
    fs::create_dir(&source)?;
    let item = source.join("test");
    fs::write(&item, b"file")?;
    f.sync();
    fs::remove_file(&item)?;
    fs::create_dir(&item)?;
    fs::write(item.join("nested"), b"inner")?;
    f.sync();
    assert_eq!(fs::read(target.join("test/nested"))?, b"inner");
    fs::remove_file(item.join("nested"))?;
    fs::remove_dir(&item)?;
    fs::write(&item, b"new")?;
    f.sync();
    assert_eq!(fs::read(target.join("test"))?, b"new");

    let catalog = serde_json::from_value(serde_json::json!({
        "asset": {"mrs":{"key":"sample"}}, "version":"v1", "size_bytes":3,
        "sha256":"ab".repeat(32), "url":"https://example.org/rules"
    }))?;
    fs::write(source.join("MRS-SAMPLE.mrs"), b"conflict")?;
    assert_eq!(
        provision(&f.assets, &f.home, true, &[catalog], None, true),
        Err(IntegrityCheck)
    );
    assert!(!target.join("MRS-SAMPLE.mrs").exists());
    Ok(())
}

#[test]
fn corrupt_missing_and_forged_manifests_cannot_authorize_skips_or_deletions() -> TestResult {
    let f = Fixture::new()?;
    let manifest = f.home.0.join(MANIFEST);
    let target = f.home.0.join("geosite.dat");
    let unrelated = f.home.0.join("cache.db");
    fs::write(f.assets.0.join("geosite.dat"), b"good")?;
    fs::write(&unrelated, b"keep")?;
    f.sync();
    let valid = fs::read(&manifest)?;
    for corrupt in [
        None,
        Some(b"{".to_vec()),
        Some(vec![b' '; MAX_MANIFEST + 1]),
        Some(serde_json::to_vec(&serde_json::json!({
            "../cache.db": "ff".repeat(32), "cache.db": "ff".repeat(32),
            "geosite.dat": Sha256Digest(Sha256::digest(b"evil").into())
        }))?),
    ] {
        if let Some(bytes) = corrupt {
            fs::write(&manifest, bytes)?;
        } else {
            fs::remove_file(&manifest)?;
        }
        fs::write(&target, b"evil")?;
        fs::write(f.home.0.join("providers/obsolete"), b"stale")?;
        f.sync();
        assert_eq!(fs::read(&target)?, b"good");
        assert_eq!(fs::read(&unrelated)?, b"keep");
        assert_eq!(fs::read(&manifest)?, valid);
        assert!(!f.home.0.join("providers/obsolete").exists());
    }
    Ok(())
}

#[test]
fn preflight_is_independent_and_failed_copy_never_publishes_partial_bytes() -> TestResult {
    let f = Fixture::new()?;
    let source = f.assets.0.join("ASN.mmdb");
    fs::write(&source, b"live")?;
    f.sync();
    let home = TempTree(f.root.path().join("preflight"));
    fs::create_dir(&home.0)?;
    fs::write(&source, b"check")?;
    provision(&f.assets, &home, true, &[], None, false).unwrap();
    assert!(!home.0.join(MANIFEST).exists());
    assert_eq!(fs::read(home.0.join("ASN.mmdb"))?, b"check");
    let mut file = File::open(source)?;
    assert_eq!(
        copy(
            &mut file,
            Some(f.home.open("ASN.mmdb")?),
            &f.home,
            "ASN.mmdb",
            4,
            true
        ),
        Err(IntegrityCheck)
    );
    assert_eq!(fs::read(f.home.0.join("ASN.mmdb"))?, b"live");
    assert_eq!(fs::read_dir(&f.home.0)?.count(), 5);
    Ok(())
}

#[test]
fn pinned_country_is_required_even_with_a_cached_copy() -> TestResult {
    for live in [false, true] {
        let f = Fixture::new()?;
        let pin = Sha256Digest(Sha256::digest(b"country").into());
        let source = f.assets.0.join("Country.mmdb");
        let target = f.home.0.join("Country.mmdb");
        let stage = || provision(&f.assets, &f.home, false, &[], Some(pin), live);
        assert!(matches!(stage(), Err(IntegrityCheck)));
        fs::write(&source, b"country")?;
        stage().unwrap();
        assert_eq!(fs::read(&target)?, b"country");
        fs::write(&source, b"changed")?;
        assert!(matches!(stage(), Err(IntegrityCheck)));
        fs::remove_file(&source)?;
        assert!(matches!(stage(), Err(IntegrityCheck)));
        assert_eq!(fs::read(&target)?, b"country");
    }
    Ok(())
}

#[test]
fn absent_rule_seeds_leave_both_homes_alone() -> TestResult {
    for live in [false, true] {
        let f = Fixture::new()?;
        let rules = f.home.0.join("rules");
        fs::create_dir(&rules)?;
        fs::write(rules.join("gfw.mrs"), b"online")?;
        provision(&f.assets, &f.home, false, &[], None, live).unwrap();
        assert_eq!(fs::read(rules.join("gfw.mrs"))?, b"online");
        assert!(!f.assets.0.join("rules").exists());
    }
    Ok(())
}

#[test]
fn rule_seeds_fill_both_homes_without_mirroring_or_pruning() -> TestResult {
    let f = Fixture::new()?;
    let seeds = f.assets.0.join("rules");
    fs::create_dir(&seeds)?;
    let lock: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../installer/artifacts.lock.json"))?;
    let rules = lock["rules"].as_object().unwrap();
    assert_eq!(rules.len(), 11);
    for name in rules.keys() {
        fs::write(seeds.join(name), name)?;
    }

    let live = f.home.0.join("rules");
    let check = TempTree(f.root.path().join("check"));
    fs::create_dir(&check.0)?;
    let start = || provision(&f.assets, &f.home, false, &[], None, true);
    start().unwrap();
    let cached = live.join("gfw.mrs");
    for name in rules.keys() {
        assert_eq!(fs::read(live.join(name))?, name.as_bytes());
    }
    assert!(serde_json::from_slice::<Manifest>(&fs::read(f.home.0.join(MANIFEST))?)?.is_empty());
    fs::write(&cached, b"refreshed")?;
    let modified = backdate(&cached)?;
    provision(&f.assets, &check, false, &[], None, false).unwrap();
    for name in rules.keys() {
        assert_eq!(fs::read(check.0.join("rules").join(name))?, name.as_bytes());
    }
    assert!(!check.0.join(MANIFEST).exists());

    fs::write(seeds.join("gfw.mrs"), b"new release")?;
    fs::remove_file(seeds.join("google.mrs"))?;
    fs::remove_file(live.join("cn-networks.mrs"))?;
    start().unwrap();
    assert_eq!(fs::read(&cached)?, b"refreshed");
    assert_eq!(cached.metadata()?.modified()?, modified);
    assert_eq!(fs::read(live.join("google.mrs"))?, b"google.mrs");
    assert_eq!(fs::read(live.join("cn-networks.mrs"))?, b"cn-networks.mrs");
    fs::remove_file(&cached)?;
    start().unwrap();
    assert_eq!(fs::read(&cached)?, b"new release");
    Ok(())
}

#[test]
fn invalid_rule_seeds_and_unsafe_cached_leaves_fail_closed() -> TestResult {
    for live in [false, true] {
        let f = Fixture::new()?;
        let seeds = f.assets.0.join("rules");
        fs::create_dir(&seeds)?;
        let stage = || provision(&f.assets, &f.home, false, &[], None, live);
        for name in [
            "bad.txt",
            ".mrs",
            "bad name.mrs",
            "bad~1.mrs",
            "foo.bar.mrs",
        ] {
            let path = seeds.join(name);
            fs::write(&path, b"bad")?;
            assert_eq!(stage(), Err(IntegrityCheck));
            fs::remove_file(path)?;
        }
        let seed = seeds.join("gfw.mrs");
        fs::create_dir(&seed)?;
        assert_eq!(stage(), Err(IntegrityCheck));
        fs::remove_dir(&seed)?;
        File::create(&seed)?.set_len(RULE_LIMIT + 1)?;
        let cached = f.home.0.join("rules/gfw.mrs");
        assert_eq!(stage(), Err(IntegrityCheck));
        assert!(!cached.exists());
        fs::write(&cached, b"online")?;
        assert_eq!(stage(), Err(IntegrityCheck));
        assert_eq!(fs::read(&cached)?, b"online");
        fs::write(&seed, b"seed")?;
        fs::remove_file(&cached)?;
        fs::create_dir(&cached)?;
        assert_eq!(stage(), Err(IntegrityCheck));
        assert!(cached.is_dir());
    }
    assert!(!valid_rule_name("COM1.mrs"));
    Ok(())
}

#[test]
fn a_concurrent_cache_publication_cannot_be_replaced() -> TestResult {
    let f = Fixture::new()?;
    let dest = subdir(&f.home, "rules").unwrap();
    let name = "gfw.mrs";
    fs::write(f.assets.0.join(name), b"seed")?;
    let mut seed = f.assets.open(name)?;
    assert!(optional(dest.open(name), "check").unwrap().is_none());
    fs::write(dest.0.join(name), b"winner")?;
    assert_eq!(
        copy(&mut seed, None, &dest, name, RULE_LIMIT, false),
        Err(Spawn)
    );
    assert_eq!(fs::read(dest.0.join(name))?, b"winner");
    assert_eq!(fs::read_dir(dest.path())?.count(), 1);
    Ok(())
}
