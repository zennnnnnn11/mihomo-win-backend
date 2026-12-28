//! Update metadata. Only the service selects the trusted manifest and install paths.

use std::{fmt, num::NonZeroU64};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

/// Exactly 32 bytes, encoded as 64 hexadecimal digits in JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Sha256Digest(#[serde(with = "hex::serde")] pub [u8; 32]);

impl fmt::Display for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in &self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Logical MRS catalog identifier. The service must separately authorize the key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct CatalogKey(String);

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
#[error("expected 1 to 64 ASCII letters, digits, underscores or hyphens")]
pub struct InvalidCatalogKey;

impl TryFrom<String> for CatalogKey {
    type Error = InvalidCatalogKey;

    fn try_from(key: String) -> Result<Self, Self::Error> {
        if !(1..=64).contains(&key.len())
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(InvalidCatalogKey);
        }
        Ok(Self(key))
    }
}

impl std::str::FromStr for CatalogKey {
    type Err = InvalidCatalogKey;

    fn from_str(key: &str) -> Result<Self, Self::Err> {
        Self::try_from(key.to_owned())
    }
}

impl AsRef<str> for CatalogKey {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Asset {
    Core,
    GeoIp,
    GeoSite,
    CountryMmdb,
    AsnMmdb,
    /// Logical key in the service's catalog. Never a destination path.
    Mrs {
        key: CatalogKey,
    },
}

/// One artifact per manifest entry. The updater enforces source policy and
/// its own hard byte limit even for authenticated manifests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateManifest {
    pub asset: Asset,
    pub version: String,
    pub url: Url,
    pub size_bytes: NonZeroU64,
    pub sha256: Sha256Digest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateFailure {
    SourceRejected,
    Download,
    SizeMismatch,
    DigestMismatch,
    Install,
    HealthCheck,
    Rollback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStage {
    Downloading {
        received_bytes: u64,
        total_bytes: NonZeroU64,
    },
    Verifying,
    Staged,
    Installing,
    Restarting,
    RollingBack,
    Failed {
        reason: UpdateFailure,
    },
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProgress {
    pub asset: Asset,
    pub stage: UpdateStage,
}
