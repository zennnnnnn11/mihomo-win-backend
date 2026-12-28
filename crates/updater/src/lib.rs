//! Verified downloads and same-directory replacement. The service owns destination
//! selection, the trusted pin store and exclusive access to lifecycle operations.
#![forbid(unsafe_code)]

mod archive;
mod source;

use std::{
    fs::{self, File},
    future::Future,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempPath};
use tokio::{io::AsyncWriteExt, sync::watch};

pub use mihomo_contract::update::{
    Asset, Sha256Digest, UpdateFailure, UpdateManifest, UpdateProgress, UpdateStage,
};
pub use source::{Fetch, Fetcher, Origins, ReqwestFetcher, Source};

use UpdateFailure as Failure;
use UpdateStage as Stage;
pub type Result<T> = std::result::Result<T, UpdateFailure>;
pub type Progress = watch::Sender<Option<UpdateProgress>>;

#[must_use]
pub const fn byte_limit(asset: &Asset) -> u64 {
    match asset {
        Asset::Core => 128 << 20,
        Asset::GeoIp | Asset::GeoSite | Asset::CountryMmdb | Asset::AsnMmdb => 64 << 20,
        Asset::Mrs { .. } => 32 << 20,
    }
}

/// Called by one supervisor. Stop is idempotent and succeeds only with an empty job.
pub trait InstallHooks {
    fn stop_and_wait(&mut self) -> impl Future<Output = io::Result<()>> + Send;
    fn start_and_check(&mut self) -> impl Future<Output = io::Result<()>> + Send;
    fn current_pin(&self) -> Sha256Digest;
    /// Atomically persist and activate a trusted *executable* digest.
    /// # Errors
    /// Fail closed on persistence errors.
    fn set_pin(&mut self, digest: Sha256Digest) -> io::Result<()>;
}

struct Report {
    asset: Asset,
    tx: Progress,
}

impl Report {
    fn send(&self, stage: Stage) {
        self.tx.send_replace(Some(UpdateProgress {
            asset: self.asset.clone(),
            stage,
        }));
    }

    fn finish(&self, result: Result<()>) -> Result<()> {
        self.send(match result {
            Ok(()) => Stage::Complete,
            Err(reason) => Stage::Failed { reason },
        });
        result
    }
}

pub struct StagedUpdate {
    file: TempPath,
    target: PathBuf,
    pin: Option<Sha256Digest>,
    report: Report,
}

fn parent(path: &Path) -> Result<&Path> {
    path.parent().ok_or(Failure::Install)
}

impl StagedUpdate {
    /// Stage beside a destination chosen by the administrator. The destination
    /// itself is never opened while the old job might be using it.
    /// # Errors
    /// Rejects policy violations, failed transfers, bad archives and I/O errors.
    pub async fn prepare(
        fetcher: &impl Fetcher,
        origins: &Origins,
        manifest: &UpdateManifest,
        target: PathBuf,
        progress: Progress,
    ) -> Result<Self> {
        let report = Report {
            asset: manifest.asset.clone(),
            tx: progress,
        };
        let total_bytes = manifest.size_bytes;
        let downloading = |received_bytes| {
            report.send(Stage::Downloading {
                received_bytes,
                total_bytes,
            });
        };
        downloading(0);
        let stage = async {
            let cap = byte_limit(&manifest.asset);
            let source = Source {
                url: manifest.url.clone(),
                size_bytes: total_bytes,
                sha256: manifest.sha256,
            };
            let (file, path) = NamedTempFile::new_in(parent(&target)?)
                .map_err(|_| Failure::Install)?
                .into_parts();
            let mut out = tokio::fs::File::from_std(file);
            let actual = source
                .download(fetcher, origins, cap, &mut out, downloading)
                .await?;
            report.send(Stage::Verifying);
            if actual != source.sha256 {
                return Err(Failure::DigestMismatch);
            }
            out.flush().await.map_err(|_| Failure::Install)?;
            out.sync_all().await.map_err(|_| Failure::Install)?;
            drop(out);
            if manifest.asset != Asset::Core {
                return Ok((path, None));
            }
            if source.url.path().to_ascii_lowercase().ends_with(".zip") {
                let (exe, digest) =
                    tokio::task::spawn_blocking(move || archive::extract(&path, cap))
                        .await
                        .map_err(|_| Failure::Install)??;
                Ok((exe, Some(digest)))
            } else {
                Ok((path, Some(actual)))
            }
        }
        .await;
        let (file, pin) =
            stage.inspect_err(|reason| report.send(Stage::Failed { reason: *reason }))?;
        report.send(Stage::Staged);
        Ok(Self {
            file,
            target,
            pin,
            report,
        })
    }

    /// Drive to completion even if the requesting client disconnects. Do not
    /// cancel this future after handing it to the lifecycle actor.
    /// # Errors
    /// Distinguishes the original error from failure to restore a healthy core.
    pub async fn install(self, hooks: &mut impl InstallHooks) -> Result<()> {
        let Self {
            file,
            target,
            pin,
            report,
        } = self;
        report.send(Stage::Installing);
        if hooks.stop_and_wait().await.is_err() {
            return report.finish(Err(Failure::Install));
        }
        let previous = pin.map(|_| hooks.current_pin());
        let destination = target.clone();
        let swap = tokio::task::spawn_blocking(move || replace(file, &destination)).await;
        let Ok(Ok(backup)) = swap else {
            report.send(Stage::RollingBack);
            return report.finish(if hooks.start_and_check().await.is_ok() {
                Err(Failure::Install)
            } else {
                Err(Failure::Rollback)
            });
        };
        let reason = if pin.is_some_and(|digest| hooks.set_pin(digest).is_err()) {
            Failure::Install
        } else {
            report.send(Stage::Restarting);
            if hooks.start_and_check().await.is_ok() {
                if let Some(path) = backup
                    && fs::remove_file(path).is_err()
                {
                    tracing::warn!("obsolete update backup retained");
                }
                return report.finish(Ok(()));
            }
            Failure::HealthCheck
        };
        report.send(Stage::RollingBack);
        // A failed readiness probe can leave a live process or mapped data.
        // Keep the recovery copy on disk if quiescing or restoration fails.
        if hooks.stop_and_wait().await.is_err() {
            return report.finish(Err(Failure::Rollback));
        }
        let restored = match backup {
            Some(path) => fs::rename(path, &target),
            None => fs::remove_file(&target),
        };
        let pin_ok = previous.is_none_or(|digest| hooks.set_pin(digest).is_ok());
        if restored.is_err() || !pin_ok || hooks.start_and_check().await.is_err() {
            return report.finish(Err(Failure::Rollback));
        }
        report.finish(Err(reason))
    }
}

// Keep the original name present until the atomic replacement succeeds.
fn replace(file: TempPath, target: &Path) -> io::Result<Option<PathBuf>> {
    let backup = match File::open(target) {
        Ok(mut old) => {
            let mut copy =
                NamedTempFile::new_in(target.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            io::copy(&mut old, &mut copy)?;
            copy.flush()?;
            copy.as_file().sync_all()?;
            Some(copy.into_temp_path().keep().map_err(|e| e.error)?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if let Err(err) = file.persist(target) {
        if let Some(path) = backup {
            let _ = fs::remove_file(path);
        }
        return Err(err.error);
    }
    Ok(backup)
}

#[cfg(test)]
mod tests;
