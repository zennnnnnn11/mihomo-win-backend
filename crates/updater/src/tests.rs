use futures_util::{StreamExt, stream};
use sha2::{Digest, Sha256};
use std::{io::Cursor, num::NonZeroU64};
use url::Url;
use zip::{ZipWriter, write::SimpleFileOptions};

use super::*;

fn hash(data: &[u8]) -> Sha256Digest {
    Sha256Digest(Sha256::digest(data).into())
}

fn manifest(data: &[u8]) -> UpdateManifest {
    UpdateManifest {
        asset: Asset::Core,
        version: "v2".into(),
        url: "https://github.com/org/pkg/mihomo.exe".parse().unwrap(),
        size_bytes: NonZeroU64::new(data.len() as u64).unwrap(),
        sha256: hash(data),
    }
}

struct Mock<'a>(&'a [u8]);

#[allow(clippy::unused_async_trait_impl, reason = "synchronous test double")]
impl Fetcher for Mock<'_> {
    async fn get(&self, url: &Url) -> Result<Fetch> {
        assert_eq!(url.host_str(), Some("github.com"));
        if url.path() == "/redirect" {
            return Ok(Fetch::Redirect("https://evil.test/".parse().unwrap()));
        }
        let chunks = self.0.chunks(7).map(|b| Ok(b.to_vec())).collect::<Vec<_>>();
        Ok(Fetch::Body {
            length: None,
            chunks: stream::iter(chunks).boxed(),
        })
    }
}

async fn stage(bytes: &[u8], m: &UpdateManifest, target: &Path) -> Result<StagedUpdate> {
    StagedUpdate::prepare(
        &Mock(bytes),
        &Origins::default(),
        m,
        target.into(),
        watch::channel(None).0,
    )
    .await
}

#[tokio::test]
async fn reject_origins_credentials_and_unapproved_redirect_before_fetch() {
    let dir = tempfile::tempdir().unwrap();
    for src in [
        "http://github.com/file",
        "https://user:pass@github.com/file",
        "https://github.com.evil.test",
        "https://github.com:444",
        "https://github.com/redirect",
    ] {
        let mut m = manifest(b"x");
        m.url = src.parse().unwrap();
        assert!(matches!(
            stage(b"x", &m, &dir.path().join("test")).await,
            Err(Failure::SourceRejected)
        ));
    }
    assert!(Origins::try_from(vec!["https://github.com/path".parse().unwrap()]).is_err());
}

#[tokio::test]
async fn enforce_caps_short_long_and_digest_before_install() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("test");
    let mut m = manifest(b"old");
    for data in [b"x".as_slice(), b"multiple chunks"] {
        assert!(matches!(
            stage(data, &m, &target).await,
            Err(Failure::SizeMismatch)
        ));
    }
    assert!(matches!(
        stage(b"new", &m, &target).await,
        Err(Failure::DigestMismatch)
    ));
    for asset in [
        Asset::Core,
        Asset::GeoIp,
        Asset::GeoSite,
        Asset::CountryMmdb,
        Asset::AsnMmdb,
        Asset::Mrs {
            key: "key".parse().unwrap(),
        },
    ] {
        m.asset = asset;
        m.size_bytes = NonZeroU64::new(byte_limit(&m.asset) + 1).unwrap();
        assert!(matches!(
            stage(b"", &m, &target).await,
            Err(Failure::SizeMismatch)
        ));
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

fn zip(name: &str) -> Vec<u8> {
    let mut z = ZipWriter::new(Cursor::new(Vec::new()));
    z.start_file(name, SimpleFileOptions::default()).unwrap();
    z.write_all(b"new").unwrap();
    z.finish().unwrap().into_inner()
}

#[tokio::test]
async fn rejects_zip_slip_unexpected_member_and_bomb() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("test");
    for name in [
        "../mihomo.exe",
        r"..\mihomo.exe",
        "else.exe",
        "nested/mihomo.exe",
    ] {
        let data = zip(name);
        let mut m = manifest(&data);
        m.url.set_path("release.zip");
        assert!(matches!(
            stage(&data, &m, &target).await,
            Err(Failure::SourceRejected)
        ));
    }
    let mut data = zip("mihomo.exe");
    // A malicious local header can disagree with a harmless directory entry.
    data[30..40].copy_from_slice(b"../bad.exe");
    let mut mismatch = manifest(&data);
    mismatch.url.set_path("release.zip");
    assert!(matches!(
        stage(&data, &mismatch, &target).await,
        Err(Failure::SourceRejected)
    ));
    let mut data = zip("mihomo.exe");
    let header = data.windows(4).position(|s| s == b"PK\x01\x02").unwrap();
    data[header + 24..header + 28].copy_from_slice(&u32::MAX.saturating_sub(1).to_le_bytes());
    let mut m = manifest(&data);
    m.url.set_path("release.zip");
    assert!(matches!(
        stage(&data, &m, &target).await,
        Err(Failure::SizeMismatch)
    ));
}

struct Core {
    target: PathBuf,
    pin: Sha256Digest,
    fails: u8,
    fail_pin: bool,
    calls: Vec<&'static str>,
}

#[allow(clippy::unused_async_trait_impl, reason = "synchronous test double")]
impl InstallHooks for Core {
    async fn stop_and_wait(&mut self) -> io::Result<()> {
        self.calls.push("stop");
        Ok(())
    }
    async fn start_and_check(&mut self) -> io::Result<()> {
        self.calls.push("start");
        assert_eq!(hash(&fs::read(&self.target)?), self.pin);
        if self.fails > 0 {
            self.fails -= 1;
            return Err(io::Error::other("unhealthy"));
        }
        Ok(())
    }
    fn current_pin(&self) -> Sha256Digest {
        self.pin
    }
    fn set_pin(&mut self, digest: Sha256Digest) -> io::Result<()> {
        self.calls.push("pin");
        if std::mem::take(&mut self.fail_pin) {
            return Err(io::Error::other("pin persistence failed"));
        }
        self.pin = digest;
        fs::write(self.target.with_extension("pin"), digest.0)
    }
}

#[tokio::test]
async fn zip_success_and_failed_health_restore_executable_and_pin() {
    for fails in 0..=2 {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("mihomo.exe");
        let mut core = Core {
            target: target.clone(),
            pin: hash(b"old"),
            fails,
            fail_pin: false,
            calls: vec![],
        };
        fs::write(&target, b"old").unwrap();
        let data = zip("mihomo.exe");
        let mut m = manifest(&data);
        m.url.set_path("release.zip");
        let update = stage(&data, &m, &target).await.unwrap();
        let rx = update.report.tx.subscribe();
        assert_eq!(fs::read(&target).unwrap(), b"old");
        let result = update.install(&mut core).await;
        let expected = match fails {
            0 => Ok(()),
            1 => Err(Failure::HealthCheck),
            _ => Err(Failure::Rollback),
        };
        assert_eq!(result, expected);
        assert_eq!(
            rx.borrow().as_ref().unwrap().stage,
            expected.map_or_else(|reason| Stage::Failed { reason }, |()| Stage::Complete)
        );
        assert_eq!(
            core.calls,
            ["stop", "pin", "start"].repeat(if fails == 0 { 1 } else { 2 })
        );
        let bytes = if fails == 0 { b"new" } else { b"old" };
        assert_eq!(fs::read(&target).unwrap(), bytes);
        assert_eq!(
            fs::read(target.with_extension("pin")).unwrap(),
            hash(bytes).0
        );
    }
}

#[tokio::test]
async fn failed_pin_commit_restores_the_known_good_file_before_restart() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("mihomo.exe");
    fs::write(&target, b"old").unwrap();
    let mut core = Core {
        target: target.clone(),
        pin: hash(b"old"),
        fails: 0,
        fail_pin: true,
        calls: vec![],
    };
    let update = stage(b"new", &manifest(b"new"), &target).await.unwrap();
    assert_eq!(update.install(&mut core).await, Err(Failure::Install));
    assert_eq!(core.calls, ["stop", "pin", "stop", "pin", "start"]);
    assert_eq!(fs::read(target).unwrap(), b"old");
    assert_eq!(core.pin, hash(b"old"));
}

#[tokio::test]
async fn remote_manifest_requires_its_own_digest() {
    let expected = manifest(b"verified");
    let data = serde_json::to_vec(&expected).unwrap();
    let mut source = Source {
        url: "https://github.com/manifest.json".parse().unwrap(),
        size_bytes: NonZeroU64::new(data.len() as u64).unwrap(),
        sha256: hash(&data),
    };
    let origins = Origins::default();
    assert_eq!(
        source.manifest(&Mock(&data), &origins).await.unwrap(),
        expected
    );
    source.sha256 = hash(b"bad");
    assert_eq!(
        source.manifest(&Mock(&data), &origins).await,
        Err(Failure::DigestMismatch)
    );
}

#[tokio::test]
async fn data_assets_do_not_affect_the_executable_pin() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("Country.mmdb");
    let exe = dir.path().join("mihomo.exe");
    fs::write(&exe, b"exe").unwrap();
    let mut core = Core {
        target: exe,
        pin: hash(b"exe"),
        fails: 1,
        fail_pin: false,
        calls: vec![],
    };
    let mut data = manifest(b"database");
    data.asset = Asset::CountryMmdb;
    let update = stage(b"database", &data, &target).await.unwrap();
    assert_eq!(update.install(&mut core).await, Err(Failure::HealthCheck));
    assert!(!target.exists());
    let update = stage(b"database", &data, &target).await.unwrap();
    update.install(&mut core).await.unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"database");
    assert_eq!(core.calls, ["stop", "start"].repeat(3));
}
