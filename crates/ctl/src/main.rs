//! Scriptable, unprivileged client. The service is the only controller broker.
#![forbid(unsafe_code)]

mod args;

use args::{
    Autostart, Cli, Command, Connections, Core, Dns, Firewall, Profile, Proxy, Rules, Settings,
    Sysproxy, Topic, Update, Uwp,
};
use clap::Parser;
use mihomo_backend::{
    Backend, BackendConfig, Error, MAX_CONFIG_BYTES, Subscription, lifecycle::CoreState,
};
use serde::Serialize;
use serde_json::{Value, json, to_value};
use std::{
    fs::File,
    io::{self, Read, Write},
    num::NonZeroUsize,
    path::Path,
    process::ExitCode,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err("file exceeds 8 MiB".into());
    }
    Ok(bytes)
}

fn output(value: &Value, json: bool) -> Result<()> {
    if !json && let Value::String(text) = value {
        let mut out = io::stdout().lock();
        write!(out, "{text}")?;
        if !text.ends_with('\n') {
            writeln!(out)?;
        }
        return Ok(out.flush()?);
    }
    output_json(value, json)
}

fn output_json(value: &impl Serialize, compact: bool) -> Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    if compact {
        serde_json::to_writer(&mut out, value)?;
    } else {
        serde_json::to_writer_pretty(&mut out, value)?;
    }
    writeln!(out)?;
    Ok(out.flush()?)
}

async fn stream<T: Clone + Serialize>(
    mut rx: Subscription<T>,
    count: Option<NonZeroUsize>,
    json: bool,
) -> Result<()> {
    let quit = tokio::signal::ctrl_c();
    tokio::pin!(quit);
    let mut remaining = count.map(NonZeroUsize::get);
    while remaining != Some(0) {
        tokio::select! {
            result = &mut quit => {result?; break;}
            sample = rx.recv() => output_json(&sample?, json)?,
        }
        if let Some(n) = &mut remaining {
            *n -= 1;
        }
    }
    Ok(())
}

async fn profile(b: &Backend, cmd: Profile, json: bool) -> Result<ExitCode> {
    let mut exit = ExitCode::SUCCESS;
    let value = match cmd {
        Profile::List => to_value(b.list_profiles()?)?,
        Profile::ShowOverride { name } => to_value(b.profile_override(&name)?.1)?,
        Profile::SetOverride { name, file } => {
            let text = String::from_utf8(read(&file)?)?;
            to_value(b.set_profile_override(&name, Some(&text), None).await?)?
        }
        Profile::ClearOverride { name } => {
            to_value(b.set_profile_override(&name, None, None).await?)?
        }
        Profile::Import {
            name,
            display_name,
            file,
            mode,
        } => to_value(b.import_profile_with_mode(
            &name,
            &display_name,
            &read(&file)?,
            mode.into(),
        )?)?,
        Profile::SetMode { name, mode } => to_value(b.set_profile_mode(&name, mode.into()).await?)?,
        Profile::ImportUrl {
            name,
            url,
            display_name,
            options,
        } => to_value(
            b.import_subscription(&name, &url, display_name.as_deref(), options.into())
                .await?,
        )?,
        Profile::Subscriptions => to_value(b.list_subscriptions()?)?,
        Profile::Subscription { name } => to_value(b.get_subscription(&name)?)?,
        Profile::SetSubscription { name, patch } => {
            to_value(b.update_subscription_options(&name, patch.into())?)?
        }
        Profile::Update(target) => {
            if let Some(name) = target.name {
                to_value(b.refresh_subscription(&name).await?)?
            } else {
                let outcomes = if target.all {
                    b.refresh_all_subscriptions().await?
                } else {
                    b.refresh_due_subscriptions().await?
                };
                // A partial failure still yields a complete, machine-readable report.
                if outcomes.iter().any(|item| item.error.is_some()) {
                    exit = ExitCode::FAILURE;
                }
                to_value(outcomes)?
            }
        }
        Profile::Rename { name, display_name } => {
            to_value(b.rename_profile(&name, &display_name)?)?
        }
        Profile::Delete { name } => applied(b.delete_profile(&name).await)?,
        Profile::Show { name } => Value::String(String::from_utf8(b.read_profile(&name)?)?),
        Profile::Compile { name } => Value::String(b.compile_preview(&name)?),
    };
    output(&value, json)?;
    Ok(exit)
}

fn applied(result: mihomo_backend::Result<()>) -> Result<Value> {
    result?;
    Ok(json!({"ok":true}))
}

async fn core(b: &Backend, cmd: Core) -> Result<Value> {
    Ok(match cmd {
        Core::Validate { name } => applied(b.validate_profile(&name).await)?,
        Core::Start { name } => {
            let name = match name {
                Some(name) => name,
                None => b.settings()?.active_profile.ok_or(Error::NoProfile)?,
            };
            to_value(b.start_profile(&name).await?)?
        }
        Core::Reload { name: Some(name) } => to_value(b.reload_profile(&name).await?)?,
        Core::Reload { name: None } => to_value(b.reload_active().await?)?,
        Core::Restart => to_value(b.restart_core().await?)?,
        Core::Stop => to_value(b.stop_core().await?)?,
        Core::Gc => applied(b.run_core_gc().await)?,
        Core::Version => to_value(b.core_version().await?)?,
    })
}

async fn proxy(b: &Backend, cmd: Proxy) -> Result<Value> {
    Ok(match cmd {
        Proxy::List => to_value(b.proxies().await?)?,
        Proxy::Providers => to_value(b.proxy_providers().await?)?,
        Proxy::UpdateProvider { name } => applied(b.update_proxy_provider(name).await)?,
        Proxy::HealthcheckProvider { name } => applied(b.healthcheck_proxy_provider(name).await)?,
        Proxy::Groups => to_value(b.groups().await?)?,
        Proxy::Select { group, proxy } => applied(b.select_proxy(group, proxy).await)?,
        Proxy::Unfix { group } => applied(b.unfix_proxy(group).await)?,
        Proxy::Delay { proxy } => json!({"delay_ms":b.test_proxy_delay(proxy).await?}),
        Proxy::GroupDelay { group, keep_fixed } => {
            to_value(b.test_group_delay(group, keep_fixed).await?)?
        }
        Proxy::Mode { mode } => applied(b.set_routing_mode(mode).await)?,
    })
}

async fn uwp(b: &Backend, cmd: Uwp) -> Result<Value> {
    let entries = b.list_uwp_loopback().await?;
    match cmd {
        Uwp::List => Ok(Value::Array(
            entries
                .into_iter()
                .map(|entry| {
                    let status = entry.status;
                    json!({
                        "id": status.app_container_sid,
                        "display_name": status.display_name,
                        "exempt": status.exempt,
                    })
                })
                .collect(),
        )),
        Uwp::Set { id, exempt } => {
            let entry = entries
                .into_iter()
                .find(|entry| entry.status.app_container_sid == id)
                .ok_or("unknown package SID, run uwp list")?;
            applied(b.set_uwp_loopback(entry.id, exempt).await)
        }
    }
}

fn stream_available(topic: &Topic, core: Option<&CoreState>) -> bool {
    matches!(topic, Topic::Lifecycle)
        || matches!(
            core,
            Some(CoreState::Running { .. } | CoreState::Reloading { .. })
        )
}

async fn dispatch(b: &Backend, cmd: Command, json: bool) -> Result<ExitCode> {
    let value = match cmd {
        Command::Status => to_value(b.service_status().await?)?,
        Command::Profile(cmd) => return profile(b, cmd, json).await,
        Command::Core(cmd) => core(b, cmd).await?,
        Command::Proxy(cmd) => proxy(b, cmd).await?,
        Command::Settings(cmd) => match cmd {
            Settings::Show => to_value(b.settings()?)?,
            Settings::Set(patch) => {
                to_value(b.update_settings_with_probe(|r, bypass, probe| {
                    patch.apply(r, bypass, probe);
                })?)?
            }
            Settings::SetOverride { file, .. } => {
                let yaml = file
                    .as_deref()
                    .map(read)
                    .transpose()?
                    .map(String::from_utf8)
                    .transpose()?;
                applied(b.set_override_yaml(yaml))?
            }
        },
        Command::Rules(cmd) => match cmd {
            Rules::Providers => to_value(b.rule_providers().await?)?,
            Rules::UpdateProvider { name } => applied(b.update_rule_provider(name).await)?,
            Rules::List => {
                output_json(&b.rules().await?, json)?;
                return Ok(ExitCode::SUCCESS);
            }
            Rules::SetDisabled { changes } => applied(b.set_rules_disabled(changes).await)?,
        },
        Command::Connections(cmd) => match cmd {
            Connections::List => {
                output_json(&b.connections().await?, json)?;
                return Ok(ExitCode::SUCCESS);
            }
            Connections::Close { id } => applied(b.close_connection(id).await)?,
            Connections::CloseAll => applied(b.close_all_connections().await)?,
        },
        Command::Dns(cmd) => match cmd {
            Dns::Query { name, record_type } => to_value(b.dns_query(name, record_type).await?)?,
            Dns::Flush => applied(b.flush_dns_cache().await)?,
            Dns::FlushFakeip => applied(b.flush_fakeip_cache().await)?,
        },
        Command::Stream { topic, count } => {
            // Fail immediately on an unavailable service for bounded scripts.
            // After connection, subscriptions handle transient interruptions.
            if count.is_some() {
                let status = b.service_status().await?;
                if !stream_available(&topic, status.core.as_ref()) {
                    return Err("core is not running".into());
                }
            }
            match topic {
                Topic::Traffic => stream(b.subscribe_traffic(), count, json).await,
                Topic::Memory => stream(b.subscribe_memory(), count, json).await,
                Topic::Connections { interval } => {
                    stream(b.subscribe_connections(interval), count, json).await
                }
                Topic::Logs { level } => stream(b.subscribe_logs(level), count, json).await,
                Topic::Lifecycle => stream(b.subscribe_lifecycle(), count, json).await,
            }?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Sysproxy(cmd) => match cmd {
            Sysproxy::Status => to_value(b.system_proxy_status()?)?,
            Sysproxy::Enable => to_value(b.enable_system_proxy().await?)?,
            Sysproxy::Disable => to_value(b.disable_system_proxy()?)?,
            Sysproxy::Recover => to_value(b.recover_system_proxy()?)?,
        },
        Command::Autostart(cmd) => match cmd {
            Autostart::Status => to_value(b.autostart_status()?)?,
            Autostart::Enable => to_value(b.set_autostart(true)?)?,
            Autostart::Disable => to_value(b.set_autostart(false)?)?,
        },
        Command::Firewall(cmd) => match cmd {
            Firewall::Status => to_value(b.firewall_status().await?)?,
            Firewall::Apply => to_value(b.apply_firewall().await?)?,
            Firewall::Remove => to_value(b.remove_firewall().await?)?,
        },
        Command::Uwp(cmd) => uwp(b, cmd).await?,
        Command::Update(Update::Status) => to_value(b.update_status().await?)?,
        Command::Update(Update::Trigger { asset }) => {
            b.trigger_update(asset).await?;
            json!({"accepted":true})
        }
    };
    output(&value, json)?;
    Ok(ExitCode::SUCCESS)
}

#[test]
fn bounded_stream_accepts_a_live_core_during_reload() {
    let pid = std::num::NonZeroU32::MIN;
    let config = "work.yaml".parse().unwrap();
    let running = CoreState::Running {
        pid,
        config,
        generation: 0,
        applied: mihomo_backend::lifecycle::AppliedConfig {
            digest: mihomo_backend::update::Sha256Digest([7; 32]),
            runtime: mihomo_backend::lifecycle::LiveRuntime {
                mixed_port: 7890.try_into().unwrap(),
                mode: mihomo_backend::config::RoutingMode::Rule,
                tun_enabled: false,
            },
        },
    };
    let reload = CoreState::Reloading {
        pid,
        active: "work.yaml".parse().unwrap(),
        candidate: "next.yaml".parse().unwrap(),
    };
    for state in [&running, &reload] {
        assert!(stream_available(&Topic::Traffic, Some(state)));
    }
    for state in [
        None,
        Some(&CoreState::Stopped),
        Some(&CoreState::Stopping { pid }),
    ] {
        assert!(!stream_available(&Topic::Traffic, state));
        assert!(stream_available(&Topic::Lifecycle, state));
    }
}

async fn run(cli: Cli) -> Result<ExitCode> {
    if cli.silent == cli.command.is_some() {
        return Err("supply exactly one command".into());
    }
    let mut config = BackendConfig::discover()?;
    if let Some(v) = cli.service_name {
        config.service_name = v;
    }
    if let Some(v) = cli.pipe_name {
        config.pipe_name = v;
    }
    if let Some(v) = cli.data_dir {
        config.data_dir = std::path::absolute(v)?;
    }
    if let Some(v) = cli.inbox_dir {
        config.inbox_dir = std::path::absolute(v)?;
    }
    if cli.silent {
        config.single_instance_name = Some("MihomoBackend".into());
    }
    let mut backend = Backend::open(config).await?;
    if let Some(cmd) = cli.command {
        return dispatch(&backend, cmd, cli.json).await;
    }
    backend.start_monitor()?;
    tokio::signal::ctrl_c().await?;
    backend.shutdown(false).await?;
    Ok(ExitCode::SUCCESS)
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) if e.use_stderr() && std::env::args_os().any(|arg| arg == "--json") => {
            eprintln!(
                "{}",
                json!({"code":"invalid_arguments","error":e.to_string()})
            );
            return ExitCode::from(2);
        }
        Err(e) => e.exit(),
    };
    let json = cli.json;
    if let Err(e) = tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init()
    {
        eprintln!("failed to initialize diagnostics: {e}");
        return ExitCode::FAILURE;
    }
    match run(cli).await {
        Ok(exit) => exit,
        Err(e) => {
            if json {
                let code = match e.downcast_ref::<Error>() {
                    Some(Error::Service(code)) => json!(code),
                    Some(Error::Ambiguous(_)) => json!("outcome_unknown"),
                    Some(Error::CoreStopped) => json!("core_stopped"),
                    Some(Error::CoreFailed) => json!("core_failed"),
                    Some(Error::Disconnected) => json!("service_disconnected"),
                    Some(Error::Busy) => json!("busy"),
                    Some(Error::PublicationPending(_)) => json!("publication_pending"),
                    Some(Error::ProfileReload(_)) => json!("profile_reload_failed"),
                    Some(Error::RoutingModeSave(_)) => json!("routing_mode_save_failed"),
                    Some(Error::Config(mihomo_backend::ConfigError::IndexCapacity)) => {
                        json!("profile_index_full")
                    }
                    Some(Error::StaleAppContainer) => json!("stale_app_container"),
                    Some(Error::NoSubscription) => json!("no_subscription"),
                    Some(Error::StaleSubscription) => json!("stale_subscription"),
                    Some(Error::Subscription(_)) => json!("subscription_failed"),
                    Some(Error::SubscriptionReload(_)) => json!("subscription_reload_failed"),
                    _ => json!("command_failed"),
                };
                eprintln!("{}", json!({"code":code,"error":e.to_string()}));
            } else {
                eprintln!("mihomo-ctl: {e}");
            }
            ExitCode::FAILURE
        }
    }
}
