use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use mihomo_contract::controller::valid_probe_url;
use mihomo_platform::{paths::ProtectedDirectory, pipe};
use mihomo_updater::{Asset, Origins, Sha256Digest, Source, UpdateManifest, byte_limit};
use serde::Deserialize;

use crate::{Result, ServiceError::Policy, diagnostics::failure};

const PIN_FILE: &str = "core-pin.json";

#[derive(Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SessionMode {
    #[default]
    InteractiveConsole,
    ExactSession(u32),
}

impl SessionMode {
    pub(crate) fn resolve(self) -> pipe::SessionPolicy {
        match self {
            Self::InteractiveConsole => pipe::SessionPolicy::Interactive,
            Self::ExactSession(id) => pipe::SessionPolicy::Exact(id),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DelayProbe {
    pub url: String,
    pub timeout_ms: u16,
    pub expected_status: u16,
}

impl Default for DelayProbe {
    fn default() -> Self {
        Self {
            url: "https://www.gstatic.com/generate_204".into(),
            timeout_ms: 5000,
            expected_status: 204,
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Entry {
    Local(UpdateManifest),
    Remote { asset: Asset, manifest: Source },
}

impl Entry {
    pub(crate) fn asset(&self) -> &Asset {
        match self {
            Self::Local(m) => &m.asset,
            Self::Remote { asset, .. } => asset,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct UpdatePolicy {
    pub allowed_origins: Origins,
    pub catalog: Vec<Entry>,
}

fn service_name() -> String {
    "MihomoWinService".into()
}
fn pipe_name() -> String {
    pipe::SERVICE_PIPE.into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PolicyFile {
    #[serde(default = "service_name")]
    pub service_name: String,
    #[serde(default = "pipe_name")]
    pub pipe_name: String,
    pub owner_sid: String,
    pub install_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub inbox_dir: PathBuf,
    pub assets_dir: PathBuf,
    pub pinned_core_sha256: Sha256Digest,
    #[serde(default)]
    pub pinned_country_sha256: Option<Sha256Digest>,
    #[serde(default)]
    pub session_mode: SessionMode,
    #[serde(default)]
    pub delay_probe: DelayProbe,
    #[serde(default)]
    pub allow_file_providers: bool,
    #[serde(default)]
    pub allow_firewall: bool,
    #[serde(default)]
    pub allow_uwp_loopback: bool,
    #[serde(default)]
    pub update_policy: UpdatePolicy,
}

pub(crate) fn filename(asset: &Asset) -> String {
    match asset {
        Asset::Core => "mihomo.exe".into(),
        Asset::GeoIp => "geoip.dat".into(),
        Asset::GeoSite => "geosite.dat".into(),
        Asset::CountryMmdb => "Country.mmdb".into(),
        Asset::AsnMmdb => "ASN.mmdb".into(),
        Asset::Mrs { key } => format!("mrs-{}.mrs", key.as_ref()),
    }
}

fn bounded(file: File, limit: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(Policy);
    }
    Ok(data)
}

impl PolicyFile {
    pub(crate) fn capabilities(&self) -> mihomo_contract::ipc::Capabilities {
        mihomo_contract::ipc::Capabilities {
            assets: self
                .update_policy
                .catalog
                .iter()
                .map(|entry| entry.asset().clone())
                .collect(),
            allow_firewall: self.allow_firewall,
            allow_uwp_loopback: self.allow_uwp_loopback,
        }
    }

    fn parse(data: &[u8]) -> Result<Self> {
        let p: Self = serde_json::from_slice(data).map_err(failure("decode policy", Policy))?;
        pipe::service_sddl(&p.owner_sid)?;
        let delay = &p.delay_probe;
        if !valid_probe_url(&delay.url)
            || !matches!(delay.expected_status, 100..=599)
            || delay.timeout_ms == 0
            || i16::try_from(delay.timeout_ms).is_err()
            || p.service_name.is_empty()
            || p.service_name.contains(['\0', '/', '\\'])
            || matches!(p.session_mode, SessionMode::ExactSession(u32::MAX))
            || [&p.install_dir, &p.runtime_dir, &p.assets_dir, &p.inbox_dir]
                .iter()
                .any(|path| !path.is_absolute())
        {
            return Err(Policy);
        }
        let mut names = HashSet::new();
        for entry in &p.update_policy.catalog {
            let (url, size, cap) = match entry {
                Entry::Local(m) => (&m.url, m.size_bytes.get(), byte_limit(&m.asset)),
                Entry::Remote { manifest, .. } => (&manifest.url, manifest.size_bytes.get(), 65536),
            };
            if size > cap
                || (p.pinned_country_sha256.is_some() && *entry.asset() == Asset::CountryMmdb)
                || !p.update_policy.allowed_origins.allows(url)
                || !names.insert(filename(entry.asset()).to_ascii_lowercase())
            {
                return Err(Policy);
            }
        }
        Ok(p)
    }
}

/// Hold the directory chains for the lifetime of the service. The inbox has
/// a different ACL and is pinned separately on every open.
pub(crate) struct Context {
    pub policy: PolicyFile,
    pub install: ProtectedDirectory,
    pub runtime: ProtectedDirectory,
    pub assets: ProtectedDirectory,
    private: ProtectedDirectory,
}

impl Context {
    pub(crate) fn staging_home(&self, home: &ProtectedDirectory) -> bool {
        !self.assets.contains(home)
            && !home.contains(&self.assets)
            && !home.contains(&self.install)
            && !home.contains(&self.private)
    }

    pub(crate) fn lease_runtime(&self) -> Result<File> {
        const LEASE: &str = "supervisor.lock";
        match File::create_new(self.runtime.path().join(LEASE)) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let guard = self.runtime.open_file(LEASE)?;
        guard
            .try_lock()
            .map_err(failure("acquire runtime lease", Policy))?;
        Ok(guard)
    }

    pub(crate) fn load(path: &Path) -> Result<Self> {
        let private = ProtectedDirectory::pin(path.parent().ok_or(Policy)?)?;
        let leaf = path.file_name().and_then(|s| s.to_str()).ok_or(Policy)?;
        if leaf.eq_ignore_ascii_case(PIN_FILE) {
            return Err(Policy);
        }
        let mut policy = PolicyFile::parse(&bounded(private.open_file(leaf)?, 1 << 20)?)?;
        match private.open_file(PIN_FILE) {
            Ok(file) => {
                policy.pinned_core_sha256 = serde_json::from_slice(&bounded(file, 256)?)
                    .map_err(failure("decode binary pin", Policy))?;
            }
            Err(mihomo_platform::Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(Self {
            install: ProtectedDirectory::pin(&policy.install_dir)?,
            runtime: ProtectedDirectory::pin(&policy.runtime_dir)?,
            assets: ProtectedDirectory::pin(&policy.assets_dir)?,
            private,
            policy,
        })
    }

    pub(crate) fn save_pin(&self, digest: Sha256Digest) -> io::Result<()> {
        mihomo_config::write_atomic(
            &self.private.path().join(PIN_FILE),
            &serde_json::to_vec(&digest)?,
        )
    }

    pub(crate) fn target(&self, asset: &Asset) -> PathBuf {
        let dir = if *asset == Asset::Core {
            &self.install
        } else {
            &self.assets
        };
        dir.path().join(filename(asset))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_exact_session_and_rejections() {
        let mut value = json!({
            "owner_sid":"S-1-5-21-1-2-3-1001", "install_dir":r"C:\install",
            "runtime_dir":r"C:\runtime","inbox_dir":r"C:\inbox","assets_dir":r"C:\assets",
            "pinned_core_sha256":"01".repeat(32)
        });
        let parse =
            |value: &serde_json::Value| PolicyFile::parse(&serde_json::to_vec(value).unwrap());
        let p = parse(&value).unwrap();
        assert_eq!(p.pipe_name, pipe::SERVICE_PIPE);
        assert_eq!(p.service_name, "MihomoWinService");
        assert!(!p.allow_file_providers);
        assert_eq!(p.pinned_country_sha256, None);
        assert_eq!(
            p.capabilities(),
            mihomo_contract::ipc::Capabilities::default()
        );
        value["pinned_country_sha256"] = json!("bogus");
        assert!(parse(&value).is_err());
        value["pinned_country_sha256"] = json!("02".repeat(32));
        assert_eq!(
            parse(&value).unwrap().pinned_country_sha256,
            Some(Sha256Digest([2; 32]))
        );
        assert!(matches!(p.session_mode, SessionMode::InteractiveConsole));
        value["session_mode"] = json!("interactive_console");
        assert_eq!(
            parse(&value).map(|p| p.session_mode.resolve()).ok(),
            Some(pipe::SessionPolicy::Interactive)
        );
        value["session_mode"] = json!({"exact_session":0});
        assert_eq!(
            parse(&value).unwrap().session_mode.resolve(),
            pipe::SessionPolicy::Exact(0)
        );
        value["delay_probe"] =
            json!({"url":"https://example.org","timeout_ms":32768,"expected_status":204});
        assert!(parse(&value).is_err());
        value["delay_probe"]["timeout_ms"] = json!(32767);
        assert!(parse(&value).is_ok());
        for url in [
            "https://@example.org",
            "https://example.org/\n",
            "ftp://example.org",
        ] {
            value["delay_probe"]["url"] = json!(url);
            assert!(parse(&value).is_err());
        }
        value["delay_probe"]["url"] = json!("https://example.org");
        value["delay_probe"]["timeout_ms"] = json!(3000);
        value["update_policy"] = json!({"catalog":[{"asset":"core","version":"v2","size_bytes":42,"sha256":"ab".repeat(32),"url":"https://unknown.test/a"}]});
        assert!(parse(&value).is_err());
        value["update_policy"]["allowed_origins"] = json!(["https://unknown.test"]);
        value["allow_firewall"] = json!(true);
        let caps = parse(&value).unwrap().capabilities();
        assert_eq!(caps.assets, [Asset::Core]);
        assert!(caps.allow_firewall && !caps.allow_uwp_loopback);
        assert!(
            !serde_json::to_string(&caps)
                .unwrap()
                .contains("unknown.test")
        );
        value["update_policy"]["catalog"][0]["asset"] = json!(Asset::CountryMmdb);
        assert!(parse(&value).is_err());
        value["pinned_country_sha256"] = json!(null);
        assert!(parse(&value).is_ok());
    }
}
