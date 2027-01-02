use clap::{Args, Parser, Subcommand, ValueEnum};
use mihomo_backend::{
    ConfigName, ProxyStrategy, RuntimeSettings, SubscriptionImportOptions,
    SubscriptionOptionsPatch,
    config::{FindProcessMode, LogLevel, RoutingMode, TunStack},
    controller::{
        ConnectionId, ConnectionIntervalMs, DelayProbeOverride, DnsRecordType, RuleChange,
    },
    update::Asset,
};
use serde_json::Value;
use std::{
    net::IpAddr,
    num::{NonZeroU16, NonZeroUsize},
    path::PathBuf,
};

#[derive(Parser)]
#[command(
    name = "mihomo-ctl",
    version,
    about = "Manage the Windows Mihomo backend",
    arg_required_else_help = true
)]
pub(crate) struct Cli {
    #[arg(long, global = true)]
    pub service_name: Option<String>,
    #[arg(long, global = true)]
    pub pipe_name: Option<String>,
    #[arg(long, global = true)]
    pub data_dir: Option<PathBuf>,
    #[arg(long, global = true)]
    pub inbox_dir: Option<PathBuf>,
    /// Emit compact JSON. Streams emit one JSON object per line.
    #[arg(long, global = true)]
    pub json: bool,
    #[arg(long, hide = true)]
    pub silent: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    Status,
    #[command(subcommand)]
    Profile(Profile),
    #[command(subcommand)]
    Settings(Settings),
    #[command(subcommand)]
    Core(Core),
    #[command(subcommand)]
    Proxy(Proxy),
    #[command(subcommand)]
    Rules(Rules),
    #[command(subcommand)]
    Connections(Connections),
    #[command(subcommand)]
    Dns(Dns),
    Stream {
        #[command(subcommand)]
        topic: Topic,
        #[arg(long, global = true)]
        count: Option<NonZeroUsize>,
    },
    #[command(subcommand)]
    Sysproxy(Sysproxy),
    #[command(subcommand)]
    Autostart(Autostart),
    #[command(subcommand)]
    Firewall(Firewall),
    #[command(subcommand)]
    Uwp(Uwp),
    #[command(subcommand)]
    Update(Update),
}

#[derive(Subcommand)]
pub(crate) enum Profile {
    List,
    Import {
        name: ConfigName,
        display_name: String,
        file: PathBuf,
        #[arg(long, value_enum, default_value = "extract-nodes")]
        mode: Compilation,
    },
    /// Switch compilation mode without replacing or downloading the source.
    SetMode {
        name: ConfigName,
        #[arg(value_enum)]
        mode: Compilation,
    },
    /// Print this profile's private override text (null when absent).
    ShowOverride {
        name: ConfigName,
    },
    /// Replace the profile override with a UTF-8 YAML file and apply if running.
    SetOverride {
        name: ConfigName,
        file: PathBuf,
    },
    /// Remove only this profile's override and apply if running.
    ClearOverride {
        name: ConfigName,
    },
    /// Fetch a remote profile or share-link subscription in the user session.
    ImportUrl {
        name: ConfigName,
        url: String,
        #[arg(long, value_name = "TEXT")]
        display_name: Option<String>,
        #[command(flatten)]
        options: ImportOptions,
    },
    /// List remote profiles with masked source URLs.
    Subscriptions,
    /// Show one remote profile's usage, schedule and last refresh.
    Subscription {
        name: ConfigName,
    },
    /// Edit a subscription without downloading it.
    SetSubscription {
        name: ConfigName,
        #[command(flatten)]
        patch: SubscriptionPatch,
    },
    /// Refresh one remote profile, all profiles or just those due.
    Update(Refresh),
    Show {
        name: ConfigName,
    },
    Rename {
        name: ConfigName,
        display_name: String,
    },
    Delete {
        name: ConfigName,
    },
    Compile {
        name: ConfigName,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Compilation {
    Preserve,
    ExtractNodes,
}

impl From<Compilation> for mihomo_backend::ProfileMode {
    fn from(mode: Compilation) -> Self {
        match mode {
            Compilation::Preserve => Self::Preserve,
            Compilation::ExtractNodes => Self::ExtractNodes,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum SubscriptionProxy {
    Auto,
    Direct,
    Local,
    System,
}

impl From<SubscriptionProxy> for ProxyStrategy {
    fn from(proxy: SubscriptionProxy) -> Self {
        match proxy {
            SubscriptionProxy::Auto => Self::Auto,
            SubscriptionProxy::Direct => Self::Direct,
            SubscriptionProxy::Local => Self::LocalCore,
            SubscriptionProxy::System => Self::System,
        }
    }
}

#[derive(Args)]
pub(crate) struct ImportOptions {
    #[arg(long, value_enum, default_value = "extract-nodes")]
    mode: Compilation,
    #[arg(long, value_enum, default_value = "auto")]
    proxy: SubscriptionProxy,
    #[arg(long, value_name = "TEXT")]
    user_agent: Option<String>,
    #[arg(long, value_name = "U64", default_value_t = 20, value_parser = clap::value_parser!(u64).range(1..=300))]
    timeout_secs: u64,
    #[arg(long, value_name = "BOOL", action = clap::ArgAction::Set, default_value_t = true)]
    auto_update: bool,
    /// Override the provider interval (minimum 15 minutes).
    #[arg(long, value_name = "U64")]
    interval_minutes: Option<u64>,
    /// Accept invalid TLS certificates for this subscription.
    #[arg(long)]
    insecure: bool,
}

impl From<ImportOptions> for SubscriptionImportOptions {
    fn from(options: ImportOptions) -> Self {
        Self {
            mode: options.mode.into(),
            proxy_strategy: options.proxy.into(),
            user_agent: options.user_agent,
            timeout_secs: options.timeout_secs,
            auto_update: options.auto_update,
            update_interval_minutes: options.interval_minutes,
            accept_invalid_certs: options.insecure,
        }
    }
}

// Keep the required group separate from the positional profile name.
#[derive(Args)]
#[group(required = true, multiple = true)]
pub(crate) struct SubscriptionPatch {
    #[arg(long)]
    url: Option<String>,
    #[arg(long, value_enum)]
    proxy: Option<SubscriptionProxy>,
    #[arg(long, value_name = "TEXT")]
    user_agent: Option<String>,
    #[arg(long, conflicts_with = "user_agent")]
    clear_user_agent: bool,
    #[arg(long, value_name = "U64", value_parser = clap::value_parser!(u64).range(1..=300))]
    timeout_secs: Option<u64>,
    #[arg(long, value_name = "BOOL")]
    auto_update: Option<bool>,
    #[arg(long, value_name = "U64")]
    interval_minutes: Option<u64>,
    /// Resume using the provider's update interval.
    #[arg(long, conflicts_with = "interval_minutes")]
    clear_interval: bool,
    /// Set whether to accept invalid TLS certificates.
    #[arg(long, value_name = "BOOL")]
    insecure: Option<bool>,
}

impl From<SubscriptionPatch> for SubscriptionOptionsPatch {
    fn from(patch: SubscriptionPatch) -> Self {
        Self {
            url: patch.url,
            proxy_strategy: patch.proxy.map(Into::into),
            user_agent: (patch.clear_user_agent || patch.user_agent.is_some())
                .then_some(patch.user_agent),
            timeout_secs: patch.timeout_secs,
            auto_update: patch.auto_update,
            update_interval_minutes: (patch.clear_interval || patch.interval_minutes.is_some())
                .then_some(patch.interval_minutes),
            accept_invalid_certs: patch.insecure,
        }
    }
}

#[derive(Args)]
#[group(required = true, multiple = false)]
pub(crate) struct Refresh {
    pub name: Option<ConfigName>,
    /// Refresh every subscription, including disabled schedules.
    #[arg(long)]
    pub all: bool,
    /// Refresh only enabled subscriptions whose deadlines have passed.
    #[arg(long)]
    pub due: bool,
}

#[derive(Subcommand)]
pub(crate) enum Settings {
    Show,
    Set(Patch),
    SetOverride {
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        file: Option<PathBuf>,
        #[arg(long)]
        clear: bool,
    },
}

fn mode(s: &str) -> Result<RoutingMode, serde_json::Error> {
    serde_json::from_value(Value::from(s))
}
fn level(s: &str) -> Result<LogLevel, serde_json::Error> {
    serde_json::from_value(Value::from(s))
}
fn process(s: &str) -> Result<FindProcessMode, serde_json::Error> {
    serde_json::from_value(Value::from(s))
}
fn stack(s: &str) -> Result<TunStack, serde_json::Error> {
    serde_json::from_value(Value::from(s))
}
fn record(s: &str) -> Result<DnsRecordType, serde_json::Error> {
    serde_json::from_value(Value::from(s.to_ascii_uppercase()))
}
fn interval(s: &str) -> Result<ConnectionIntervalMs, String> {
    s.parse::<u32>()
        .map_err(|e| e.to_string())?
        .try_into()
        .map_err(|e: mihomo_backend::controller::IntervalTooShort| e.to_string())
}

#[derive(Args)]
pub(crate) struct Patch {
    #[arg(long)]
    mixed_port: Option<NonZeroU16>,
    #[arg(long)]
    primary_dns: Option<IpAddr>,
    /// Comma-separated IPs. Specify without a value to clear.
    #[arg(long, num_args=0.., value_delimiter=',')]
    additional_dns: Option<Vec<IpAddr>>,
    #[arg(long, value_parser=mode)]
    mode: Option<RoutingMode>,
    #[arg(long, value_parser=level)]
    log_level: Option<LogLevel>,
    #[arg(long, value_parser=process)]
    find_process_mode: Option<FindProcessMode>,
    #[arg(long)]
    allow_lan: Option<bool>,
    #[arg(long)]
    ipv6: Option<bool>,
    #[arg(long)]
    tun_enable: Option<bool>,
    #[arg(long, value_parser=stack)]
    tun_stack: Option<TunStack>,
    #[arg(long)]
    tun_auto_route: Option<bool>,
    #[arg(long)]
    tun_strict_route: Option<bool>,
    #[arg(long)]
    tun_mtu: Option<NonZeroU16>,
    /// Remove the runtime MTU override, leaving the profile or core default in effect.
    #[arg(long, conflicts_with = "tun_mtu")]
    clear_tun_mtu: bool,
    #[arg(long)]
    proxy_bypass: Option<String>,
    #[arg(long)]
    sniffer_enable: Option<bool>,
    #[arg(long)]
    sniffer_override_destination: Option<bool>,
    #[arg(long)]
    sniffer_force_dns_mapping: Option<bool>,
    #[arg(long)]
    sniffer_parse_pure_ip: Option<bool>,
    /// Override the service probe URL for proxy and group delay tests.
    #[arg(long)]
    delay_url: Option<String>,
    #[arg(long, conflicts_with = "delay_url")]
    clear_delay_url: bool,
    #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u16).range(500..=30_000))]
    delay_timeout_ms: Option<u16>,
    #[arg(long, conflicts_with = "delay_timeout_ms")]
    clear_delay_timeout: bool,
}

impl Patch {
    pub(crate) fn apply(
        self,
        r: &mut RuntimeSettings,
        bypass: &mut String,
        probe: &mut DelayProbeOverride,
    ) {
        if let Some(v) = self.mixed_port {
            r.mixed_port = v;
        }
        if let Some(v) = self.primary_dns {
            r.primary_dns = v;
        }
        if let Some(v) = self.additional_dns {
            r.additional_dns = v;
        }
        if let Some(v) = self.mode {
            r.mode = v;
        }
        if let Some(v) = self.log_level {
            r.log_level = v;
        }
        if let Some(v) = self.find_process_mode {
            r.find_process_mode = v;
        }
        if let Some(v) = self.allow_lan {
            r.allow_lan = v;
        }
        if let Some(v) = self.ipv6 {
            r.ipv6 = v;
        }
        if let Some(v) = self.tun_enable {
            r.tun.enable = v;
        }
        if let Some(v) = self.tun_stack {
            r.tun.stack = v;
        }
        if let Some(v) = self.tun_auto_route {
            r.tun.auto_route = v;
        }
        if let Some(v) = self.tun_strict_route {
            r.tun.strict_route = v;
        }
        if self.clear_tun_mtu || self.tun_mtu.is_some() {
            r.tun.mtu = self.tun_mtu;
        }
        if let Some(v) = self.sniffer_enable {
            r.sniffer.enable = v;
        }
        if let Some(v) = self.sniffer_override_destination {
            r.sniffer.override_destination = v;
        }
        if let Some(v) = self.sniffer_force_dns_mapping {
            r.sniffer.force_dns_mapping = v;
        }
        if let Some(v) = self.sniffer_parse_pure_ip {
            r.sniffer.parse_pure_ip = v;
        }
        if self.clear_delay_url || self.delay_url.is_some() {
            probe.url = self.delay_url;
        }
        if self.clear_delay_timeout || self.delay_timeout_ms.is_some() {
            probe.timeout_ms = self.delay_timeout_ms;
        }
        if let Some(v) = self.proxy_bypass {
            *bypass = v;
        }
    }
}

#[derive(Subcommand)]
pub(crate) enum Core {
    Validate {
        name: ConfigName,
    },
    Start {
        name: Option<ConfigName>,
    },
    Reload {
        name: Option<ConfigName>,
    },
    Restart,
    Stop,
    Version,
    /// Release unused core memory. Requires the debug controller route.
    Gc,
}

#[derive(Subcommand)]
pub(crate) enum Proxy {
    List,
    Groups,
    Providers,
    UpdateProvider {
        name: String,
    },
    HealthcheckProvider {
        name: String,
    },
    Select {
        group: String,
        proxy: String,
    },
    Unfix {
        group: String,
    },
    Delay {
        proxy: String,
    },
    GroupDelay {
        group: String,
        #[arg(long)]
        keep_fixed: bool,
    },
    Mode {
        #[arg(value_parser=mode)]
        mode: RoutingMode,
    },
}

fn rule(s: &str) -> Result<RuleChange, &'static str> {
    let (index, value) = s.split_once(':').ok_or("expected index:bool")?;
    Ok(RuleChange {
        index: index.parse().map_err(|_| "invalid rule index")?,
        disabled: value.parse().map_err(|_| "expected true or false")?,
    })
}

#[derive(Subcommand)]
pub(crate) enum Rules {
    List,
    Providers,
    UpdateProvider {
        name: String,
    },
    SetDisabled {
        #[arg(required=true, value_parser=rule)]
        changes: Vec<RuleChange>,
    },
}
#[derive(Subcommand)]
pub(crate) enum Connections {
    List,
    Close { id: ConnectionId },
    CloseAll,
}
#[derive(Subcommand)]
pub(crate) enum Dns {
    Query {
        name: String,
        #[arg(value_parser=record, value_name="TYPE")]
        record_type: DnsRecordType,
    },
    Flush,
    FlushFakeip,
}
#[derive(Subcommand)]
pub(crate) enum Topic {
    Traffic,
    Memory,
    Connections {
        #[arg(long, default_value="1000", value_name="MS", value_parser=interval)]
        interval: ConnectionIntervalMs,
    },
    Logs {
        #[arg(long,default_value="info",value_parser=level)]
        level: LogLevel,
    },
    Lifecycle,
}
#[derive(Subcommand)]
pub(crate) enum Sysproxy {
    Status,
    Enable,
    Disable,
    Recover,
}
#[derive(Subcommand)]
pub(crate) enum Autostart {
    Status,
    Enable,
    Disable,
}
#[derive(Subcommand)]
pub(crate) enum Firewall {
    Status,
    Apply,
    Remove,
}
#[derive(Subcommand)]
pub(crate) enum Uwp {
    List,
    /// Use the package SID printed as id by uwp list.
    Set {
        id: String,
        #[arg(action=clap::ArgAction::Set)]
        exempt: bool,
    },
}
fn asset(s: &str) -> Result<Asset, &'static str> {
    Ok(match s {
        "core" => Asset::Core,
        "geo-ip" => Asset::GeoIp,
        "geo-site" => Asset::GeoSite,
        "country-mmdb" => Asset::CountryMmdb,
        "asn-mmdb" => Asset::AsnMmdb,
        _ => Asset::Mrs {
            key: s
                .strip_prefix("mrs:")
                .ok_or("unknown asset")?
                .parse()
                .map_err(|_| "invalid MRS key")?,
        },
    })
}
#[derive(Subcommand)]
pub(crate) enum Update {
    Status,
    Trigger {
        #[arg(value_parser=asset)]
        asset: Asset,
    },
}

#[cfg(test)]
mod tests;
