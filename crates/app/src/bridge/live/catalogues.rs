use super::{Live, Outcome, State, message};
use crate::bridge::{
    catalog::Probe,
    providers::{Job, Kind, Providers},
    worker,
};
use std::sync::Arc;

impl Live<'_> {
    pub(super) async fn refresh_catalog(&mut self) {
        self.providers = Providers::default();
        if self.catalog.probe(self.backend, Probe::Load).await.is_err() {
            self.catalog.nodes = Arc::default();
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
        let started = worker::unix_ms();
        let entries = self
            .backend
            .refresh_due_subscriptions()
            .await
            .map_err(|_| {
                self.catalog.schedule.retry(started);
                "暂时无法读取订阅计划"
            })?;
        let (reload, failed) = self.catalog.record_batch(&entries);
        if failed {
            self.catalog.schedule.retry(started);
        }
        if reload {
            self.refresh_catalog().await;
        }
        if failed {
            return Err("部分订阅未能自动更新，请查看配置订阅");
        }
        Ok("订阅已自动更新")
    }
    pub(super) async fn maintain(&mut self, job: Job, source: &Providers) -> Outcome {
        if self.status().await != State::Running {
            return Err("请先启动内核");
        }
        let result = self
            .providers
            .maintain(self.backend, source, job, &self.events)
            .await;
        if self.status().await != State::Running {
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
