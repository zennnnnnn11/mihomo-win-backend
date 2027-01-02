//! The index is the commit point. Content-addressed immutable files make a failed
//! index replacement harmless, even when replacing an existing profile.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use mihomo_contract::update::Sha256Digest;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    ConfigError, ConfigName, MAX_CONFIG_BYTES, Overrides, ProfileMetadata, ProfileMode, Result,
    RuntimeSettings, compile_profile_layered, yaml,
};

type Index = BTreeMap<String, StoredProfile>;

/// A cache key and optimistic edit token. Neither digest contains YAML.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProfileRevision {
    pub metadata: ProfileMetadata,
    pub override_sha256: Option<Sha256Digest>,
}

// Keep the legacy flat wire shape and strict decoding. Raw override text
// must never enter ProfileMetadata, list output, Debug or the recovery intent.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredProfile {
    config: ConfigName,
    display_name: String,
    #[serde(default)]
    mode: ProfileMode,
    #[serde(default)]
    proxy_fragment: bool,
    modified_at_unix_ms: u64,
    sha256: Sha256Digest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    override_yaml: Option<String>,
}

impl StoredProfile {
    fn metadata(&self) -> ProfileMetadata {
        ProfileMetadata {
            config: self.config.clone(),
            display_name: self.display_name.clone(),
            mode: self.mode,
            proxy_fragment: self.proxy_fragment,
            modified_at_unix_ms: self.modified_at_unix_ms,
            sha256: self.sha256,
        }
    }

    fn revision(&self) -> ProfileRevision {
        ProfileRevision {
            metadata: self.metadata(),
            override_sha256: self
                .override_yaml
                .as_ref()
                .map(|text| digest(text.as_bytes())),
        }
    }

    // Legacy clients cache by metadata. Invalidate them even for two saves
    // in the same millisecond, without changing the source digest.
    fn touch(&mut self) -> Result<()> {
        self.modified_at_unix_ms = now_ms()?.max(
            self.modified_at_unix_ms
                .checked_add(1)
                .ok_or(ConfigError::CorruptStore)?,
        );
        Ok(())
    }
}

/// Write beside the destination so replacement never crosses volumes.
///
/// # Errors
/// Propagates file creation, write, synchronization or replacement failures.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn read_bounded(file: File) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::TooLarge);
    }
    Ok(data)
}

/// SHA-256 of the exact bytes of a profile, override or compiled candidate.
#[must_use]
pub fn digest(raw: &[u8]) -> Sha256Digest {
    Sha256Digest(Sha256::digest(raw).into())
}

fn now_ms() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .ok_or(ConfigError::CorruptStore)
}

/// User-session storage only. The service must open inbox files with the
/// platform's handle and ACL checks and independently recompile their bytes.
pub struct ProfileStore {
    root: PathBuf,
}

impl ProfileStore {
    /// # Errors
    /// Fails if the local profile directory cannot be created.
    pub fn open(data_dir: &Path) -> Result<Self> {
        let root = data_dir.join("profiles");
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    fn lock_index(&self) -> Result<(File, Index)> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join("profiles.lock"))?;
        lock.lock()?;
        let index: Index = match File::open(self.root.join("index.json")) {
            Ok(file) => serde_json::from_slice(&read_bounded(file)?)
                .map_err(|_| ConfigError::CorruptStore)?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => Index::new(),
            Err(err) => return Err(err.into()),
        };
        if index.iter().any(|(key, item)| key != item.config.as_str()) {
            return Err(ConfigError::CorruptStore);
        }
        Ok((lock, index))
    }

    fn content(&self, digest: Sha256Digest) -> PathBuf {
        self.root.join(format!("{digest}.yaml"))
    }

    fn commit(
        &self,
        index: &Index,
        old: Option<StoredProfile>,
        source: Option<(Sha256Digest, &[u8])>,
    ) -> Result<()> {
        let bytes = serde_json::to_vec(index).map_err(|_| ConfigError::Encoding)?;
        if bytes.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::IndexCapacity);
        }
        // Check aggregate capacity before creating a new immutable source.
        if let Some((sha256, raw)) = source {
            write_atomic(&self.content(sha256), raw)?;
        }
        write_atomic(&self.root.join("index.json"), &bytes)?;
        if let Some(previous) = old
            && !index.values().any(|item| item.sha256 == previous.sha256)
        {
            // Cleanup follows the commit. Orphans are never treated as profiles.
            let _ = fs::remove_file(self.content(previous.sha256));
        }
        Ok(())
    }

    /// Import or replace a profile without reformatting its source.
    ///
    /// # Errors
    /// Rejects invalid YAML, excessive input and failed storage transactions.
    pub fn import(
        &self,
        name: &ConfigName,
        display_name: &str,
        raw: &[u8],
    ) -> Result<ProfileMetadata> {
        self.import_with_mode(name, display_name, raw, ProfileMode::Preserve, false)
    }

    /// Store original bytes and the recipe for compiling them in one index replacement.
    /// # Errors
    /// Rejects malformed input, unusable node lists and storage failures.
    pub fn import_with_mode(
        &self,
        name: &ConfigName,
        display_name: &str,
        raw: &[u8],
        mode: ProfileMode,
        proxy_fragment: bool,
    ) -> Result<ProfileMetadata> {
        let root = yaml::parse(raw)?;
        if mode == ProfileMode::ExtractNodes {
            crate::nodes::extract(root)?;
        }
        let (_lock, mut index) = self.lock_index()?;
        let mut old = index.remove(name.as_str());
        let mut stored = StoredProfile {
            config: name.clone(),
            mode,
            proxy_fragment,
            display_name: display_name.to_owned(),
            modified_at_unix_ms: old.as_ref().map_or(0, |p| p.modified_at_unix_ms),
            sha256: digest(raw),
            override_yaml: old.as_mut().and_then(|p| p.override_yaml.take()),
        };
        stored.touch()?;
        let meta = stored.metadata();
        index.insert(name.to_string(), stored);
        self.commit(&index, old, Some((meta.sha256, raw)))?;
        Ok(meta)
    }

    /// # Errors
    /// Rejects missing, oversized or tampered content and unreadable indexes.
    pub fn read_raw(&self, name: &ConfigName) -> Result<Vec<u8>> {
        Ok(self.read(name)?.1)
    }

    /// Read the recipe and its verified content under the same index lock.
    /// # Errors
    /// Rejects missing, oversized or tampered content and unreadable indexes.
    pub fn read(&self, name: &ConfigName) -> Result<(ProfileMetadata, Vec<u8>)> {
        let (meta, raw, _) = self.read_layered(name)?;
        Ok((meta, raw))
    }

    fn verified(&self, meta: &StoredProfile) -> Result<Vec<u8>> {
        let data = read_bounded(File::open(self.content(meta.sha256))?)?;
        if digest(&data) != meta.sha256 {
            return Err(ConfigError::CorruptStore);
        }
        Ok(data)
    }

    /// Read source, recipe and private override from one locked revision.
    /// # Errors
    /// Rejects missing or inconsistent profiles.
    pub fn read_layered(
        &self,
        name: &ConfigName,
    ) -> Result<(ProfileMetadata, Vec<u8>, Option<String>)> {
        let (_lock, mut index) = self.lock_index()?;
        let stored = index.remove(name.as_str()).ok_or(ConfigError::NotFound)?;
        Ok((
            stored.metadata(),
            self.verified(&stored)?,
            stored.override_yaml,
        ))
    }

    /// Read private editor text together with its optimistic edit token.
    /// # Errors
    /// Returns index and missing profile errors.
    pub fn profile_override(&self, name: &ConfigName) -> Result<(ProfileRevision, Option<String>)> {
        let (_lock, mut index) = self.lock_index()?;
        let stored = index.remove(name.as_str()).ok_or(ConfigError::NotFound)?;
        Ok((stored.revision(), stored.override_yaml))
    }

    /// # Errors
    /// Returns index read errors.
    pub fn list_profile_revisions(&self) -> Result<Vec<ProfileRevision>> {
        let (_lock, index) = self.lock_index()?;
        Ok(index.values().map(StoredProfile::revision).collect())
    }

    /// Validate and commit a replacement or clear. Return the compiled digest
    /// even for a no-op, so a previously failed live reload can be retried.
    /// # Errors
    /// Rejects stale edits, invalid candidates and failed index transactions.
    pub fn set_profile_override(
        &self,
        name: &ConfigName,
        yaml: Option<&str>,
        expected: Option<&ProfileRevision>,
        settings: &RuntimeSettings,
        global: Option<&[u8]>,
    ) -> Result<(ProfileRevision, Sha256Digest)> {
        let (_lock, mut index) = self.lock_index()?;
        let stored = index.get_mut(name.as_str()).ok_or(ConfigError::NotFound)?;
        if expected.is_some_and(|rev| *rev != stored.revision()) {
            return Err(ConfigError::StaleRevision);
        }
        let candidate = compile_profile_layered(
            &self.verified(stored)?,
            stored.mode,
            stored.proxy_fragment,
            settings,
            Overrides {
                global,
                profile: yaml.map(str::as_bytes),
            },
        )?;
        let compiled = digest(candidate.as_bytes());
        if stored.override_yaml.as_deref() == yaml {
            return Ok((stored.revision(), compiled));
        }
        stored.override_yaml = yaml.map(str::to_owned);
        stored.touch()?;
        let revision = stored.revision();
        self.commit(&index, None, None)?;
        Ok((revision, compiled))
    }

    /// Compile a consistent profile revision without holding the index lock.
    /// # Errors
    /// Propagates profile read and compilation failures.
    pub fn compile(
        &self,
        name: &ConfigName,
        settings: &RuntimeSettings,
        overrides: Option<&[u8]>,
    ) -> Result<String> {
        let (meta, raw, profile) = self.read_layered(name)?;
        compile_profile_layered(
            &raw,
            meta.mode,
            meta.proxy_fragment,
            settings,
            Overrides {
                global: overrides,
                profile: profile.as_deref().map(str::as_bytes),
            },
        )
    }

    /// Look up a single profile without reading its YAML.
    /// # Errors
    /// Fails if the index is unreadable or corrupt.
    pub fn metadata(&self, name: &ConfigName) -> Result<Option<ProfileMetadata>> {
        let (_lock, mut index) = self.lock_index()?;
        Ok(index.remove(name.as_str()).map(|p| p.metadata()))
    }

    /// # Errors
    /// Fails if the index is unreadable or corrupt.
    pub fn list(&self) -> Result<Vec<ProfileMetadata>> {
        let (_lock, index) = self.lock_index()?;
        Ok(index.values().map(StoredProfile::metadata).collect())
    }

    /// # Errors
    /// Fails on a missing profile or index transaction error.
    pub fn update_display_name(
        &self,
        name: &ConfigName,
        display_name: &str,
    ) -> Result<ProfileMetadata> {
        self.update(name, |meta| display_name.clone_into(&mut meta.display_name))
    }

    /// Change only the compilation recipe. No content is rewritten.
    /// # Errors
    /// Fails on a missing profile or index transaction error.
    pub fn update_mode(&self, name: &ConfigName, mode: ProfileMode) -> Result<ProfileMetadata> {
        self.update(name, |meta| meta.mode = mode)
    }

    /// Commit the display name and recipe together without rewriting source bytes.
    /// # Errors
    /// Returns missing profile or index transaction errors.
    pub fn update_details(
        &self,
        name: &ConfigName,
        display: &str,
        mode: ProfileMode,
    ) -> Result<ProfileMetadata> {
        self.update(name, |meta| {
            display.clone_into(&mut meta.display_name);
            meta.mode = mode;
        })
    }

    fn update(
        &self,
        name: &ConfigName,
        edit: impl FnOnce(&mut StoredProfile),
    ) -> Result<ProfileMetadata> {
        let (_lock, mut index) = self.lock_index()?;
        let meta = index.get_mut(name.as_str()).ok_or(ConfigError::NotFound)?;
        edit(meta);
        meta.touch()?;
        let result = meta.metadata();
        self.commit(&index, None, None)?;
        Ok(result)
    }

    /// # Errors
    /// Fails on a missing profile or index transaction error.
    pub fn delete(&self, name: &ConfigName) -> Result<()> {
        let (_lock, mut index) = self.lock_index()?;
        let old = index.remove(name.as_str()).ok_or(ConfigError::NotFound)?;
        self.commit(&index, Some(old), None)
    }

    /// Publish an unprivileged candidate into an existing, provisioned inbox.
    ///
    /// # Errors
    /// Propagates read, compilation or atomic replacement failures.
    pub fn export_candidate(
        &self,
        name: &ConfigName,
        inbox: &Path,
        settings: &RuntimeSettings,
        overrides: Option<&[u8]>,
    ) -> Result<()> {
        let staged = self.compile(name, settings, overrides)?;
        write_atomic(&inbox.join(name), staged.as_bytes())?;
        Ok(())
    }
}
