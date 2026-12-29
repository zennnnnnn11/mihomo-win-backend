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
use sha2::{Digest, Sha256};

use crate::{
    ConfigError, ConfigName, MAX_CONFIG_BYTES, ProfileMetadata, Result, RuntimeSettings, compile,
    yaml,
};

type Index = BTreeMap<String, ProfileMetadata>;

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

fn digest(raw: &[u8]) -> Sha256Digest {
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

    fn commit(&self, index: &Index, old: Option<ProfileMetadata>) -> Result<()> {
        let bytes = serde_json::to_vec(index).map_err(|_| ConfigError::Encoding)?;
        if bytes.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::TooLarge);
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
        yaml::parse(raw)?;
        let (_lock, mut index) = self.lock_index()?;
        let meta = ProfileMetadata {
            config: name.clone(),
            display_name: display_name.to_owned(),
            modified_at_unix_ms: now_ms()?,
            sha256: digest(raw),
        };
        let old = index.insert(name.to_string(), meta.clone());
        write_atomic(&self.content(meta.sha256), raw)?;
        self.commit(&index, old)?;
        Ok(meta)
    }

    /// # Errors
    /// Rejects missing, oversized or tampered content and unreadable indexes.
    pub fn read_raw(&self, name: &ConfigName) -> Result<Vec<u8>> {
        let (_lock, index) = self.lock_index()?;
        let meta = index.get(name.as_str()).ok_or(ConfigError::NotFound)?;
        let data = read_bounded(File::open(self.content(meta.sha256))?)?;
        if digest(&data) != meta.sha256 {
            return Err(ConfigError::CorruptStore);
        }
        Ok(data)
    }

    /// Look up a single profile without reading its YAML.
    /// # Errors
    /// Fails if the index is unreadable or corrupt.
    pub fn metadata(&self, name: &ConfigName) -> Result<Option<ProfileMetadata>> {
        let (_lock, mut index) = self.lock_index()?;
        Ok(index.remove(name.as_str()))
    }

    /// # Errors
    /// Fails if the index is unreadable or corrupt.
    pub fn list(&self) -> Result<Vec<ProfileMetadata>> {
        let (_lock, index) = self.lock_index()?;
        Ok(index.into_values().collect())
    }

    /// # Errors
    /// Fails on a missing profile or index transaction error.
    pub fn update_display_name(
        &self,
        name: &ConfigName,
        display_name: &str,
    ) -> Result<ProfileMetadata> {
        let (_lock, mut index) = self.lock_index()?;
        let meta = index.get_mut(name.as_str()).ok_or(ConfigError::NotFound)?;
        display_name.clone_into(&mut meta.display_name);
        meta.modified_at_unix_ms = now_ms()?;
        let result = meta.clone();
        self.commit(&index, None)?;
        Ok(result)
    }

    /// # Errors
    /// Fails on a missing profile or index transaction error.
    pub fn delete(&self, name: &ConfigName) -> Result<()> {
        let (_lock, mut index) = self.lock_index()?;
        let old = index.remove(name.as_str()).ok_or(ConfigError::NotFound)?;
        self.commit(&index, Some(old))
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
        let staged = compile(&self.read_raw(name)?, settings, overrides)?;
        write_atomic(&inbox.join(name), staged.as_bytes())?;
        Ok(())
    }
}
