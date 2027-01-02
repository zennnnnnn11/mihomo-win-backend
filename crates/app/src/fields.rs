use crate::{
    bridge::{Command, Edit, bypass},
    model::Form,
    shell::Clearway,
    text_field::TextField,
};
use gpui::{App, AppContext, Context, Entity, Window};
use mihomo_backend::Settings;

pub(crate) struct Fields {
    pub(crate) probe_url: Entity<TextField>,
    pub(crate) timeout: Entity<TextField>,
    pub(crate) domain: Entity<TextField>,
    pub(crate) viewer_focus: gpui::FocusHandle,
    pub(crate) group_focus: gpui::FocusHandle,
    pub(crate) mrs: Entity<TextField>,
    pub(crate) rules: Entity<TextField>,
    pub(crate) connections: Entity<TextField>,
    pub(crate) logs: Entity<TextField>,
    pub(crate) filter: Entity<TextField>,
    pub(crate) yaml: Entity<TextField>,
    pub(crate) profile_yaml: Entity<TextField>,
    pub(crate) url: Entity<TextField>,
    pub(crate) edit_url: Entity<TextField>,
    pub(crate) links: Entity<TextField>,
    pub(crate) links_display: Entity<TextField>,
    pub(crate) links_slug: Entity<TextField>,
    pub(crate) display: Entity<TextField>,
    pub(crate) slug: Entity<TextField>,
    pub(crate) interval: Entity<TextField>,
    pub(crate) port: Entity<TextField>,
    pub(crate) bypass: Entity<TextField>,
    pub(crate) mtu: Entity<TextField>,
    pub(crate) primary: Entity<TextField>,
    pub(crate) additional: Entity<TextField>,
    pub(crate) search: Entity<TextField>,
}
impl Fields {
    fn proxy_filter(w: &mut Window, cx: &mut Context<Clearway>) -> Entity<TextField> {
        let filter = cx.new(|cx| TextField::new("搜索线路或协议", w, cx));
        cx.observe(&filter, |view, e, cx| {
            let text = e.read(cx).text();
            if text != view.model.desk.filter {
                text.clone_into(&mut view.model.desk.filter);
                view.model.reorder();
            }
            cx.notify();
        })
        .detach();
        filter
    }

    fn editors(
        w: &mut Window,
        cx: &mut Context<Clearway>,
    ) -> (Entity<TextField>, Entity<TextField>) {
        let yaml = cx.new(|cx| TextField::yaml(w, cx));
        let profile_yaml = cx.new(|cx| TextField::profile_yaml(w, cx));
        for field in [&yaml, &profile_yaml] {
            cx.subscribe(field, |view, _, _: &crate::text_field::EditorScroll, _| {
                view.scroll.pipeline.cancel_glide();
            })
            .detach();
            cx.observe(field, |view, _, cx| view.yaml_changed(cx))
                .detach();
        }

        (yaml, profile_yaml)
    }

    pub(crate) fn new(w: &mut Window, cx: &mut Context<Clearway>) -> Self {
        let rules = cx.new(|cx| TextField::new("搜索规则、策略或序号", w, cx));
        let connections = cx.new(|cx| TextField::new("搜索主机、进程或线路", w, cx));
        let logs = cx.new(|cx| TextField::new("搜索日志", w, cx));
        cx.observe(&rules, |view, entity, cx| {
            let text = entity.read(cx).text();
            let monitor = &mut view.model.desk.monitor;
            if monitor.query != text {
                text.clone_into(&mut monitor.query);
                monitor.filter_rules(&view.model.snapshot.rules);
                cx.notify();
            }
        })
        .detach();
        cx.observe(&connections, |view, entity, cx| {
            let text = entity.read(cx).text();
            let monitor = &mut view.model.desk.monitor;
            if monitor.connection_query != text {
                text.clone_into(&mut monitor.connection_query);
                monitor.filter_connections(&view.model.metrics);
                view.model.desk.confirm.cancel_close();
                cx.notify();
            }
        })
        .detach();
        cx.observe(&logs, |view, entity, cx| {
            let text = entity.read(cx).text();
            let monitor = &mut view.model.desk.monitor;
            if monitor.log_query != text {
                text.clone_into(&mut monitor.log_query);
                monitor.filter_logs(&view.model.metrics);
                cx.notify();
            }
        })
        .detach();
        let (yaml, profile_yaml) = Self::editors(w, cx);
        let links = cx.new(|cx| TextField::share_links(w, cx));
        cx.observe(&links, |_, _, cx| cx.notify()).detach();
        let filter = Self::proxy_filter(w, cx);
        let mut secret = |hint| {
            cx.new(|cx| {
                let mut e = TextField::new(hint, w, cx);
                e.secret();
                e
            })
        };
        let url = secret("粘贴订阅链接 · 输入已隐藏");
        let edit_url = secret("粘贴新订阅链接 · 留空不更改 · 输入已隐藏");
        let viewer_focus = cx.focus_handle();
        let group_focus = cx.focus_handle().tab_stop(true);
        let domain = Self::domain(w, cx);
        let search = cx.new(|cx| TextField::new("搜索应用", w, cx));
        cx.observe(&search, |view, e, cx| {
            let text = e.read(cx).text();
            if view.model.desk.app_query != text {
                text.clone_into(&mut view.model.desk.app_query);
                view.model.desk.filter_apps(&view.model.snapshot);
                cx.notify();
            }
        })
        .detach();
        let mut field = |hint| {
            let e = cx.new(|cx| TextField::new(hint, w, cx));
            cx.observe(&e, |_, _, cx| cx.notify()).detach();
            e
        };
        Self {
            viewer_focus,
            group_focus,
            domain,
            rules,
            connections,
            logs,
            yaml,
            profile_yaml,
            filter,
            url,
            edit_url,
            links,
            links_display: field("留空使用首个节点名称"),
            links_slug: field("配置标识 · 留空自动生成"),
            probe_url: field("留空使用服务默认地址"),
            timeout: field("500 – 30,000 ms"),
            mrs: field("MRS 规则集 · 输入目录 Key"),
            display: field("显示名称，例如工作室"),
            slug: field("配置标识 · 留空自动生成"),
            interval: field("分钟 · 留空跟随提供商"),
            port: field("混合端口"),
            bypass: field("绕过列表"),
            mtu: field("自动"),
            primary: field("首选 DNS"),
            additional: field("备用 DNS，以逗号分隔"),
            search,
        }
    }
    pub(crate) fn clear_import(&self, cx: &mut App) {
        for field in [
            &self.url,
            &self.edit_url,
            &self.display,
            &self.slug,
            &self.interval,
            &self.links,
            &self.links_display,
            &self.links_slug,
        ] {
            field.update(cx, |f, cx| f.reset(String::new(), cx));
        }
    }
    fn domain(w: &mut Window, cx: &mut Context<Clearway>) -> Entity<TextField> {
        let domain = cx.new(|cx| TextField::new("输入域名 · example.org", w, cx));
        cx.observe(&domain, |view, field, cx| {
            if let crate::model::Overlay::Dns(lookup) = &mut view.model.overlay {
                if lookup
                    .submitted
                    .as_deref()
                    .is_some_and(|name| name != field.read(cx).text())
                {
                    lookup.invalidate();
                    view.cancel_read();
                }
                cx.notify();
            }
        })
        .detach();
        domain
    }
    pub(crate) fn reset_probe(
        &self,
        probe: &mihomo_backend::controller::DelayProbeOverride,
        cx: &mut App,
    ) {
        self.probe_url.update(cx, |f, cx| {
            f.reset(probe.url.clone().unwrap_or_default(), cx);
        });
        self.timeout.update(cx, |f, cx| {
            f.reset(
                probe.timeout_ms.map_or_else(String::new, |v| v.to_string()),
                cx,
            );
        });
    }
    pub(crate) fn probe(
        &self,
        cx: &App,
    ) -> Result<mihomo_backend::controller::DelayProbeOverride, &'static str> {
        probe(self.probe_url.read(cx).text(), self.timeout.read(cx).text())
    }
    pub(crate) fn sync(&self, s: &Settings, cx: &mut App) {
        self.yaml.update(cx, |f, cx| {
            f.sync(s.override_yaml.clone().unwrap_or_default(), cx);
        });
        let r = &s.runtime;
        for (e, value) in [
            (&self.port, r.mixed_port.to_string()),
            (&self.bypass, s.system_proxy_bypass.clone()),
            (
                &self.mtu,
                r.tun.mtu.map_or_else(String::new, |v| v.to_string()),
            ),
            (&self.primary, r.primary_dns.to_string()),
            (
                &self.additional,
                r.additional_dns
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        ] {
            e.update(cx, |f, cx| f.sync(value, cx));
        }
    }
    // Only accept normalized values if the draft still describes the
    // acknowledged edit. Keystrokes made during a slow reload must survive.
    pub(crate) fn accept(&self, form: Form, s: &Settings, cx: &mut App) {
        let r = &s.runtime;
        let fields: &[_] = match self.validate(form, cx) {
            Ok(Command::Update(Edit::Listener(port, list)))
                if r.mixed_port == port && s.system_proxy_bypass == list =>
            {
                &[&self.port, &self.bypass]
            }
            Ok(Command::Update(Edit::Dns(ip, others)))
                if r.primary_dns == ip && r.additional_dns == others =>
            {
                &[&self.primary, &self.additional]
            }
            Ok(Command::Update(Edit::Mtu(mtu))) if r.tun.mtu == mtu => &[&self.mtu],
            _ => return,
        };
        for field in fields {
            field.update(cx, |f, _| f.accept());
        }
        self.sync(s, cx);
    }
    pub(crate) fn validate(&self, form: Form, cx: &App) -> Result<Command, &'static str> {
        let text = |e: &Entity<TextField>| e.read(cx).text();
        Ok(Command::Update(match form {
            Form::Mrs => return mrs_command(text(&self.mrs)),
            Form::Listener => Edit::Listener(
                text(&self.port)
                    .trim()
                    .parse()
                    .map_err(|_| "端口应为 1 至 65535 之间的整数")?,
                bypass(text(&self.bypass))?,
            ),
            Form::Mtu => {
                let value = text(&self.mtu).trim();
                Edit::Mtu(if value.is_empty() {
                    None
                } else {
                    Some(
                        value
                            .parse()
                            .map_err(|_| "请输入 1 至 65535 的整数，或留空使用自动值")?,
                    )
                })
            }
            Form::Dns => Edit::Dns(
                text(&self.primary)
                    .trim()
                    .parse()
                    .map_err(|_| "请输入有效的 IPv4 或 IPv6 地址")?,
                text(&self.additional)
                    .split([',', '，', ';', ' '])
                    .filter(|v| !v.is_empty())
                    .map(str::parse)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| "请用逗号分隔有效的备用 DNS 地址")?,
            ),
        }))
    }
}
fn mrs_command(value: &str) -> Result<Command, &'static str> {
    let key = value
        .parse()
        .map_err(|_| "Key 仅限 1–64 位英文字母、数字、下划线或短横线")?;
    Ok(Command::TriggerUpdate(mihomo_backend::update::Asset::Mrs {
        key,
    }))
}
fn probe(
    url: &str,
    timeout: &str,
) -> Result<mihomo_backend::controller::DelayProbeOverride, &'static str> {
    use mihomo_backend::controller::{DelayProbeOverride, valid_probe_url};
    const RANGE: &str = "请输入 500 至 30,000 之间的整数毫秒数";
    if !url.is_empty() && !valid_probe_url(url) {
        return Err("请输入完整的 HTTP 或 HTTPS 地址，不含空格或登录信息");
    }
    let probe = DelayProbeOverride {
        url: (!url.is_empty()).then(|| url.to_owned()),
        timeout_ms: if timeout.is_empty() {
            None
        } else {
            Some(timeout.parse().map_err(|_| RANGE)?)
        },
    };
    probe.is_valid().then_some(probe).ok_or(RANGE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mihomo_backend::update::Asset;

    #[test]
    fn probe_accepts_independent_defaults_and_enforces_contract_boundaries() {
        assert!(probe("", "").unwrap().is_empty());
        for input in [
            "https://example.org/204",
            "http://user@example.org",
            "file:///tmp",
            "https://",
            " http://example.org",
            "https://host/\n",
        ] {
            assert_eq!(
                probe(input, "").is_ok(),
                mihomo_backend::controller::valid_probe_url(input)
            );
        }
        for ms in ["500", "30000"] {
            let p = probe("", ms).unwrap();
            assert!(p.url.is_none());
            assert_eq!(p.timeout_ms, ms.parse().ok());
        }
        for invalid in ["499", "30001", "65536", "1.5", "-1"] {
            assert!(probe("", invalid).is_err());
        }
    }

    #[test]
    fn mrs_is_a_catalog_key_not_a_filename() {
        for invalid in [
            "",
            " rules",
            "规则",
            "a/b",
            "file.mrs",
            "../",
            &"x".repeat(65),
        ] {
            assert!(mrs_command(invalid).is_err());
        }
        for valid in ["a", "geo_CN-4", &"k".repeat(64)] {
            assert!(
                matches!(mrs_command(valid), Ok(Command::TriggerUpdate(Asset::Mrs {key})) if key.as_ref() == valid)
            );
        }
    }
}
