//! The live home is quiescent under the supervisor lease. Only the four
//! fixed geo leaves and the providers mirror belong to staging. No path
//! from the previous manifest is ever opened, joined or deleted.
//! Desktop rule seeds only fill missing leaves in Mihomo’s own cache.
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::Path,
};

use mihomo_config::write_atomic;
use mihomo_contract::config::reserved_device_stem;
use mihomo_platform::{Error as PlatformError, paths::ProtectedDirectory};
use mihomo_updater::{Asset, Sha256Digest, byte_limit};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use super::{
    Failure::{IntegrityCheck, Spawn},
    Result,
};
use crate::{
    diagnostics::failure,
    policy::{Context, Entry, filename},
};

const MANIFEST: &str = ".live-assets-v1.json";
const MAX_MANIFEST: usize = 4 << 20;
const PROVIDER_LIMIT: u64 = 32 << 20;
const RULE_LIMIT: u64 = 8 << 20;
const MAX_DEPTH: usize = 32;
const GEO: [Asset; 4] = [
    Asset::GeoIp,
    Asset::GeoSite,
    Asset::CountryMmdb,
    Asset::AsnMmdb,
];

type Manifest = BTreeMap<String, Sha256Digest>;

// Host tests supply temporary trees. Only ProtectedDirectory implements
// this boundary in the service. Never reopen a verified file by path.
trait Directory: Sized {
    fn path(&self) -> &Path;
    fn pin(path: &Path) -> mihomo_platform::Result<Self>;
    fn open(&self, name: &str) -> mihomo_platform::Result<File>;
}

impl Directory for ProtectedDirectory {
    fn path(&self) -> &Path {
        self.path()
    }
    fn pin(path: &Path) -> mihomo_platform::Result<Self> {
        Self::pin(path)
    }
    fn open(&self, name: &str) -> mihomo_platform::Result<File> {
        self.open_file(name)
    }
}

fn optional<T>(value: mihomo_platform::Result<T>, operation: &'static str) -> Result<Option<T>> {
    match value {
        Ok(v) => Ok(Some(v)),
        Err(PlatformError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failure(operation, IntegrityCheck)(e)),
    }
}

fn subdir<D: Directory>(parent: &D, name: &str) -> Result<D> {
    let path = parent.path().join(name);
    if let Err(e) = fs::create_dir(&path)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(failure("create asset directory", Spawn)(e));
    }
    D::pin(&path).map_err(failure("pin asset directory", IntegrityCheck))
}

fn read_manifest(home: &impl Directory) -> Result<Option<Manifest>> {
    let Some(file) = optional(home.open(MANIFEST), "open asset manifest")? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(failure("read asset manifest", Spawn))?;
    if bytes.len() <= MAX_MANIFEST
        && let Ok(entries) = serde_json::from_slice(&bytes)
    {
        return Ok(Some(entries));
    }
    tracing::warn!("invalid asset manifest, rebuilding live assets");
    Ok(None)
}

// Hash only checked handles. A file ID, size and timestamp do not prove
// unchanged contents. During a copy, hash exactly the bytes being staged.
fn transfer(file: &mut File, limit: u64, mut out: impl Write) -> Result<Sha256Digest> {
    let mut reader = file.take(limit + 1);
    let mut hash = Sha256::new();
    let mut buffer = [0; 16_384];
    loop {
        let n = reader
            .read(&mut buffer)
            .map_err(failure("read asset", Spawn))?;
        if n == 0 {
            break;
        }
        if reader.limit() == 0 {
            tracing::warn!("asset exceeds byte limit");
            return Err(IntegrityCheck);
        }
        out.write_all(&buffer[..n])
            .map_err(failure("write staged asset", Spawn))?;
        hash.update(&buffer[..n]);
    }
    Ok(Sha256Digest(hash.finalize().into()))
}

fn copy(
    source: &mut File,
    current: Option<File>,
    dir: &impl Directory,
    name: &str,
    limit: u64,
    live: bool,
) -> Result<Option<Sha256Digest>> {
    let mut temp =
        NamedTempFile::new_in(dir.path()).map_err(failure("create staged asset", Spawn))?;
    let digest = if live {
        Some(transfer(source, limit, &mut temp)?)
    } else {
        if io::copy(&mut source.take(limit + 1), &mut temp)
            .map_err(failure("copy preflight asset", Spawn))?
            > limit
        {
            return Err(IntegrityCheck);
        }
        None
    };
    temp.flush()
        .and_then(|()| temp.as_file().sync_all())
        .map_err(failure("sync staged asset", Spawn))?;
    // Retain the checked leaf's deny-write/delete handle through the slow
    // part of staging. Windows requires releasing it for the rename.
    let path = dir.path().join(name);
    if let Some(checked) = current {
        drop(checked);
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    }
    .map_err(|e| failure("publish staged asset", Spawn)(e.error))?;
    dir.open(name)
        .map_err(failure("verify published asset", IntegrityCheck))?;
    Ok(digest)
}

fn remove_file(dir: &impl Directory, name: &str, checked: File) -> Result<()> {
    // The verified handle denies delete sharing. Keep its protected parent
    // pinned across the single-leaf unlink, never remove a tree by path.
    drop(checked);
    fs::remove_file(dir.path().join(name)).map_err(failure("remove stale asset", Spawn))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Directory,
    File,
    Mrs(u64),
}

fn entries(dir: &impl Directory, budget: &mut usize) -> Result<BTreeMap<String, Kind>> {
    let mut files = BTreeMap::new();
    for item in fs::read_dir(dir.path()).map_err(failure("enumerate providers", IntegrityCheck))? {
        let item = item.map_err(failure("read provider entry", IntegrityCheck))?;
        let name = item.file_name().into_string().map_err(|_| {
            tracing::warn!("invalid provider name encoding");
            IntegrityCheck
        })?;
        // Bound the inventory even for trees containing only empty directories.
        *budget = budget.checked_sub(name.len() + 64).ok_or(IntegrityCheck)?;
        let kind = item
            .file_type()
            .map_err(failure("inspect provider entry", IntegrityCheck))?;
        if name.ends_with([' ', '.']) || name.contains([':', '/', '\\']) || kind.is_symlink() {
            return Err(IntegrityCheck);
        }
        files.insert(
            name,
            if kind.is_dir() {
                Kind::Directory
            } else {
                Kind::File
            },
        );
    }
    Ok(files)
}

fn valid_rule_name(name: &str) -> bool {
    name.strip_suffix(".mrs").is_some_and(|stem| {
        stem.as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_@!".contains(&b))
            && !reserved_device_stem(stem)
    })
}

// The installer supplies initial HTTP cache contents. Never pass a live
// handle to copy() here: only a missing target permits persist_noclobber.
fn seed_rules<D: Directory>(assets: &D, dest: &D, budget: &mut usize) -> Result<()> {
    let Some(src) = optional(D::pin(&assets.path().join("rules")), "pin rule seeds")? else {
        return Ok(());
    };
    for (name, kind) in entries(&src, budget)? {
        if kind != Kind::File || !valid_rule_name(&name) {
            return Err(IntegrityCheck);
        }
        let mut seed = src
            .open(&name)
            .map_err(failure("verify rule seed", IntegrityCheck))?;
        if seed
            .metadata()
            .map_err(failure("inspect rule seed", IntegrityCheck))?
            .len()
            > RULE_LIMIT
        {
            return Err(IntegrityCheck);
        }
        if optional(dest.open(&name), "verify cached rule")?.is_none() {
            copy(&mut seed, None, dest, &name, RULE_LIMIT, false)?;
        }
    }
    Ok(())
}

struct Staging<'a, D> {
    assets: &'a D,
    home: &'a D,
    live: bool,
    previous: Option<Manifest>,
    next: Manifest,
    inventory_left: usize,
    manifest_left: usize,
}

impl<D: Directory> Staging<'_, D> {
    fn file(&mut self, source: Option<File>, dest: &D, name: &str, limit: u64) -> Result<()> {
        let mut target = optional(dest.open(name), "verify runtime asset")?;
        let Some(mut source) = source else {
            if let Some(old) = target {
                remove_file(dest, name, old)?;
            }
            return Ok(());
        };
        let path = dest.path().join(name);
        let key = path
            .strip_prefix(self.home.path())
            .ok()
            .and_then(Path::to_str)
            .ok_or(IntegrityCheck)?;
        // Each entry includes a 64-character hex digest, path and JSON
        // framing. Bound retained data here and the final encoding below.
        self.manifest_left = self
            .manifest_left
            .checked_sub(key.len() + 64)
            .ok_or(IntegrityCheck)?;
        if let Some(current) = &mut target
            && let Some(&digest) = self.previous.as_ref().and_then(|m| m.get(key))
        {
            let size = source
                .metadata()
                .map_err(failure("inspect source asset", IntegrityCheck))?
                .len();
            let existing = current
                .metadata()
                .map_err(failure("inspect runtime asset", IntegrityCheck))?
                .len();
            if size == existing
                && size <= limit
                && transfer(&mut source, limit, io::sink())? == digest
                && transfer(current, limit, io::sink())? == digest
            {
                self.next.insert(key.to_owned(), digest);
                return Ok(());
            }
            source
                .rewind()
                .map_err(failure("rewind source asset", Spawn))?;
        }
        if let Some(digest) = copy(&mut source, target, dest, name, limit, self.live)? {
            self.next.insert(key.to_owned(), digest);
        }
        Ok(())
    }

    // Reconcile from the current inventory even if the old manifest was lost.
    // Prune bottom-up, validating every directory and file before removal.
    fn providers(
        &mut self,
        src: Option<&D>,
        dest: &D,
        catalog: &[Entry],
        depth: usize,
    ) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(IntegrityCheck);
        }
        let mut wanted = src
            .map(|dir| entries(dir, &mut self.inventory_left))
            .transpose()?
            .unwrap_or_default();
        let mut names = HashSet::new();
        if !catalog.is_empty() {
            names.extend(wanted.keys().map(|name| name.to_ascii_lowercase()));
        }
        for asset in catalog
            .iter()
            .map(Entry::asset)
            .filter(|a| matches!(a, Asset::Mrs { .. }))
        {
            let name = filename(asset);
            if !names.insert(name.to_ascii_lowercase()) {
                tracing::warn!("MRS and provider destinations collide");
                return Err(IntegrityCheck);
            }
            wanted.insert(name, Kind::Mrs(byte_limit(asset)));
        }
        if self.live {
            for (name, kind) in entries(dest, &mut self.inventory_left)? {
                if wanted
                    .get(&name)
                    .is_some_and(|k| (*k == Kind::Directory) == (kind == Kind::Directory))
                {
                    continue;
                }
                if kind == Kind::Directory {
                    let path = dest.path().join(&name);
                    let child = D::pin(&path)
                        .map_err(failure("pin obsolete provider directory", IntegrityCheck))?;
                    self.providers(None, &child, &[], depth + 1)?;
                    drop(child);
                    fs::remove_dir(path).map_err(failure("remove provider directory", Spawn))?;
                } else {
                    let file = dest
                        .open(&name)
                        .map_err(failure("verify obsolete provider", IntegrityCheck))?;
                    remove_file(dest, &name, file)?;
                }
            }
        }
        for (name, kind) in wanted {
            match kind {
                Kind::Directory => {
                    let dir = D::pin(&src.ok_or(IntegrityCheck)?.path().join(&name))
                        .map_err(failure("pin provider source", IntegrityCheck))?;
                    let child = subdir(dest, &name)?;
                    self.providers(Some(&dir), &child, &[], depth + 1)?;
                }
                Kind::File => {
                    let file = src
                        .ok_or(IntegrityCheck)?
                        .open(&name)
                        .map_err(failure("verify provider source", IntegrityCheck))?;
                    self.file(Some(file), dest, &name, PROVIDER_LIMIT)?;
                }
                Kind::Mrs(limit) => {
                    let file = optional(self.assets.open(&name), "open MRS source")?;
                    self.file(file, dest, &name, limit)?;
                }
            }
        }
        Ok(())
    }
}

fn provision<D: Directory>(
    assets: &D,
    home: &D,
    providers: bool,
    catalog: &[Entry],
    country: Option<Sha256Digest>,
    live: bool,
) -> Result<()> {
    // Keep the deny-write/delete handle through publication in either home.
    let mut mmdb = optional(
        assets.open(&filename(&Asset::CountryMmdb)),
        "open Country.mmdb",
    )?;
    if let Some(pin) = country {
        let Some(file) = &mut mmdb else {
            tracing::warn!("pinned Country.mmdb missing");
            return Err(IntegrityCheck);
        };
        if transfer(file, byte_limit(&Asset::CountryMmdb), io::sink())? != pin {
            tracing::warn!("Country.mmdb digest mismatch");
            return Err(IntegrityCheck);
        }
        file.rewind()
            .map_err(failure("rewind Country.mmdb", IntegrityCheck))?;
    }
    let previous = if live { read_manifest(home)? } else { None };
    let mut sync = Staging {
        assets,
        home,
        live,
        previous,
        next: Manifest::new(),
        inventory_left: MAX_MANIFEST * 2,
        manifest_left: MAX_MANIFEST,
    };
    let source = if providers {
        optional(
            D::pin(&assets.path().join("providers")),
            "pin provider tree",
        )?
    } else {
        None
    };
    sync.providers(source.as_ref(), &subdir(home, "providers")?, catalog, 0)?;
    seed_rules(assets, &subdir(home, "rules")?, &mut sync.inventory_left)?;
    subdir(home, "proxies")?;
    for asset in GEO {
        let leaf = filename(&asset);
        let file = if asset == Asset::CountryMmdb {
            mmdb.take()
        } else {
            optional(assets.open(&leaf), "open geo source")?
        };
        sync.file(file, home, &leaf, byte_limit(&asset))?;
    }
    if live && sync.previous.as_ref() != Some(&sync.next) {
        let bytes =
            serde_json::to_vec(&sync.next).map_err(failure("encode asset manifest", Spawn))?;
        if bytes.len() > MAX_MANIFEST {
            return Err(IntegrityCheck);
        }
        write_atomic(&home.path().join(MANIFEST), &bytes)
            .map_err(failure("publish asset manifest", Spawn))?;
    }
    Ok(())
}

pub(super) fn preflight(ctx: &Context, check: &ProtectedDirectory) -> Result<()> {
    stage(ctx, check, false)
}

pub(super) fn live(ctx: &Context) -> Result<ProtectedDirectory> {
    let home = subdir(&ctx.runtime, "live")?;
    stage(ctx, &home, true)?;
    Ok(home)
}

fn stage(ctx: &Context, home: &ProtectedDirectory, live: bool) -> Result<()> {
    if !ctx.staging_home(home) {
        tracing::warn!("overlapping asset and runtime trees");
        return Err(IntegrityCheck);
    }
    provision(
        &ctx.assets,
        home,
        ctx.policy.allow_file_providers,
        &ctx.policy.update_policy.catalog,
        ctx.policy.pinned_country_sha256,
        live,
    )
}

#[cfg(test)]
mod tests;
