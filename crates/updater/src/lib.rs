//! Verified asset downloads, staging and rollback. The supervisor owns core restarts.

#![forbid(unsafe_code)]

pub use mihomo_contract::update::{Asset, Sha256Digest, UpdateManifest, UpdateProgress};
