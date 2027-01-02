use std::{
    collections::VecDeque,
    fs,
    sync::{Arc, Mutex, atomic::Ordering::SeqCst},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{StreamExt, stream};
use http::{HeaderMap, HeaderValue, StatusCode};
use mihomo_contract::ipc::Request;
use mihomo_subscription::{SubscriptionUrl, Transport, TransportRequest, TransportResponse};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};

use super::{Fixture, Inet, RAW, WAIT, name, running, state};
use crate::{
    Backend, ConfigError, ConfigName, Error, ErrorCode, Event, MAX_CONFIG_BYTES, ProxyStrategy,
    SourceKind, SubscriptionError, SubscriptionImportOptions as Options,
    SubscriptionOptionsPatch as Patch, SubscriptionSummary, SubscriptionUsage, TransportRoute,
    WinInetBackend,
    lifecycle::{BackendState, CoreState},
    subscriptions::SubscriptionRecord,
    windows::ProxySettings,
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const URL: &str =
    "https://privateUser:privatePass@panel.example/sub&token=privateToken#privateTitle";
const NEW_URL: &str = "https://new.example/sub?key=privateNext";
const ORIGINAL: &[u8] = b"# original\nproxies: [{name: old, type: direct}]\nrules: ['MATCH,old']\n";
const UPDATED: &[u8] = b"proxies: [{name: new, type: direct}]\nrules: ['MATCH,new']\n";

struct Call {
    target: String,
    route: TransportRoute,
    proxy: Option<String>,
    agent: Option<String>,
    timeout: Duration,
    invalid_certs: bool,
}

struct Reply {
    response: mihomo_subscription::Result<TransportResponse>,
    gate: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
}

impl Reply {
    fn body(bytes: &[u8]) -> Self {
        Self::http(StatusCode::OK, HeaderMap::new(), bytes)
    }

    fn http(status: StatusCode, headers: HeaderMap, body: &[u8]) -> Self {
        Self {
            response: Ok(TransportResponse {
                status,
                headers,
                body: stream::iter([Ok(body.to_vec())]).boxed(),
            }),
            gate: None,
        }
    }

    fn provider() -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(
            "subscription-userinfo",
            HeaderValue::from_static("upload=4;download=21679083060.1;total=30000000000;expire=88"),
        );
        headers.insert("profile-update-interval", HeaderValue::from_static("2"));
        headers.insert(
            "profile-web-page-url",
            HeaderValue::from_static("https://home.example/?key=privateHome"),
        );
        headers.insert(
            "content-disposition",
            HeaderValue::from_static("attachment; filename=Provider.yaml"),
        );
        Self::http(StatusCode::OK, headers, ORIGINAL)
    }

    fn blocked(mut self) -> (Self, oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (start, entered) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        self.gate = Some((start, wait));
        (self, entered, release)
    }
}

#[derive(Clone, Default)]
struct Panel {
    replies: Arc<Mutex<VecDeque<Reply>>>,
    calls: Arc<Mutex<Vec<Call>>>,
}

impl Panel {
    fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
        Self {
            replies: Arc::new(Mutex::new(replies.into_iter().collect())),
            ..Self::default()
        }
    }

    fn take_calls(&self) -> TestResult<Vec<Call>> {
        Ok(std::mem::take(
            &mut *self.calls.lock().map_err(|_| "poisoned call log")?,
        ))
    }
}

impl Transport for Panel {
    async fn get(
        &self,
        request: TransportRequest<'_>,
    ) -> mihomo_subscription::Result<TransportResponse> {
        self.calls
            .lock()
            .map_err(|_| SubscriptionError::Transport)?
            .push(Call {
                target: request.url.to_string(),
                route: request.route,
                proxy: request.proxy.map(ToString::to_string),
                agent: request.options.user_agent.clone(),
                timeout: request.options.timeout,
                invalid_certs: request.options.accept_invalid_certs,
            });
        let reply = self
            .replies
            .lock()
            .map_err(|_| SubscriptionError::Transport)?
            .pop_front()
            .ok_or(SubscriptionError::Transport)?;
        if let Some((started, wait)) = reply.gate {
            let _ = started.send(());
            wait.await.map_err(|_| SubscriptionError::Transport)?;
        }
        reply.response
    }
}

async fn import(client: &Backend<Inet>) -> crate::Result<SubscriptionSummary> {
    client
        .import_subscription(&name(), URL, None, Options::default())
        .await
}

fn index(f: &Fixture) -> TestResult<Value> {
    Ok(serde_json::from_slice(&fs::read(
        f.config.data_dir.join("subscriptions.json"),
    )?)?)
}

fn save_index(f: &Fixture, index: &Value) -> TestResult {
    mihomo_config::write_atomic(
        &f.config.data_dir.join("subscriptions.json"),
        &serde_json::to_vec(index)?,
    )?;
    Ok(())
}

fn age_records(f: &Fixture) -> TestResult {
    let mut doc = index(f)?;
    for record in doc["records"]
        .as_object_mut()
        .ok_or("records")?
        .values_mut()
    {
        record["last_updated_unix_ms"] = json!(1);
    }
    save_index(f, &doc)
}

#[tokio::test]
async fn import_round_trip_redaction_and_existing_schema_compatibility() -> TestResult {
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::provider()]));
    b.update_settings(|_, _| {})?;
    let state_path = f.config.data_dir.join("backend-state.json");
    let before = fs::read(&state_path)?;
    let summary = import(&b).await?;
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    assert_eq!(summary.display_name.as_deref(), Some("Provider.yaml"));
    assert_eq!(summary.source_kind, Some(SourceKind::ClashYaml));
    assert_eq!(summary.last_route, Some(TransportRoute::Direct));
    assert_eq!(
        summary.usage,
        Some(SubscriptionUsage {
            upload: 4,
            download: 21_679_083_060,
            total: 30_000_000_000,
            expire: 88
        })
    );
    assert_eq!(
        summary.home_url.as_deref(),
        Some("https://home.example/?key=privateHome")
    );
    assert_eq!(summary.masked_url, "https://***@panel.example/sub?***#***");
    assert_eq!(summary.server_interval_minutes, Some(120));
    assert_eq!(summary.effective_interval_minutes, Some(120));
    assert_eq!(summary.timeout_secs, 20);
    assert_eq!(summary.proxy_strategy, ProxyStrategy::Auto);
    assert!(summary.auto_update && !summary.accept_invalid_certs);
    assert_eq!(summary.revision, 1);
    assert_eq!(fs::read(&state_path)?, before);
    let profile_json = fs::read_to_string(f.config.data_dir.join("profiles/index.json"))?;
    assert!(!profile_json.contains("private"));
    assert_eq!(b.list_profiles()?.len(), 1);
    let doc = index(&f)?;
    let saved = &doc["records"]["work.yaml"];
    assert_eq!(
        saved["url"],
        "https://privateUser:privatePass@panel.example/sub?token=privateToken#privateTitle"
    );
    assert_eq!(saved["source_kind"], "clash_yaml");
    assert_eq!(saved["last_route"], "direct");
    assert_eq!(saved["proxy_strategy"], "auto");
    let record: SubscriptionRecord = serde_json::from_value(saved.clone())?;
    let encoded = serde_json::to_string(&summary)?;
    assert!(!encoded.contains("privateToken"));
    assert!(!format!("{record:?} {summary:?}").contains("private"));
    assert_eq!(
        serde_json::from_str::<SubscriptionSummary>(&encoded)?,
        summary
    );
    assert_eq!(f.open().await.list_subscriptions()?, [summary]);
    let url: SubscriptionUrl = serde_json::from_value(saved["url"].clone())?;
    assert_eq!(url.as_str(), saved["url"]);
    assert_eq!(serde_json::to_value(&url)?, saved["url"]);
    assert!(serde_json::from_value::<SubscriptionUrl>(json!("file:///secret")).is_err());
    Ok(())
}

#[tokio::test]
async fn base64_links_are_stored_as_runnable_yaml_with_trimmed_or_fallback_titles() -> TestResult {
    let f = Fixture::new();
    let encoded = STANDARD
        .encode("trojan://secret@one.example:443#DIRECT\ntrojan://secret@two.example:443#two");
    let b = f.open().await.with_subscription_transport(Panel::new([
        Reply::body(encoded.as_bytes()),
        Reply::body(ORIGINAL),
    ]));
    let summary = b
        .import_subscription(&name(), URL, Some("  Work  "), Options::default())
        .await?;
    assert_eq!(summary.display_name.as_deref(), Some("Work"));
    assert_eq!(summary.source_kind, Some(SourceKind::ShareLinks));
    assert!(summary.next_update_unix_ms.is_none());
    let root = mihomo_config::parse_mapping(&b.read_profile(&name())?)?;
    let staged = mihomo_config::parse_mapping(b.compile_preview(&name())?.as_bytes())?;
    assert_eq!(root["proxies"][0]["name"], "DIRECT-1");
    assert_eq!(
        root["proxy-groups"][0]["proxies"],
        json!(["Auto", "DIRECT", "DIRECT-1", "two"])
    );
    assert_eq!(staged["rules"][7], "MATCH,Proxy");
    assert!(!root.contains_key("mixed-port"));
    let replacement = b
        .import_subscription(
            &name(),
            "https://panel.example/",
            Some("  "),
            Options::default(),
        )
        .await?;
    assert_eq!(replacement.display_name.as_deref(), Some("work.yaml"));
    assert_eq!(replacement.revision, 2);
    Ok(())
}

#[tokio::test]
async fn pasted_nodes_are_local_extractable_and_reversible_without_a_download() -> TestResult {
    use crate::ProfileMode::{ExtractNodes, Preserve};
    let f = Fixture::new();
    let panel = Panel::default();
    let b = f.open().await.with_subscription_transport(panel.clone());
    let links = STANDARD.encode("trojan://secret@one.example:443#PrivateNode");
    let meta = b.import_share_links(&name(), None, links.as_bytes())?;
    assert_eq!(meta.mode, ExtractNodes);
    assert!(!meta.proxy_fragment);
    assert_eq!(meta.display_name, "PrivateNode");
    assert!(!format!("{meta:?}").contains("PrivateNode"));
    assert!(b.profile_library()?[0].1.is_none());
    assert_eq!(b.list_subscriptions()?, []);
    assert!(b.settings()?.active_profile.is_none());
    let raw = b.read_profile(&name())?;
    let root = mihomo_config::parse_mapping(&raw)?;
    assert_eq!(root["proxy-groups"][0]["name"], "Proxy");
    assert!(!root.contains_key("mixed-port"));
    let effective = mihomo_config::parse_mapping(b.compile_preview(&name())?.as_bytes())?;
    assert_eq!(effective["proxy-groups"][0]["name"], "节点选择");
    assert_eq!(effective["proxy-groups"][1]["name"], "自动测速");
    assert!(matches!(
        b.import_share_links(&name(), Some("Other"), links.as_bytes()),
        Err(Error::ProfileExists)
    ));
    b.set_profile_mode(&name(), Preserve).await?;
    assert_eq!(b.read_profile(&name())?, raw);
    assert_eq!(
        mihomo_config::parse_mapping(b.compile_preview(&name())?.as_bytes())?["rules"][7],
        "MATCH,Proxy"
    );
    assert!(panel.take_calls()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_paste_cannot_replace_or_detach_a_subscription() -> TestResult {
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::provider()]));
    let other = f.open().await;
    import(&b).await?;
    let before = b.profile_library()?;
    assert!(matches!(
        other.import_share_links(&name(), None, b"socks://host:1080"),
        Err(Error::ProfileExists)
    ));
    assert!(matches!(
        other.import_share_links(&name(), None, URL.as_bytes()),
        Err(Error::Subscription(SubscriptionError::SubscriptionUrl))
    ));
    assert_eq!(b.profile_library()?, before);
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    assert_eq!(b.due_subscriptions(u64::MAX)?, [name()]);
    Ok(())
}

#[tokio::test]
async fn invalid_input_cannot_contact_provider_or_commit_a_patch() -> TestResult {
    let f = Fixture::new();
    let panel = Panel::new([Reply::provider()]);
    let b = f.open().await.with_subscription_transport(panel.clone());
    for (url, timeout_secs, agent, err) in [
        ("file:///secret", 20, None, SubscriptionError::InvalidUrl),
        (URL, 0, None, SubscriptionError::InvalidTimeout),
        (URL, 301, None, SubscriptionError::InvalidTimeout),
        (
            URL,
            20,
            Some("bad\r\ninjection"),
            SubscriptionError::InvalidHeader,
        ),
    ] {
        let opts = Options {
            timeout_secs,
            user_agent: agent.map(str::to_owned),
            ..Options::default()
        };
        assert!(
            matches!(b.import_subscription(&name(), url, None, opts).await,
            Err(Error::Subscription(error)) if error == err)
        );
    }
    assert_eq!(b.list_profiles()?, []);
    assert_eq!(b.list_subscriptions()?, []);
    assert!(panel.take_calls()?.is_empty());
    let original = import(&b).await?;
    for patch in [
        Patch {
            url: Some("ftp://secret".into()),
            ..Patch::default()
        },
        Patch {
            timeout_secs: Some(0),
            ..Patch::default()
        },
        Patch {
            user_agent: Some(Some("\n".into())),
            ..Patch::default()
        },
    ] {
        assert!(matches!(
            b.update_subscription_options(&name(), patch),
            Err(Error::Subscription(_))
        ));
        assert_eq!(b.get_subscription(&name())?, original);
    }
    let updated = b.update_subscription_options(
        &name(),
        Patch {
            user_agent: Some(Some("agent".into())),
            timeout_secs: Some(300),
            accept_invalid_certs: Some(true),
            auto_update: Some(false),
            proxy_strategy: Some(ProxyStrategy::Direct),
            update_interval_minutes: Some(Some(1)),
            ..Patch::default()
        },
    )?;
    assert_eq!(updated.effective_interval_minutes, Some(15));
    assert!(updated.next_update_unix_ms.is_none());
    let cleared = b.update_subscription_options(
        &name(),
        Patch {
            user_agent: Some(None),
            update_interval_minutes: Some(None),
            auto_update: Some(true),
            ..Patch::default()
        },
    )?;
    assert_eq!(cleared.effective_interval_minutes, Some(120));
    assert!(cleared.user_agent.is_none());
    assert_eq!(cleared.revision, 3);
    Ok(())
}

#[tokio::test]
async fn failures_preserve_bytes_and_last_success_then_recover() -> TestResult {
    let f = Fixture::new();
    let b = f.open().await.with_subscription_transport(Panel::new([
        Reply::provider(),
        Reply::http(StatusCode::PARTIAL_CONTENT, HeaderMap::new(), UPDATED),
        Reply::http(StatusCode::NOT_FOUND, HeaderMap::new(), b"privateBody"),
        Reply::body(b"<html>privateBody"),
        Reply::body(b"proxies: []\nrules: []\ntls: {private: secret}"),
        Reply {
            response: Err(SubscriptionError::Transport),
            gate: None,
        },
        Reply::body(UPDATED),
    ]));
    let first = import(&b).await?;
    let before = b.list_profiles()?;
    for err in [
        SubscriptionError::HttpStatus(206),
        SubscriptionError::HttpStatus(404),
        SubscriptionError::HtmlResponse,
        SubscriptionError::InvalidProfile,
        SubscriptionError::Transport,
    ] {
        assert!(
            matches!(b.refresh_subscription(&name()).await, Err(Error::Subscription(actual)) if actual == err)
        );
        assert_eq!(b.read_profile(&name())?, ORIGINAL);
        assert_eq!(b.list_profiles()?, before);
        let after = f.open().await.get_subscription(&name())?;
        assert_eq!(after.last_error, Some(err.to_string()));
        assert_eq!(
            after,
            SubscriptionSummary {
                last_error: Some(err.to_string()),
                ..first.clone()
            }
        );
    }
    let after = b.refresh_subscription(&name()).await?;
    assert_eq!(b.read_profile(&name())?, UPDATED);
    assert_eq!(after.revision, first.revision + 1);
    assert!(after.last_error.is_none() && after.home_url.is_none() && after.usage.is_none());
    assert_eq!(after.server_interval_minutes, None);
    Ok(())
}

struct Race {
    writer: Backend<Inet>,
    release: oneshot::Sender<()>,
    pending: tokio::task::JoinHandle<crate::Result<SubscriptionSummary>>,
}

impl Race {
    async fn start(f: &Fixture, reply: Reply) -> TestResult<Self> {
        let (blocked, entered, release) = reply.blocked();
        let client = f
            .open()
            .await
            .with_subscription_transport(Panel::new([Reply::provider(), blocked]));
        import(&client).await?;
        let writer = f
            .open()
            .await
            .with_subscription_transport(Panel::new([Reply::provider()]));
        let pending = tokio::spawn(async move { client.refresh_subscription(&name()).await });
        timeout(WAIT, entered).await??;
        for file in [
            "subscriptions.lock",
            "backend.lock",
            "profiles/profiles.lock",
        ] {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(f.config.data_dir.join(file))?
                .try_lock()?;
        }
        Ok(Self {
            writer,
            release,
            pending,
        })
    }

    async fn finish(self) -> TestResult<crate::Result<SubscriptionSummary>> {
        self.release.send(()).map_err(|()| "refresh cancelled")?;
        Ok(timeout(WAIT, self.pending).await??)
    }
}

#[tokio::test]
async fn deletion_during_download_never_resurrects_profile_or_record() -> TestResult {
    let f = Fixture::new();
    let race = Race::start(&f, Reply::body(UPDATED)).await?;
    race.writer.delete_profile(&name()).await?;
    assert!(matches!(
        race.finish().await?,
        Err(Error::StaleSubscription)
    ));
    let b = f.open().await;
    assert_eq!(b.list_profiles()?, []);
    assert_eq!(b.list_subscriptions()?, []);
    assert!(matches!(
        b.get_subscription(&name()),
        Err(Error::NoSubscription)
    ));
    assert!(matches!(
        b.refresh_subscription(&name()).await,
        Err(Error::NoSubscription)
    ));
    Ok(())
}

#[tokio::test]
async fn identical_delete_and_reimport_still_invalidates_old_download() -> TestResult {
    let f = Fixture::new();
    let race = Race::start(&f, Reply::body(UPDATED)).await?;
    race.writer.delete_profile(&name()).await?;
    let replacement = import(&race.writer).await?;
    assert!(replacement.revision > 1);
    assert!(matches!(
        race.finish().await?,
        Err(Error::StaleSubscription)
    ));
    let b = f.open().await;
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    assert_eq!(b.get_subscription(&name())?, replacement);
    Ok(())
}

#[tokio::test]
async fn concurrent_manual_edit_wins_but_rename_survives_a_refresh() -> TestResult {
    let f = Fixture::new();
    let race = Race::start(&f, Reply::body(UPDATED)).await?;
    race.writer.import_profile(&name(), "Manual", RAW)?;
    assert!(matches!(
        race.finish().await?,
        Err(Error::StaleSubscription)
    ));
    assert_eq!(f.open().await.read_profile(&name())?, RAW);

    let race = Race::start(&f, Reply::body(UPDATED)).await?;
    race.writer.rename_profile(&name(), "Edited title")?;
    let after = race.finish().await??;
    assert_eq!(after.display_name.as_deref(), Some("Edited title"));
    assert_eq!(f.open().await.read_profile(&name())?, UPDATED);
    Ok(())
}

#[tokio::test]
async fn concurrent_option_change_invalidates_success_and_late_failure() -> TestResult {
    for (url, failed) in [(Some(NEW_URL), false), (None, false), (Some(NEW_URL), true)] {
        let f = Fixture::new();
        let race = Race::start(
            &f,
            Reply::body(if failed { b"<html>failed" } else { UPDATED }),
        )
        .await?;
        let change = race.writer.update_subscription_options(
            &name(),
            Patch {
                url: url.map(String::from),
                timeout_secs: Some(45),
                ..Patch::default()
            },
        )?;
        let result = race.finish().await?;
        if failed {
            assert!(matches!(
                result,
                Err(Error::Subscription(SubscriptionError::HtmlResponse))
            ));
        } else {
            assert!(matches!(result, Err(Error::StaleSubscription)));
        }
        let panel = Panel::new([Reply::body(UPDATED)]);
        let b = f.open().await.with_subscription_transport(panel.clone());
        assert_eq!(b.get_subscription(&name())?, change);
        assert_eq!(b.read_profile(&name())?, ORIGINAL);
        assert_eq!(change.revision, 2);
        assert!(change.last_error.is_none());
        b.refresh_subscription(&name()).await?;
        let calls = panel.take_calls()?;
        if url.is_some() {
            assert_eq!(calls[0].target, NEW_URL);
        }
        assert_eq!(calls[0].timeout, Duration::from_secs(45));
    }
    Ok(())
}

#[tokio::test]
async fn only_first_concurrent_success_can_commit_even_if_digest_stays_the_same() -> TestResult {
    let f = Fixture::new();
    let race = Race::start(&f, Reply::body(UPDATED)).await?;
    let winner = race.writer.refresh_subscription(&name()).await?;
    assert!(matches!(
        race.finish().await?,
        Err(Error::StaleSubscription)
    ));
    assert_eq!(f.open().await.get_subscription(&name())?, winner);
    Ok(())
}

#[tokio::test]
async fn reload_only_the_active_running_profile_and_preserve_saved_profile_on_rejection()
-> TestResult {
    let f = Fixture::new();
    let b = f.open().await.with_subscription_transport(Panel::new([
        Reply::body(ORIGINAL),
        Reply::body(UPDATED),
        Reply::body(ORIGINAL),
        Reply::body(UPDATED),
        Reply::body(ORIGINAL),
        Reply::body(UPDATED),
    ]));
    let reload = Request::Reload { config: name() };
    import(&b).await?;
    b.refresh_subscription(&name()).await?;
    assert_eq!(f.service.count(&reload), 0);
    assert_eq!(f.service.count(&Request::Status), 2);
    b.start_profile(&name()).await?;
    import(&b).await?;
    assert_eq!(f.service.count(&reload), 1);
    let outcomes = b.refresh_all_subscriptions().await?;
    assert!(outcomes[0].reloaded);
    assert!(outcomes[0].error.is_none());
    assert_eq!(f.service.count(&reload), 2);
    assert_eq!(
        fs::read_to_string(f.config.inbox_dir.join(name()))?,
        b.compile_preview(&name())?
    );
    f.service.change(CoreState::Stopped);
    b.refresh_subscription(&name()).await?;
    assert_eq!(f.service.count(&reload), 2);

    f.service.change(running(99));
    f.service.reject_reload.store(true, SeqCst);
    assert!(matches!(b.refresh_subscription(&name()).await,
        Err(Error::SubscriptionReload(error)) if matches!(*error, Error::Service(ErrorCode::InvalidConfig))));
    assert_eq!(b.service_status().await?.core, Some(running(99)));
    assert_eq!(b.read_profile(&name())?, UPDATED);
    assert_eq!(b.get_subscription(&name())?.revision, 6);
    assert_eq!(f.service.count(&reload), 3);
    assert_eq!(f.service.count(&Request::Stop), 0);
    Ok(())
}

#[tokio::test]
async fn discover_confirmed_core_and_live_wininet_proxies_and_forward_options() -> TestResult {
    let f = Fixture::new();
    let panel = Panel::new((0..5).map(|_| Reply::body(ORIGINAL)));
    let b = f.open().await.with_subscription_transport(panel.clone());
    let proxy = |proxy_strategy| Options {
        proxy_strategy,
        timeout_secs: 7,
        user_agent: Some("agent/1".into()),
        accept_invalid_certs: true,
        ..Options::default()
    };
    for strategy in [ProxyStrategy::LocalCore, ProxyStrategy::System] {
        assert!(matches!(
            b.import_subscription(&name(), URL, None, proxy(strategy))
                .await,
            Err(Error::Subscription(SubscriptionError::InvalidProxy))
        ));
    }
    b.import_profile(&name(), "Local", RAW)?;
    b.start_profile(&name()).await?;
    b.update_settings(|runtime, _| runtime.mixed_port = std::num::NonZeroU16::MIN)?;
    let other: ConfigName = "remote.yaml".parse()?;
    b.import_subscription(&other, URL, None, proxy(ProxyStrategy::LocalCore))
        .await?;
    let calls = panel.take_calls()?;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].proxy.as_deref(), Some("http://127.0.0.1:7890/"));
    assert_eq!(calls[0].route, TransportRoute::LocalCore);
    assert_eq!(calls[0].agent.as_deref(), Some("agent/1"));
    assert!(calls[0].invalid_certs);
    assert_eq!(calls[0].timeout, Duration::from_secs(7));
    b.update_subscription_options(
        &other,
        Patch {
            proxy_strategy: Some(ProxyStrategy::System),
            ..Patch::default()
        },
    )?;
    for (server, expected) in [
        ("cache:3128", "http://cache:3128/"),
        ("http://cache:3129", "http://cache:3129/"),
        (
            "http=left:80; HTTPS = right:8443; socks=other:90",
            "http://right:8443/",
        ),
        ("ftp=skip:3;http=left:80", "http://left/"),
    ] {
        f.inet.clone().apply(
            None,
            &ProxySettings {
                flags: 3,
                server: Some(server.into()),
                ..f.inet.current()
            },
        )?;
        assert_eq!(
            b.refresh_subscription(&other).await?.last_route,
            Some(TransportRoute::System)
        );
        let calls = panel.take_calls()?;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].proxy.as_deref(), Some(expected));
    }
    assert_eq!(f.service.count(&Request::Reload { config: other }), 0);
    Ok(())
}

#[tokio::test]
async fn due_batch_uses_server_hint_floor_and_isolates_failed_source() -> TestResult {
    let f = Fixture::new();
    let a: ConfigName = "a.yaml".parse()?;
    let off: ConfigName = "off.yaml".parse()?;
    let manual: ConfigName = "manual.yaml".parse()?;
    let panel = Panel::new([
        Reply::provider(),
        Reply::provider(),
        Reply::provider(),
        Reply::body(ORIGINAL),
        Reply::http(StatusCode::NOT_FOUND, HeaderMap::new(), b"privateBody"),
        Reply::body(UPDATED),
    ]);
    let b = f.open().await.with_subscription_transport(panel.clone());
    let hint = b
        .import_subscription(&a, URL, None, Options::default())
        .await?;
    let first = b
        .import_subscription(
            &name(),
            NEW_URL,
            None,
            Options {
                update_interval_minutes: Some(3),
                ..Options::default()
            },
        )
        .await?;
    b.import_subscription(
        &off,
        URL,
        None,
        Options {
            auto_update: false,
            ..Options::default()
        },
    )
    .await?;
    b.import_subscription(&manual, URL, None, Options::default())
        .await?;
    assert_eq!(first.effective_interval_minutes, Some(15));
    assert_eq!(hint.effective_interval_minutes, Some(120));
    let deadline = first.next_update_unix_ms.ok_or("missing deadline")?;
    assert_eq!(
        deadline,
        first.last_updated_unix_ms.ok_or("missing timestamp")? + 900_000
    );
    assert_eq!(b.due_subscriptions(deadline - 1)?, []);
    assert_eq!(b.due_subscriptions(deadline)?, [name()]);
    assert_eq!(b.due_subscriptions(u64::MAX)?, [a.clone(), name()]);
    assert_eq!(b.refresh_due_subscriptions().await?, []);
    assert_eq!(panel.take_calls()?.len(), 4);
    age_records(&f)?;
    b.start_profile(&name()).await?;
    let results = b.refresh_due_subscriptions().await?;
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].config, a);
    assert_eq!(
        results[0].error,
        Some(SubscriptionError::HttpStatus(404).to_string())
    );
    assert!(!results[0].reloaded);
    assert_eq!(results[0].summary, Some(b.get_subscription(&a)?));
    assert_eq!(b.read_profile(&a)?, ORIGINAL);
    assert_eq!(results[1].config, name());
    assert!(results[1].error.is_none() && results[1].reloaded);
    assert_eq!(b.read_profile(&name())?, UPDATED);
    assert_eq!(panel.take_calls()?.len(), 2);
    assert_eq!(b.due_subscriptions(deadline - 1)?, [a]);
    assert_eq!(b.get_subscription(&off)?.revision, 1);
    assert_eq!(b.get_subscription(&manual)?.revision, 1);
    Ok(())
}

#[tokio::test]
async fn disabling_queued_source_prevents_automatic_fetch() -> TestResult {
    let f = Fixture::new();
    let (blocked, entered, release) = Reply::body(UPDATED).blocked();
    let (third, third_started, finish_third) = Reply::body(UPDATED).blocked();
    let panel = Panel::new([
        Reply::provider(),
        Reply::provider(),
        Reply::provider(),
        Reply::provider(),
        blocked,
        Reply::body(UPDATED),
        third,
    ]);
    let client = f.open().await.with_subscription_transport(panel.clone());
    for key in ["a.yaml", "b.yaml", "c.yaml"] {
        client
            .import_subscription(&key.parse()?, URL, None, Options::default())
            .await?;
    }
    import(&client).await?;
    age_records(&f)?;
    let task = tokio::spawn(async move { client.refresh_due_subscriptions().await });
    timeout(WAIT, entered).await??;
    timeout(WAIT, third_started).await??;
    // b finished downloading. It must wait for a to commit, and work.yaml
    // must still be queued outside the bounded download window.
    assert_eq!(f.open().await.read_profile(&"b.yaml".parse()?)?, ORIGINAL);
    assert_eq!(panel.take_calls()?.len(), 7);
    f.open().await.update_subscription_options(
        &name(),
        Patch {
            auto_update: Some(false),
            ..Patch::default()
        },
    )?;
    finish_third.send(()).map_err(|()| "third cancelled")?;
    release.send(()).map_err(|()| "refresh cancelled")?;
    let outcomes = timeout(WAIT, task).await???;
    assert!(outcomes.iter().all(|o| o.error.is_none()));
    assert_eq!(
        outcomes
            .iter()
            .map(|o| o.config.as_str())
            .collect::<Vec<_>>(),
        ["a.yaml", "b.yaml", "c.yaml"]
    );
    assert!(panel.take_calls()?.is_empty());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn external_schedule_preserves_watchdog_without_competing_refreshes() -> TestResult {
    let f = Fixture::new();
    let panel = Panel::new([Reply::provider(), Reply::body(UPDATED)]);
    let mut backend = f.open().await.with_subscription_transport(panel.clone());
    import(&backend).await?;
    age_records(&f)?;
    backend.start_profile(&name()).await?;
    let (tx, rx) = mpsc::channel(4);
    let mut states = backend.backend_state();
    backend.start_injected_monitor(rx, false)?;
    state(&mut states, BackendState::Ready).await;
    tokio::time::advance(Duration::from_secs(120)).await;
    assert_eq!(panel.take_calls()?.len(), 1);
    let outcomes = backend.refresh_due_subscriptions().await?;
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].reloaded);
    assert_eq!(backend.read_profile(&name())?, UPDATED);
    assert_eq!(panel.take_calls()?.len(), 1);
    tx.send(Event::Suspended).await?;
    state(&mut states, BackendState::Suspended).await;
    backend.shutdown(false).await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn monitor_rechecks_after_a_minute_and_shutdown_drops_pending_download() -> TestResult {
    let f = Fixture::new();
    let (blocked, entered, release) = Reply::body(UPDATED).blocked();
    let panel = Panel::new([Reply::provider(), Reply::body(b"<html>fail"), blocked]);
    let mut b = f.open().await.with_subscription_transport(panel.clone());
    import(&b).await?;
    age_records(&f)?;
    b.start_profile(&name()).await?;
    let (tx, rx) = mpsc::channel(4);
    let mut states = b.backend_state();
    b.start_monitor_with(rx)?;
    state(&mut states, BackendState::Ready).await;
    assert_eq!(
        b.get_subscription(&name())?.last_error,
        Some(SubscriptionError::HtmlResponse.to_string())
    );
    assert_eq!(panel.take_calls()?.len(), 2);
    tokio::time::advance(Duration::from_secs(60)).await;
    timeout(WAIT, entered).await??;
    tx.send(Event::Suspended).await?;
    state(&mut states, BackendState::Suspended).await;
    assert_eq!(b.system_proxy_status()?.current, f.inet.current());
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    timeout(WAIT, b.shutdown(false)).await??;
    assert!(release.is_closed());
    assert_eq!(panel.take_calls()?.len(), 1);
    assert_eq!(f.open().await.read_profile(&name())?, ORIGINAL);
    Ok(())
}

#[tokio::test]
async fn malformed_or_oversize_subscription_storage_fails_closed_without_leaks() -> TestResult {
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::provider()]));
    import(&b).await?;
    let mut bad_message = index(&f)?;
    bad_message["records"]["work.yaml"]["last_error"] = json!(URL);
    save_index(&f, &bad_message)?;
    assert_eq!(b.get_subscription(&name())?.last_error, None);
    for (key, value) in [
        ("privateUnknownKey", json!(1)),
        ("config", json!("wrong.yaml")),
        ("url", json!("file:///privateUrl")),
        ("proxy_strategy", json!("privateStrategy")),
        ("timeout_secs", json!(999)),
        (
            "usage",
            json!({"upload":0,"download":0,"total":0,"expire":0,"private":1}),
        ),
    ] {
        let mut doc = index(&f)?;
        let backup = doc.clone();
        doc["records"]["work.yaml"][key] = value;
        save_index(&f, &doc)?;
        let err = b
            .list_subscriptions()
            .err()
            .ok_or("invalid index accepted")?;
        assert!(matches!(err, Error::Config(ConfigError::CorruptStore)));
        assert!(!format!("{err} {err:?}").contains("private"));
        save_index(&f, &backup)?;
    }
    let path = f.config.data_dir.join("subscriptions.json");
    fs::File::create(path)?.set_len(MAX_CONFIG_BYTES as u64 + 1)?;
    assert!(matches!(
        b.list_subscriptions(),
        Err(Error::Config(ConfigError::TooLarge))
    ));
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    Ok(())
}

#[tokio::test]
async fn interrupted_publication_recovers_only_the_matching_committed_profile() -> TestResult {
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::provider(), Reply::body(UPDATED)]));
    let before = import(&b).await?;
    let local = "append-rules: [kept-across-recovery]";
    b.set_profile_override(&name(), Some(local), None).await?;
    let old_index = index(&f)?;
    let after = b.refresh_subscription(&name()).await?;
    let new_index = index(&f)?;
    let meta = b.list_profiles()?.pop().ok_or("missing profile")?;
    let pending = f.config.data_dir.join("subscriptions.pending");
    let intent =
        json!({"config":name(), "expected":[meta.sha256,meta.display_name],"next":new_index});
    save_index(&f, &old_index)?;
    for (key, value) in [
        ("mode", json!("extract_nodes")),
        ("proxy_fragment", json!(true)),
    ] {
        let mut stale = intent.clone();
        stale[key] = value;
        mihomo_config::write_atomic(&pending, &serde_json::to_vec(&stale)?)?;
        assert_eq!(b.get_subscription(&name())?, before);
        assert!(!pending.exists());
    }
    mihomo_config::write_atomic(&pending, &serde_json::to_vec(&intent)?)?;
    let recovered = f.open().await;
    assert_eq!(
        recovered.profile_override(&name())?.1.as_deref(),
        Some(local)
    );
    assert_eq!(recovered.get_subscription(&name())?, after);
    assert!(!pending.exists());

    b.import_profile(&name(), "Provider.yaml", ORIGINAL)?;
    save_index(&f, &old_index)?;
    mihomo_config::write_atomic(&pending, &serde_json::to_vec(&intent)?)?;
    assert_eq!(b.get_subscription(&name())?, before);
    assert!(!pending.exists());
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    Ok(())
}

const FRAGMENT: &[u8] = b"\xef\xbb\xbf# untouched\r\nproxies: [{name: Edge, type: socks5, server: 192.0.2.1, port: 1080}]\r\n";

#[tokio::test]
async fn mode_switches_keep_source_and_reload_only_the_running_profile() -> TestResult {
    use crate::ProfileMode::{ExtractNodes, Preserve};
    let f = Fixture::new();
    let panel = Panel::new([
        Reply::body(FRAGMENT),
        Reply::body(FRAGMENT),
        Reply::body(ORIGINAL),
    ]);
    let b = f.open().await.with_subscription_transport(panel.clone());
    let opts = Options {
        mode: ExtractNodes,
        ..Options::default()
    };
    b.import_subscription(&name(), URL, None, opts).await?;
    let original = b.list_profiles()?.remove(0);
    assert_eq!(original.mode, ExtractNodes);
    assert!(original.proxy_fragment);
    assert_eq!(b.read_profile(&name())?, FRAGMENT);
    assert!(b.compile_preview(&name())?.contains("cn-domains"));
    let reload = Request::Reload { config: name() };
    let preserved = b.set_profile_mode(&name(), Preserve).await?;
    assert_eq!(original.sha256, preserved.sha256);
    assert_eq!(f.service.count(&Request::Status), 2);
    assert!(b.compile_preview(&name())?.contains("MATCH,Proxy"));
    b.start_profile(&name()).await?;
    b.set_profile_mode(&name(), ExtractNodes).await?;
    b.set_profile_mode(&name(), ExtractNodes).await?;
    assert_eq!(f.service.count(&reload), 1);
    assert_eq!(
        fs::read_to_string(f.config.inbox_dir.join(name()))?,
        b.compile_preview(&name())?
    );
    assert_eq!(panel.take_calls()?.len(), 1);
    b.refresh_subscription(&name()).await?;
    assert_eq!(b.list_profiles()?[0].mode, ExtractNodes);
    assert_eq!(f.service.count(&reload), 2);
    assert!(matches!(
        b.refresh_subscription(&name()).await,
        Err(Error::Subscription(SubscriptionError::EmptyNodes))
    ));
    assert_eq!(b.read_profile(&name())?, FRAGMENT);
    assert_eq!(f.service.count(&reload), 2);
    f.service.change(CoreState::Stopped);
    b.set_profile_mode(&name(), Preserve).await?;
    assert_eq!(f.service.count(&reload), 2);
    assert_eq!(b.read_profile(&name())?, FRAGMENT);
    Ok(())
}

#[tokio::test]
async fn local_mode_switch_rejects_empty_nodes_and_preserves_index_on_error() -> TestResult {
    use crate::ProfileMode::{ExtractNodes, Preserve};
    let f = Fixture::new();
    let b = f.open().await;
    let before = b.import_profile(&name(), "Local", RAW)?;
    assert!(matches!(
        b.set_profile_mode(&name(), ExtractNodes).await,
        Err(Error::Config(ConfigError::NoProxies))
    ));
    assert_eq!(b.list_profiles()?, [before]);
    let local = b.import_profile_with_mode(&name(), "Local", FRAGMENT, ExtractNodes)?;
    assert!(!local.proxy_fragment);
    b.set_override_yaml(Some("mixed-port: 9191".into()))?;
    b.start_profile(&name()).await?;
    b.set_override_yaml(Some("hosts: {example.org: 127.0.0.1}".into()))?;
    assert!(b.compile_preview(&name())?.contains("cn-domains"));
    f.service.reject_reload.store(true, SeqCst);
    assert!(matches!(
        b.set_profile_mode(&name(), Preserve).await,
        Err(Error::ProfileReload(_))
    ));
    assert_eq!(b.list_profiles()?[0].mode, Preserve);
    assert!(!b.compile_preview(&name())?.contains("proxy-groups"));
    assert_eq!(b.read_profile(&name())?, FRAGMENT);
    Ok(())
}

#[tokio::test]
async fn mode_change_during_network_io_invalidates_the_download() -> TestResult {
    let f = Fixture::new();
    let (blocked, entered, release) = Reply::body(UPDATED).blocked();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::body(FRAGMENT), blocked]));
    import(&b).await?;
    let pending = tokio::spawn(async move { b.refresh_subscription(&name()).await });
    timeout(WAIT, entered).await??;
    let writer = f.open().await;
    writer
        .set_profile_mode(&name(), crate::ProfileMode::ExtractNodes)
        .await?;
    release.send(()).map_err(|()| "refresh cancelled")?;
    assert!(matches!(
        timeout(WAIT, pending).await??,
        Err(Error::StaleSubscription)
    ));
    assert_eq!(writer.read_profile(&name())?, FRAGMENT);
    Ok(())
}

#[tokio::test]
async fn missing_start_reply_does_not_allow_deleting_a_running_profile() -> TestResult {
    let f = Fixture::new();
    let b = f.open().await;
    b.import_profile(&name(), "work", RAW)?;
    f.service.lose_reply.store(true, SeqCst);
    assert!(matches!(
        b.start_profile(&name()).await,
        Err(Error::Ambiguous(_))
    ));
    assert!(matches!(b.delete_profile(&name()).await, Err(Error::Busy)));
    assert_eq!(b.read_profile(&name())?, RAW);
    assert_eq!(f.service.count(&Request::Start { config: name() }), 1);
    Ok(())
}

#[tokio::test]
async fn local_replacement_detaches_the_old_schedule() -> TestResult {
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::provider()]));
    import(&b).await?;
    assert_eq!(b.due_subscriptions(u64::MAX)?, [name()]);
    let before = b.profile_library()?;
    assert!(before[0].1.is_some());
    assert!(b.import_profile(&name(), "Invalid", b"x: [").is_err());
    assert_eq!(b.profile_library()?, before);
    b.import_profile(&name(), "Manual", RAW)?;
    assert!(b.profile_library()?[0].1.is_none());
    assert_eq!(b.due_subscriptions(u64::MAX)?, []);
    assert_eq!(b.list_subscriptions()?, []);
    assert_eq!(b.read_profile(&name())?, RAW);
    Ok(())
}

#[tokio::test]
async fn mode_retry_after_rejection_only_skips_an_applied_recipe() -> TestResult {
    use crate::ProfileMode::ExtractNodes;
    let f = Fixture::new();
    let b = f.open().await;
    b.import_profile(&name(), "Local", FRAGMENT)?;
    b.start_profile(&name()).await?;
    f.service.reject_reload.store(true, SeqCst);
    assert!(matches!(
        b.set_profile_mode(&name(), ExtractNodes).await,
        Err(Error::ProfileReload(_))
    ));
    f.service.reject_reload.store(false, SeqCst);
    b.set_profile_mode(&name(), ExtractNodes).await?;
    b.set_profile_mode(&name(), ExtractNodes).await?;
    assert_eq!(f.service.count(&Request::Reload { config: name() }), 2);
    Ok(())
}

#[tokio::test]
async fn watchdog_confirms_new_port_after_a_lost_reload_reply() -> TestResult {
    let f = Fixture::new();
    let mut b = f.start().await;
    b.update_settings(|r, _| r.mixed_port = std::num::NonZeroU16::new(17891).unwrap())?;
    f.service.lose_reply.store(true, SeqCst);
    assert!(matches!(
        b.reload_profile(&name()).await,
        Err(Error::Ambiguous(_))
    ));
    assert_ne!(f.inet.current().server.as_deref(), Some("127.0.0.1:7890"));
    let (_tx, rx) = mpsc::channel(4);
    let mut states = b.backend_state();
    b.start_injected_monitor(rx, false)?;
    state(&mut states, BackendState::Ready).await;
    assert_eq!(f.inet.current().server.as_deref(), Some("127.0.0.1:17891"));
    assert_eq!(b.settings()?.active_port.unwrap().get(), 17891);
    assert_eq!(f.service.count(&Request::Reload { config: name() }), 1);
    b.shutdown(false).await?;
    Ok(())
}

#[tokio::test]
async fn scheduled_download_survives_interrupted_wait_and_rechecks_before_commit() -> TestResult {
    let f = Fixture::new();
    let (blocked, started, release) = Reply::body(UPDATED).blocked();
    let panel = Panel::new([Reply::provider(), blocked]);
    let b = f.open().await.with_subscription_transport(panel.clone());
    let original = import(&b).await?;
    let mut batch = b.scheduled_batch(u64::MAX)?;
    tokio::select! {
        _ = batch.ready() => return Err("blocked download reported ready".into()),
        result = timeout(WAIT, started) => result??,
    }
    release
        .send(())
        .map_err(|()| "interrupted wait cancelled the download")?;
    assert!(timeout(WAIT, batch.ready()).await?);
    assert!(batch.ready().await);
    assert_eq!(b.get_subscription(&name())?, original);
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    b.import_profile(&name(), "Manual", RAW)?;
    let rejected = batch.commit_next().await.ok_or("missing result")?;
    assert!(rejected.error.is_some());
    assert!(!rejected.reloaded);
    assert!(!batch.ready().await);
    assert!(batch.commit_next().await.is_none());
    assert_eq!(b.read_profile(&name())?, RAW);
    assert_eq!(b.list_subscriptions()?, []);
    assert_eq!(panel.take_calls()?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn scheduled_results_from_a_replaced_url_leave_the_new_summary_clean() -> TestResult {
    use crate::SubscriptionRefreshIssue as Issue;
    for (reply, issue) in [
        (Reply::body(UPDATED), Issue::Stale),
        (
            Reply::body(b"<html>failed"),
            Issue::Download(SubscriptionError::HtmlResponse),
        ),
    ] {
        let f = Fixture::new();
        let b = f
            .open()
            .await
            .with_subscription_transport(Panel::new([Reply::provider(), reply]));
        import(&b).await?;
        let mut batch = b.scheduled_batch(u64::MAX)?;
        assert!(batch.ready().await);
        let patch = Patch {
            url: Some(NEW_URL.into()),
            ..Patch::default()
        };
        b.edit_profile(&name(), None, None, Some(patch)).await?;
        let edited = b.get_subscription(&name())?;
        let outcome = batch
            .commit_next()
            .await
            .ok_or("missing scheduled result")?;
        assert_eq!(outcome.issue(), Some(issue));
        assert_eq!(edited.last_issue(), None);
        assert_eq!(outcome.summary.as_ref(), Some(&edited));
        assert_eq!(b.get_subscription(&name())?, edited);
        assert_eq!(b.read_profile(&name())?, ORIGINAL);
    }
    Ok(())
}

#[tokio::test]
async fn completed_download_cannot_publish_after_session_shutdown() -> TestResult {
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::provider(), Reply::body(UPDATED)]));
    let original = import(&b).await?;
    let mut batch = b.scheduled_batch(u64::MAX)?;
    assert!(batch.ready().await);
    b.shutdown(false).await?;
    assert!(batch.commit_next().await.is_none());
    let reopened = f.open().await;
    assert_eq!(reopened.read_profile(&name())?, ORIGINAL);
    assert_eq!(reopened.get_subscription(&name())?, original);
    Ok(())
}

#[tokio::test]
async fn lost_start_reply_does_not_skip_a_live_mode_edit() -> TestResult {
    let f = Fixture::new();
    let b = f.open().await;
    b.import_profile(&name(), "Work", FRAGMENT)?;
    f.service.lose_reply.store(true, SeqCst);
    assert!(matches!(
        b.start_profile(&name()).await,
        Err(Error::Ambiguous(_))
    ));
    assert!(b.settings()?.active_profile.is_none());
    b.set_profile_mode(&name(), crate::ProfileMode::ExtractNodes)
        .await?;
    assert_eq!(f.service.count(&Request::Reload { config: name() }), 1);
    assert_eq!(b.settings()?.active_profile.as_ref(), Some(&name()));
    Ok(())
}

#[tokio::test]
async fn lost_start_reply_does_not_skip_a_subscription_reload() -> TestResult {
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::provider(), Reply::body(UPDATED)]));
    import(&b).await?;
    f.service.lose_reply.store(true, SeqCst);
    assert!(matches!(
        b.start_profile(&name()).await,
        Err(Error::Ambiguous(_))
    ));
    let results = b.refresh_all_subscriptions().await?;
    assert!(results[0].reloaded);
    assert_eq!(f.service.count(&Request::Reload { config: name() }), 1);
    Ok(())
}

#[tokio::test]
async fn interrupted_deletion_repairs_selection_before_settings_are_read() -> TestResult {
    let f = Fixture::new();
    let b = f.start().await;
    b.stop_core().await?;
    let pending = f.config.data_dir.join("subscriptions.pending");
    let intent =
        json!({"config":name(),"expected":null,"next":{"deleted_revision":0,"records":{}}});
    // Crash before deletion must leave both the selection and source intact.
    mihomo_config::write_atomic(&pending, &serde_json::to_vec(&intent)?)?;
    assert_eq!(
        f.open().await.settings()?.active_profile.as_ref(),
        Some(&name())
    );
    assert!(!pending.exists());
    // Crash after the profile commit must finish clearing both fields.
    mihomo_config::write_atomic(&pending, &serde_json::to_vec(&intent)?)?;
    b.data.profiles.delete(&name())?;
    let recovered = f.open().await.settings()?;
    assert!(recovered.active_profile.is_none());
    assert!(recovered.active_port.is_none());
    assert!(recovered.system_proxy_enabled);
    assert!(!pending.exists());
    assert!(b.settings()?.active_profile.is_none());
    Ok(())
}

#[tokio::test]
async fn url_only_edit_keeps_downloaded_profile_until_explicit_refresh() -> TestResult {
    let f = Fixture::new();
    let panel = Panel::new([
        Reply::provider(),
        Reply::body(b"<html>failed"),
        Reply::body(UPDATED),
    ]);
    let b = f.open().await.with_subscription_transport(panel.clone());
    let initial = import(&b).await?;
    b.start_profile(&name()).await?;
    assert!(matches!(
        b.refresh_subscription(&name()).await,
        Err(Error::Subscription(SubscriptionError::HtmlResponse))
    ));
    let failed = b.get_subscription(&name())?;
    assert!(failed.usage.is_some() && failed.last_error.is_some());
    assert_eq!(panel.take_calls()?.len(), 2);
    let patch = |url: &str| {
        Some(Patch {
            url: Some(url.into()),
            ..Patch::default()
        })
    };
    let before = b.profile_library()?;
    assert!(matches!(
        b.edit_profile(&name(), Some("Bad"), None, patch("ftp://example.org"))
            .await,
        Err(Error::Subscription(SubscriptionError::InvalidUrl))
    ));
    assert_eq!(b.profile_library()?, before);
    // The parser normalizes the legacy ampersand query separator.
    b.edit_profile(&name(), None, None, patch(&URL.replace('&', "?")))
        .await?;
    let unchanged = b.get_subscription(&name())?;
    assert_eq!(
        unchanged,
        SubscriptionSummary {
            revision: failed.revision + 1,
            ..failed
        }
    );
    b.edit_profile(
        &name(),
        None,
        None,
        patch(&URL.replace("privateToken", "otherToken")),
    )
    .await?;
    let rotated = b.get_subscription(&name())?;
    assert_eq!(rotated.masked_url, initial.masked_url);
    assert_eq!(rotated.revision, initial.revision + 2);
    assert!(rotated.usage.is_none() && rotated.home_url.is_none());
    assert!(rotated.last_route.is_none() && rotated.last_issue().is_none());
    assert!(rotated.server_interval_minutes.is_none() && rotated.next_update_unix_ms.is_none());
    assert_eq!(rotated.source_kind, initial.source_kind);
    assert_eq!(rotated.last_updated_unix_ms, initial.last_updated_unix_ms);
    b.edit_profile(&name(), None, None, patch(NEW_URL)).await?;
    assert_eq!(
        b.get_subscription(&name())?.masked_url,
        "https://new.example/sub?***"
    );
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    assert!(panel.take_calls()?.is_empty());
    let reload = Request::Reload { config: name() };
    assert_eq!(f.service.count(&reload), 0);
    b.refresh_subscription(&name()).await?;
    let calls = panel.take_calls()?;
    assert_eq!(calls.len(), 1);
    assert_eq!(
        SubscriptionUrl::parse(&calls[0].target)?,
        SubscriptionUrl::parse(NEW_URL)?
    );
    assert_eq!(b.read_profile(&name())?, UPDATED);
    assert_eq!(f.service.count(&reload), 1);
    Ok(())
}

#[tokio::test]
async fn composite_edit_validates_before_writing_and_publishes_before_reload() -> TestResult {
    use crate::ProfileMode::ExtractNodes;
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::body(FRAGMENT)]));
    import(&b).await?;
    b.start_profile(&name()).await?;
    let before = b.profile_library()?;
    let bad = Patch {
        timeout_secs: Some(0),
        ..Patch::default()
    };
    assert!(matches!(
        b.edit_profile(&name(), Some("Changed"), Some(ExtractNodes), Some(bad))
            .await,
        Err(Error::Subscription(SubscriptionError::InvalidTimeout))
    ));
    assert_eq!(b.profile_library()?, before);
    let reload = Request::Reload { config: name() };
    assert_eq!(f.service.count(&reload), 0);
    f.service.reject_reload.store(true, SeqCst);
    let patch = Patch {
        url: Some(NEW_URL.into()),
        timeout_secs: Some(45),
        ..Patch::default()
    };
    assert!(matches!(
        b.edit_profile(&name(), Some("Changed"), Some(ExtractNodes), Some(patch))
            .await,
        Err(Error::ProfileReload(_))
    ));
    let (meta, summary) = b.profile_library()?.pop().ok_or("missing profile")?;
    let summary = summary.ok_or("missing subscription")?;
    assert_eq!(meta.mode, ExtractNodes);
    assert_eq!(meta.display_name, "Changed");
    assert_eq!(summary.display_name.as_deref(), Some("Changed"));
    assert_eq!(summary.timeout_secs, 45);
    assert_eq!(summary.masked_url, "https://new.example/sub?***");
    assert_eq!(summary.revision, 2);
    assert_eq!(b.read_profile(&name())?, FRAGMENT);
    assert_eq!(f.service.count(&reload), 1);
    f.service.reject_reload.store(false, SeqCst);
    b.set_profile_mode(&name(), ExtractNodes).await?;
    assert_eq!(f.service.count(&reload), 2);
    assert_eq!(b.get_subscription(&name())?, summary);
    Ok(())
}

#[tokio::test]
async fn deletion_does_not_commit_if_preferences_cannot_be_read() -> TestResult {
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::provider()]));
    import(&b).await?;
    let before = b.profile_library()?;
    fs::write(f.config.data_dir.join("backend-state.json"), b"{")?;
    assert!(matches!(
        b.delete_profile(&name()).await,
        Err(Error::State(_))
    ));
    assert_eq!(b.profile_library()?, before);
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    Ok(())
}

#[cfg(windows)]
fn hold_for_read(path: &std::path::Path) -> std::io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // Let validation read the old file but prevent atomic replacement.
    fs::File::options().read(true).share_mode(1).open(path)
}

#[cfg(windows)]
#[tokio::test]
async fn interrupted_composite_edit_replays_the_exact_subscription_revision() -> TestResult {
    use crate::ProfileMode::ExtractNodes;
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::body(FRAGMENT)]));
    let before = import(&b).await?;
    b.start_profile(&name()).await?;
    let held = hold_for_read(&f.config.data_dir.join("subscriptions.json"))?;
    let patch = Patch {
        auto_update: Some(false),
        ..Patch::default()
    };
    let edited = b
        .edit_profile(&name(), Some("Saved"), Some(ExtractNodes), Some(patch))
        .await;
    assert!(matches!(edited, Err(Error::PublicationPending(_))));
    assert!(f.config.data_dir.join("subscriptions.pending").exists());
    let reopened = f.open().await;
    assert!(reopened.settings().is_err());
    assert!(reopened.profile_library().is_err());
    assert_eq!(reopened.stop_core().await?.core, Some(CoreState::Stopped));
    drop(held);
    let (meta, summary) = reopened.profile_library()?.pop().ok_or("missing profile")?;
    let summary = summary.ok_or("missing subscription")?;
    assert_eq!(meta.display_name, "Saved");
    assert_eq!(meta.mode, ExtractNodes);
    assert!(!summary.auto_update);
    assert_eq!(summary.revision, before.revision + 1);
    assert_eq!(b.get_subscription(&name())?, summary);
    assert!(!f.config.data_dir.join("subscriptions.pending").exists());
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn interrupted_delete_retries_selection_cleanup_on_the_same_handle() -> TestResult {
    let f = Fixture::new();
    let b = f.start().await;
    b.stop_core().await?;
    let held = hold_for_read(&f.config.data_dir.join("backend-state.json"))?;
    assert!(matches!(
        b.delete_profile(&name()).await,
        Err(Error::PublicationPending(_))
    ));
    assert!(f.config.data_dir.join("subscriptions.pending").exists());
    drop(held);
    assert!(b.settings()?.active_profile.is_none());
    assert!(b.settings()?.active_port.is_none());
    assert_eq!(b.list_profiles()?, []);
    assert!(!f.config.data_dir.join("subscriptions.pending").exists());
    Ok(())
}

#[tokio::test]
async fn a_different_live_selection_wins_over_stale_local_metadata() -> TestResult {
    let f = Fixture::new();
    let b = f.open().await;
    b.import_profile(&name(), "Work", FRAGMENT)?;
    b.start_profile(&name()).await?;
    let mut other = running(51);
    let CoreState::Running { config, .. } = &mut other else {
        return Err("fixture".into());
    };
    *config = "other.yaml".parse()?;
    f.service.change(other.clone());
    b.set_profile_mode(&name(), crate::ProfileMode::ExtractNodes)
        .await?;
    assert_eq!(b.service_status().await?.core, Some(other));
    assert_eq!(f.service.count(&Request::Reload { config: name() }), 0);
    Ok(())
}

#[tokio::test]
async fn profile_overrides_sync_only_the_confirmed_target_and_retry_failed_reload() -> TestResult {
    let f = Fixture::new();
    let b = f.open().await;
    let other: ConfigName = "other.yaml".parse()?;
    b.import_profile(&name(), "Active", ORIGINAL)?;
    b.import_profile(&other, "Other", UPDATED)?;
    let global = "hosts: {a: global}\nprepend-rules: [global]";
    let local = "hosts: {a: local}\nappend-rules: [local]";
    b.set_override_yaml(Some(global.to_owned()))?;
    let (initial, _) = b.profile_override(&name())?;
    let saved = b
        .set_profile_override(&name(), Some(local), Some(&initial))
        .await?;
    let expected = b.compile_preview(&name())?;
    let parsed = mihomo_config::parse_mapping(expected.as_bytes())?;
    assert_eq!(parsed["hosts"]["a"], "local");
    assert_eq!(parsed["rules"], json!(["global", "local", "MATCH,old"]));
    assert_eq!(saved.metadata.sha256, initial.metadata.sha256);
    let digest = mihomo_config::digest(expected.as_bytes());
    assert_eq!(b.preview_digest(&saved.metadata, &b.settings()?)?, digest);
    assert!(matches!(
        b.preview_digest(&initial.metadata, &b.settings()?),
        Err(Error::StaleProfile)
    ));
    let live = b.start_profile(&name()).await?;
    assert!(matches!(live.core, Some(CoreState::Running{applied,..}) if applied.digest == digest));
    let reload = Request::Reload { config: name() };
    b.set_profile_override(&other, Some("prepend-rules: [other]"), None)
        .await?;
    assert_eq!(b.list_profile_revisions()?.len(), 2);
    assert_eq!(b.compile_preview(&name())?, expected);
    assert_eq!(
        f.service.count(&Request::Reload {
            config: other.clone()
        }),
        0
    );
    assert!(!f.config.inbox_dir.join(&other).exists());
    assert!(matches!(
        b.set_profile_override(&name(), None, Some(&initial)).await,
        Err(Error::StaleProfile)
    ));
    let comment = format!("{local}\n# comment");
    let cosmetic = b
        .set_profile_override(&name(), Some(&comment), Some(&saved))
        .await?;
    assert_ne!(cosmetic.override_sha256, saved.override_sha256);
    assert_eq!(
        b.preview_digest(&cosmetic.metadata, &b.settings()?)?,
        digest
    );
    assert_eq!(f.service.count(&reload), 0);

    f.service.reject_reload.store(true, SeqCst);
    assert!(matches!(
        b.set_profile_override(&name(), None, Some(&cosmetic)).await,
        Err(Error::ProfileReload(_))
    ));
    let (cleared, text) = b.profile_override(&name())?;
    assert_eq!(text, None);
    let pending = b.preview_digest(&cleared.metadata, &b.settings()?)?;
    assert_ne!(pending, digest);
    assert_eq!(b.service_status().await?.core, live.core);
    f.service.reject_reload.store(false, SeqCst);
    assert_eq!(
        b.set_profile_override(&name(), None, Some(&cleared))
            .await?,
        cleared
    );
    assert_eq!(f.service.count(&reload), 2);
    assert!(
        matches!(b.service_status().await?.core, Some(CoreState::Running{applied,..}) if applied.digest == pending)
    );
    assert_eq!(
        fs::read_to_string(f.config.inbox_dir.join(name()))?,
        b.compile_preview(&name())?
    );
    assert!(b.compile_preview(&other)?.contains("other"));
    Ok(())
}

#[tokio::test]
async fn invalid_global_and_local_changes_leave_both_files_and_live_digest_intact() -> TestResult {
    let f = Fixture::new();
    let b = f.open().await;
    b.import_profile(&name(), "Work", ORIGINAL)?;
    b.set_override_yaml(Some("prepend-rules: [global]".into()))?;
    let rev = b
        .set_profile_override(&name(), Some("append-rules: [local]"), None)
        .await?;
    let live = b.start_profile(&name()).await?;
    let before = b.compile_preview(&name())?;
    for invalid in [
        "append-rules: [3]",
        "prepend-rules: ['DOMAIN-REGEX,[,DIRECT']",
        "tun: {file-descriptor: 0}",
    ] {
        assert!(b.set_override_yaml(Some(invalid.into())).is_err());
        assert!(
            b.set_profile_override(&name(), Some(invalid), Some(&rev))
                .await
                .is_err()
        );
    }
    assert_eq!(b.profile_override(&name())?.0, rev);
    assert_eq!(b.service_status().await?.core, live.core);
    assert_eq!(b.compile_preview(&name())?, before);
    assert_eq!(f.service.count(&Request::Reload { config: name() }), 0);
    b.set_override_yaml(None)?;
    let changed = b.preview_digest(&rev.metadata, &b.settings()?)?;
    assert_ne!(changed, mihomo_config::digest(before.as_bytes()));
    assert!(
        matches!(b.reload_active().await?.core,Some(CoreState::Running{applied,..}) if applied.digest == changed)
    );
    Ok(())
}

#[tokio::test]
async fn manual_refresh_adopts_an_override_edited_during_download() -> TestResult {
    let f = Fixture::new();
    let race = Race::start(&f, Reply::body(UPDATED)).await?;
    let text = "append-rules: ['DOMAIN,override.example,DIRECT']";
    let saved = race
        .writer
        .set_profile_override(&name(), Some(text), None)
        .await?;
    race.finish().await??;
    let b = f.open().await;
    let (fresh, local) = b.profile_override(&name())?;
    assert_eq!(local.as_deref(), Some(text));
    assert_eq!(fresh.override_sha256, saved.override_sha256);
    assert_ne!(fresh.metadata.sha256, saved.metadata.sha256);
    assert_eq!(b.read_profile(&name())?, UPDATED);
    let compiled = b.compile_preview(&name())?;
    assert_eq!(
        mihomo_config::parse_mapping(compiled.as_bytes())?["rules"],
        json!(["DOMAIN,override.example,DIRECT", "MATCH,new"])
    );
    assert!(!index(&f)?.to_string().contains("override.example"));
    assert!(matches!(
        b.set_profile_override(&name(), None, Some(&saved)).await,
        Err(Error::StaleProfile)
    ));
    b.import_profile(&name(), "Manual", RAW)?;
    assert_eq!(b.profile_override(&name())?.1, local);
    assert_eq!(b.list_subscriptions()?, []);
    b.delete_profile(&name()).await?;
    assert!(
        !fs::read_to_string(f.config.data_dir.join("profiles/index.json"))?
            .contains("override.example")
    );
    Ok(())
}

#[tokio::test]
async fn scheduled_refresh_observes_a_clear_after_download_and_before_commit() -> TestResult {
    let f = Fixture::new();
    let b = f.open().await.with_subscription_transport(Panel::new([
        Reply::provider(),
        Reply::body(UPDATED),
        Reply::body(ORIGINAL),
    ]));
    // The second response carries no provider scheduling hint.
    b.import_subscription(
        &name(),
        URL,
        None,
        Options {
            update_interval_minutes: Some(30),
            ..Options::default()
        },
    )
    .await?;
    b.set_profile_override(&name(), Some("append-rules: [preserved]"), None)
        .await?;
    b.start_profile(&name()).await?;
    let mut scheduled = b.scheduled_batch(u64::MAX)?;
    let first = scheduled.commit_next().await.ok_or("missing outcome")?;
    assert!(first.reloaded && first.error.is_none());
    assert!(b.compile_preview(&name())?.contains("preserved"));
    let mut scheduled = b.scheduled_batch(u64::MAX)?;
    assert!(scheduled.ready().await);
    b.set_profile_override(&name(), None, None).await?;
    let second = scheduled.commit_next().await.ok_or("missing outcome")?;
    assert!(second.reloaded && second.error.is_none());
    assert_eq!(b.read_profile(&name())?, ORIGINAL);
    assert_eq!(b.profile_override(&name())?.1, None);
    assert!(!b.compile_preview(&name())?.contains("preserved"));
    Ok(())
}

#[tokio::test]
async fn refresh_validates_new_source_against_latest_layers_before_publication() -> TestResult {
    let f = Fixture::new();
    // Each source passes standalone preflight. The override turns this provider
    // into an HTTP provider, which requires a URL from the incoming source.
    let old = b"proxy-providers: {edge: {type: http, url: 'https://example.org'}}\nrules: ['MATCH,DIRECT']";
    let new = b"proxy-providers: {edge: {type: inline, payload: []}}\nrules: ['MATCH,DIRECT']";
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::body(old), Reply::body(new)]));
    let summary = import(&b).await?;
    let local = "proxy-providers: {edge: {type: http}}";
    let saved = b.set_profile_override(&name(), Some(local), None).await?;
    assert!(matches!(
        b.refresh_subscription(&name()).await,
        Err(Error::Config(ConfigError::Policy("provider.url")))
    ));
    assert_eq!(b.get_subscription(&name())?, summary);
    assert_eq!(b.profile_override(&name())?.0, saved);
    assert_eq!(b.read_profile(&name())?, old);
    assert!(!f.config.data_dir.join("subscriptions.pending").exists());
    Ok(())
}

#[tokio::test]
async fn mode_edits_compare_the_same_layered_digest_as_activation() -> TestResult {
    let f = Fixture::new();
    let b = f
        .open()
        .await
        .with_subscription_transport(Panel::new([Reply::body(FRAGMENT)]));
    import(&b).await?;
    b.set_override_yaml(Some("prepend-rules: [global]".into()))?;
    b.set_profile_override(&name(), Some("append-rules: [local]"), None)
        .await?;
    b.start_profile(&name()).await?;
    let reload = Request::Reload { config: name() };
    for (mode, count, terminal) in [
        (crate::ProfileMode::Preserve, 0, "MATCH,Proxy"),
        (crate::ProfileMode::ExtractNodes, 1, "MATCH,节点选择"),
        (crate::ProfileMode::ExtractNodes, 1, "MATCH,节点选择"),
    ] {
        let meta = b.set_profile_mode(&name(), mode).await?;
        assert_eq!(f.service.count(&reload), count);
        let digest = b.preview_digest(&meta, &b.settings()?)?;
        assert!(
            matches!(b.service_status().await?.core, Some(CoreState::Running{applied,..}) if applied.digest == digest)
        );
        let staged = fs::read(f.config.inbox_dir.join(name()))?;
        assert_eq!(mihomo_config::digest(&staged), digest);
        let root = mihomo_config::parse_mapping(&staged)?;
        let list = root["rules"].as_array().ok_or("missing rules")?;
        assert_eq!(list[0], "global");
        assert_eq!(list[list.len() - 2..], [json!("local"), json!(terminal)]);
    }
    Ok(())
}
