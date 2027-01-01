use super::{Live, Outcome, message, running};
use crate::bridge::{
    catalog::{NodeRead, Nodes, Probe},
    providers::{Job, Kind, Providers},
    worker,
};
use std::sync::Arc;

impl Live<'_> {
    pub(super) async fn refresh_catalog(&mut self) {
        self.providers = Providers::default();
        if self.catalog.probe(self.backend, Probe::Load).await.is_err() {
            // Never retain nodes from the previous core generation.
            self.catalog.nodes = Arc::new(Nodes {
                read: NodeRead::Failed,
                ..Nodes::default()
            });
        }
        if self.load_rules().await.is_err() {
            self.rules = Arc::default();
        }
    }
    pub(super) async fn load_rules(&mut self) -> Outcome {
        self.rules = Arc::new(
            self.backend
                .rules()
                .await
                .map_err(|error| message(&error))?,
        );
        Ok("规则已刷新")
    }
    pub(super) async fn refresh_due(&mut self) -> Outcome {
        let Some(job) = &mut self.refresh else {
            let started = worker::unix_ms();
            let batch = self.backend.scheduled_batch(started).map_err(|_| {
                self.catalog.schedule.retry(started);
                "暂时无法读取订阅计划"
            })?;
            self.refresh = Some(super::Refresh {
                batch,
                started,
                failed: false,
            });
            return Ok("正在自动更新订阅");
        };
        // changed() has already awaited the download. Only publication and
        // an optional active reload occupy the serial command handler.
        if let Some(item) = job.batch.commit_next().await {
            job.failed |= item.error.is_some();
            self.catalog.record_scheduled(&item);
            return Ok("正在自动更新订阅");
        }
        let (failed, started) = (job.failed, job.started);
        self.refresh = None;
        if failed {
            self.catalog.schedule.retry(started);
            return Err("部分订阅未能自动更新，请查看配置订阅");
        }
        Ok("订阅已自动更新")
    }
    pub(super) async fn maintain(&mut self, job: Job, source: &Providers) -> Outcome {
        if !running(self.backend).await? {
            return Err("请先启动内核");
        }
        let result = self
            .providers
            .maintain(self.backend, source, job, &self.events)
            .await;
        if !running(self.backend).await? {
            self.providers = Providers::default();
            return Err("内核已停止，请重新启动后查看集合");
        }
        // Even a partial batch can replace entries in the controller.
        let list = self.providers.load(self.backend, job.kind()).await;
        let details = match job.kind() {
            Kind::Rules => self.load_rules().await,
            Kind::Proxies => self.catalog.probe(self.backend, Probe::Load).await,
        };
        let notice = result?;
        list?;
        details?;
        Ok(notice)
    }
}
