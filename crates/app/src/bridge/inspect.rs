//! Private reads belong to the requesting view, outside Desktop's cache.
use super::{Snapshot, State};
use crate::diagnostics::{Document, STOPPED, Source, TYPES};
use mihomo_backend::{
    Backend, ConfigName, ProfileRevision,
    controller::{DnsAnswer, DnsRecordType as Kind, DnsResponse},
};
use tokio::sync::{mpsc, oneshot};

type Reply<T> = oneshot::Sender<Result<T, &'static str>>;
pub(super) type ExitReply = Reply<mihomo_backend::ExitIp>;

pub(crate) struct EditorData {
    pub(crate) revision: ProfileRevision,
    pub(crate) text: Option<String>,
    pub(crate) summary: String,
}

impl EditorData {
    fn new(
        revision: ProfileRevision,
        text: Option<String>,
        raw: &[u8],
    ) -> Result<Self, &'static str> {
        if mihomo_config::digest(raw) != revision.metadata.sha256 {
            return Err("配置已更新，请重新读取");
        }
        // Count the source, never the running controller's unrelated groups.
        let summary =
            source_summary(raw, revision.metadata.mode).unwrap_or_else(|_| "无法统计节点".into());
        Ok(Self {
            revision,
            text,
            summary,
        })
    }
}

fn source_summary(raw: &[u8], mode: mihomo_backend::ProfileMode) -> mihomo_config::Result<String> {
    let extracted;
    let bytes = match mode {
        mihomo_backend::ProfileMode::Preserve => raw,
        mihomo_backend::ProfileMode::ExtractNodes => {
            extracted = mihomo_config::compile_profile_layered(
                raw,
                mode,
                false,
                &mihomo_backend::Settings::default().runtime,
                mihomo_config::Overrides::default(),
            )?;
            extracted.as_bytes()
        }
    };
    let root = mihomo_config::parse_mapping(bytes)?;
    let count = root
        .get("proxies")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let providers = root
        .get("proxy-providers")
        .and_then(serde_json::Value::as_object)
        .map_or(0, serde_json::Map::len);
    Ok(if providers == 0 {
        format!("{count} 个节点")
    } else {
        format!("{count} 个内联节点 · {providers} 个提供商")
    })
}

pub(crate) enum Inspection {
    Exit(ExitReply),
    Editor(ConfigName, Reply<EditorData>),
    Config(ConfigName, Source, Reply<Document>),
    Dns(String, Kind, Reply<DnsResponse>),
}

fn compile_error(error: &mihomo_backend::ConfigError) -> &'static str {
    use mihomo_backend::ConfigError;
    match error {
        ConfigError::NoProxies => "没有可提取的代理节点，请切换至原始文件查看。",
        ConfigError::InvalidYaml => "YAML 格式有误，请检查缩进和重复键。可切换至原始文件查看。",
        ConfigError::Policy(_) => {
            "配置未通过安全策略检查，请检查受保护字段和覆写。可切换至原始文件查看。"
        }
        ConfigError::InvalidDirective { .. } => {
            "覆写规则格式错误，请检查规则列表。可切换至原始文件查看。"
        }
        ConfigError::Io(_)
        | ConfigError::CorruptStore
        | ConfigError::StaleRevision
        | ConfigError::NotFound => READ_ERROR,
        ConfigError::IndexCapacity
        | ConfigError::TooLarge
        | ConfigError::InvalidRegex { .. }
        | ConfigError::Encoding => "编译失败，请检查配置与覆写，或切换至原始文件查看。",
    }
}
const READ_ERROR: &str = "无法读取配置，请检查文件及目录权限。";
impl Inspection {
    pub(super) async fn live(self, backend: &Backend, exits: &mpsc::UnboundedSender<ExitReply>) {
        match self {
            Self::Exit(reply) => {
                if let Err(closed) = exits.send(reply) {
                    super::catalog::acknowledge(closed.0, Err("后台连接已关闭"));
                }
            }
            Self::Editor(name, reply) => {
                if !reply.is_closed() {
                    let result = backend
                        .profile_override(&name)
                        .and_then(|(rev, text)| {
                            backend.read_profile(&name).map(|raw| (rev, text, raw))
                        })
                        .map_err(|_| READ_ERROR)
                        .and_then(|(rev, text, raw)| EditorData::new(rev, text, &raw));
                    super::catalog::acknowledge(reply, result);
                }
            }
            Self::Config(name, source, reply) => {
                if reply.is_closed() {
                    return;
                }
                let result = match source {
                    Source::Effective => backend.compile_preview(&name).map_err(|e| match e {
                        mihomo_backend::Error::Config(error) => compile_error(&error),
                        _ => READ_ERROR,
                    }),
                    Source::Raw => backend
                        .read_profile(&name)
                        .map_err(|_| READ_ERROR)
                        .and_then(|bytes| {
                            String::from_utf8(bytes).map_err(|_| "原始文件不是有效的 UTF-8 文本。")
                        }),
                    Source::Base => Ok(mihomo_config::DESKTOP_BASE_YAML.to_owned()),
                };
                super::catalog::acknowledge(reply, result.map(Document::new));
            }
            Self::Dns(name, kind, mut reply) => {
                tokio::select! {
                    biased;
                    () = reply.closed() => {}
                    result = backend.dns_query(name, kind) => {
                        super::catalog::acknowledge(reply,result.map_err(|_| "DNS 查询未完成，请检查内核与解析服务。"));
                    }
                }
            }
        }
    }

    pub(super) fn preview(self, snapshot: &Snapshot, sources: &super::fixtures::Sources) {
        match self {
            Self::Exit(reply) => {
                super::catalog::acknowledge(reply, super::preview::current_exit(snapshot.state));
            }
            Self::Editor(name, reply) => {
                if !reply.is_closed() {
                    let result = snapshot
                        .library
                        .iter()
                        .find(|p| p.name == name)
                        .and_then(|p| p.revision.as_deref())
                        .ok_or(READ_ERROR)
                        .and_then(|rev| {
                            EditorData::new(
                                rev.clone(),
                                sources.local(&name).map(str::to_owned),
                                sources.raw(&name).as_bytes(),
                            )
                        });
                    super::catalog::acknowledge(reply, result);
                }
            }
            Self::Config(name, source, reply) => {
                if !reply.is_closed() {
                    super::catalog::acknowledge(
                        reply,
                        example(snapshot, sources, &name, source).map(Document::new),
                    );
                }
            }
            Self::Dns(name, kind, reply) => {
                let result = if snapshot.state == State::Running {
                    Ok(response(&name, kind))
                } else {
                    Err(STOPPED)
                };
                super::catalog::acknowledge(reply, result);
            }
        }
    }
}

fn example(
    snapshot: &Snapshot,
    sources: &super::fixtures::Sources,
    name: &ConfigName,
    source: Source,
) -> Result<String, &'static str> {
    let profile = snapshot
        .library
        .iter()
        .find(|p| p.name == *name)
        .ok_or(READ_ERROR)?;
    match source {
        Source::Base => Ok(mihomo_config::DESKTOP_BASE_YAML.to_owned()),
        Source::Raw => Ok(sources.raw(name)),
        Source::Effective => sources
            .compile(profile, &snapshot.settings, sources.local(name))
            .map_err(|e| compile_error(&e)),
    }
}

pub(super) fn fixture(name: &ConfigName) -> String {
    #[cfg(all(test, feature = "visual-tests"))]
    if name.to_string() == "direct-only.yaml" {
        return "rules: ['MATCH,DIRECT']\n".into();
    }
    format!(
        r"# Clearway  /  {name}
mixed-port: 8080
mode: rule
allow-lan: false
ipv6: false

proxies:
  - name: Zürich 01
    type: socks5
    server: zurich.example.org
    port: 1080
  - name: Tokyo 02
    type: socks5
    server: tokyo.example.org
    port: 1080

proxy-groups:
  - name: 自动选择
    type: url-test
    proxies: [Zürich 01, Tokyo 02]
    url: https://example.org/connectivity/generate_204
    interval: 300

rules:
  - DOMAIN,download.assets.content-delivery.eu-central-1.production.clearway.example.org,自动选择
  - DOMAIN-SUFFIX,example.org,DIRECT
  - MATCH,自动选择
"
    )
}

fn response(input: &str, kind: Kind) -> DnsResponse {
    let host = input.trim_end_matches('.').to_ascii_lowercase();
    let rcode = if host == "invalid" || host.ends_with(".invalid") {
        3
    } else if host == "servfail.example" {
        2
    } else {
        0
    };
    let mut answers = Vec::new();
    if rcode == 0 && host != "empty.example" {
        let record_type = TYPES.iter().find(|t| t.0 == kind).map_or(0, |t| t.2);
        let data: &[&str] = match kind {
            Kind::A => &[
                "192.0.2.18",
                "192.0.2.42",
                "198.51.100.8",
                "198.51.100.39",
                "203.0.113.12",
                "203.0.113.28",
                "203.0.113.64",
                "203.0.113.99",
            ],
            Kind::Aaaa => &["2001:db8:1::18", "2001:db8:2::42"],
            Kind::Cname => &["edge.example.net."],
            Kind::Https => &["1 . alpn=\"h2,h3\" ipv4hint=192.0.2.18"],
            Kind::Mx => &["10 mx1.example.net.", "20 mx2.example.net."],
            Kind::Ns => &["ns1.example.net.", "ns2.example.net."],
            Kind::Ptr => &["gateway.example.net."],
            Kind::Soa => {
                &["ns1.example.net. hostmaster.example.net. 2026122901 3600 600 86400 300"]
            }
            Kind::Srv => &["0 5 443 edge.example.net."],
            Kind::Svcb => &["1 edge.example.net. port=443"],
            Kind::Txt => &["\"v=spf1 include:example.net -all\""],
        };
        answers.extend(data.iter().map(|value| DnsAnswer {
            name: format!("{host}."),
            record_type,
            ttl_seconds: 300,
            data: (*value).into(),
        }));
    }
    DnsResponse { rcode, answers }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Service, preview::Preview};

    #[tokio::test]
    async fn preview_exit_requires_a_running_core() -> Result<(), Box<dyn std::error::Error>> {
        let mut preview = Preview::new();
        preview
            .execute(crate::bridge::Command::StopCore)
            .await
            .map_err(crate::bridge::CommandError::message)?;
        let (tx, rx) = oneshot::channel();
        preview
            .execute(crate::bridge::Command::Inspect(Inspection::Exit(tx)))
            .await
            .map_err(crate::bridge::CommandError::message)?;
        assert_eq!(rx.await?, Err("请先启动内核"));
        Ok(())
    }

    #[tokio::test]
    async fn effective_yaml_applies_override_then_settings_and_failures_leave_raw_accessible()
    -> Result<(), Box<dyn std::error::Error>> {
        let sources = super::super::fixtures::Sources::default();
        let mut snapshot = Preview::new().snapshot().await;
        let name = snapshot.library[0].name.clone();
        let raw = example(&snapshot, &sources, &name, Source::Raw)?;
        assert!(raw.contains("mixed-port: 8080"));
        snapshot.settings.runtime.mixed_port = 9191_u16.try_into()?;
        snapshot.settings.override_yaml = Some("mixed-port: 7890".into());
        assert_eq!(
            mihomo_config::compiler::mixed_port(&example(
                &snapshot,
                &sources,
                &name,
                Source::Effective
            )?)?
            .get(),
            9191
        );
        snapshot.library[0].mode = mihomo_backend::ProfileMode::ExtractNodes;
        assert!(example(&snapshot, &sources, &name, Source::Effective)?.contains("cn-domains"));
        assert_eq!(example(&snapshot, &sources, &name, Source::Raw)?, raw);
        snapshot.settings.override_yaml = None;
        assert_eq!(
            mihomo_config::compiler::mixed_port(&example(
                &snapshot,
                &sources,
                &name,
                Source::Effective
            )?)?
            .get(),
            9191
        );
        for invalid in ["dns: [private-value", "tun:\n  file-descriptor: 9"] {
            snapshot.settings.override_yaml = Some(invalid.into());
            let error = example(&snapshot, &sources, &name, Source::Effective)
                .err()
                .ok_or("invalid YAML accepted")?;
            assert!(error.contains("原始文件") && !error.contains("private-value"));
            assert_eq!(example(&snapshot, &sources, &name, Source::Raw)?, raw);
        }
        Ok(())
    }

    #[test]
    fn every_dns_kind_has_deterministic_answers_and_negative_cases() -> Result<(), serde_json::Error>
    {
        for (kind, label, code) in TYPES {
            assert_eq!(serde_json::to_value(kind)?, label);
            let result = response("example.org", kind);
            assert_eq!(result, response("EXAMPLE.ORG.", kind));
            assert_eq!(result.rcode, 0);
            assert_eq!(result.answers[0].record_type, code);
            assert_ne!(result.answers[0].data, "");
        }
        for (host, rcode) in [
            ("missing.invalid.", 3),
            ("servfail.example", 2),
            ("empty.example", 0),
        ] {
            let result = response(host, Kind::A);
            assert_eq!(result.rcode, rcode);
            assert_eq!(result.answers, Vec::<DnsAnswer>::new());
        }
        Ok(())
    }
}
