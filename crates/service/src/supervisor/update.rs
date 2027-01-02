//! Staging can overlap normal commands. Only the serialized actor can take
//! ownership of the running child for installation and rollback.
use super::{
    Core, Error, Failure, Live, Response, Rpc, Source, State, Supervisor,
    machine::{Installation, Started},
    running,
};
use crate::{diagnostics::report, policy::Entry};
use mihomo_updater::{
    Asset, InstallHooks, ReqwestFetcher, Sha256Digest, StagedUpdate, UpdateFailure, UpdateProgress,
    UpdateStage,
};
use std::io;
use tokio::time::Instant;

impl Supervisor {
    pub(super) fn update_failed(&self, reason: UpdateFailure) {
        tracing::warn!(?reason, "update failed");
        self.progress.send_modify(|p| {
            if let Some(p) = p {
                p.stage = UpdateStage::Failed { reason };
            }
        });
    }

    pub(super) fn update(&mut self, core: &Core, asset: Asset) -> Rpc {
        if !self.download.is_empty() {
            return Err(Error::Busy);
        }
        let entry = self
            .ctx
            .policy
            .update_policy
            .catalog
            .iter()
            .find(|e| *e.asset() == asset)
            .cloned()
            .ok_or(Error::AccessDenied)?;
        if core.running().is_none() || core.exited() {
            return Err(Error::InvalidState);
        }
        let ctx = self.ctx.clone();
        let progress = self.progress.clone();
        let total_bytes = match &entry {
            Entry::Local(m) => m.size_bytes,
            Entry::Remote { manifest, .. } => manifest.size_bytes,
        };
        progress.send_replace(Some(UpdateProgress {
            asset: asset.clone(),
            stage: UpdateStage::Downloading {
                received_bytes: 0,
                total_bytes,
            },
        }));
        self.download.spawn(async move {
            let origins = &ctx.policy.update_policy.allowed_origins;
            let fetcher = ReqwestFetcher::new()?;
            let manifest = match entry {
                Entry::Local(m) => m,
                Entry::Remote { manifest, .. } => manifest.manifest(&fetcher, origins).await?,
            };
            if manifest.asset != asset {
                return Err(UpdateFailure::SourceRejected);
            }
            StagedUpdate::prepare(&fetcher, origins, &manifest, ctx.target(&asset), progress).await
        });
        Ok(Response::UpdateAccepted)
    }

    pub(super) async fn install(&mut self, core: Core, update: StagedUpdate) -> Core {
        let exited = core.exited();
        let mut hooks = match core.update_ready(exited) {
            super::machine::UpdateAdmission::Ready(installation) => Installer {
                service: self,
                installation,
            },
            super::machine::UpdateAdmission::Deferred(core) => {
                self.update_failed(UpdateFailure::Install);
                return core;
            }
        };
        if let Err(reason) = update.install(&mut hooks).await {
            tracing::warn!(?reason, "update failed");
        }
        let step = hooks.installation.finish();
        self.drive(step).await.0
    }
}

struct Installer<'a> {
    service: &'a mut Supervisor,
    installation: Installation<Box<Live>>,
}

impl InstallHooks for Installer<'_> {
    async fn stop_and_wait(&mut self) -> io::Result<()> {
        if let Some(child) = self.installation.child() {
            let stopped = self.service.quiesce(child).await.is_ok();
            self.installation.stopped(stopped).map_err(|error| {
                self.service.transition(State::Failed {
                    reason: Failure::StopTimeout,
                });
                io::Error::other(error)
            })?;
        }
        Ok(())
    }

    async fn start_and_check(&mut self) -> io::Result<()> {
        let plan = self
            .installation
            .start()
            .ok_or(io::ErrorKind::InvalidInput)?;
        let outcome = self.service.launch(Source::Saved(plan.saved.clone())).await;
        match &outcome {
            Started::Ready(live) => self.service.transition(running(live)),
            Started::Retained(_) => self.service.transition(State::Failed {
                reason: Failure::StopTimeout,
            }),
            Started::Failed(_) => {}
        }
        let result;
        (self.installation, result) = Installation::started(plan, outcome, Instant::now());
        result.map_err(io::Error::other)
    }

    fn current_pin(&self) -> Sha256Digest {
        self.service.pin
    }
    fn set_pin(&mut self, digest: Sha256Digest) -> io::Result<()> {
        self.service
            .ctx
            .save_pin(digest)
            .inspect_err(|e| report("save binary pin", e))?;
        self.service.pin = digest;
        Ok(())
    }
}
