//! Both layers fetch and compile identical loopback payloads. Only the
//! explicitly opted-in, ignored guest test can start a kernel process.
#![forbid(unsafe_code)]

mod common;
mod http_fixture;

use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use common::{TestResult, settings};
use flate2::{
    Compression,
    read::{GzEncoder, ZlibEncoder},
};
use http_fixture::{Server, reply};
use mihomo_config::parse_mapping;
use mihomo_subscription::{
    FetchOptions, FetchedSubscription, ProxyEndpoints, ProxyStrategy, ReqwestTransport, SourceKind,
    SubscriptionUsage, TransportRoute, fetch_with_fallback,
};
use serde_json::{Value, json};

// Synthetic credentials, documentation addresses and dialects from the
// outbound acceptance fixtures. The two Mieru endpoints share a name.
const LINKS: &[&str] = &[
    concat!(
        "vless://00000000-abcd-4abc-8abc-000000000001@192.0.2.1:443?type=tcp&security=reality",
        "&sni=example.test&fp=chrome&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=01#DIRECT",
    ),
    concat!(
        "vmess://00000000-0000-4000-8000-000000000001@192.0.2.2:443?type=websocket&security=tls",
        "&encryption=auto&aid=0&path=%2Fweb#GLOBAL",
    ),
    "trojan://sample@192.0.2.3:443?type=grpc&service-name=Tunnel#Proxy",
    concat!(
        "ss://aes-128-gcm:sample@192.0.2.4:443/?plugin=v2ray-plugin%3Bmode%3Dwebsocket",
        "%3Bpath%3D%2Fws%3Btls#Auto",
    ),
    "hysteria2://sample@192.0.2.5:443?sni=example.test#Pair",
    concat!(
        "tuic://00000000-0000-4000-8000-000000000001:sample@192.0.2.6:443?congestion_control=bbr",
        "&udp_relay_mode=native&alpn=h3#Pair",
    ),
    "anytls://sample@192.0.2.7:443?sni=example.test&alpn=h2#",
    "naive+https://user:sample@192.0.2.8:443?sni=proxy.example.test#Pair-2",
    concat!(
        "wg://eCtXsJZ27+4PbhDkHnB923tkUn2Gj59wZw5wFA75MnU=@192.0.2.9:2480?publicKey",
        "=Cr8hWlKvtDt7nrvf+f0brNQQzabAqrjfBvas9pmowjo=&address=172.16.0.2/32,[fd01::2]/128",
        "&reserved=83,128,39&udp=false#WG",
    ),
    concat!(
        "mierus://user:sample@192.0.2.10?port=2999&protocol=TCP&port=4000-4005&protocol=UDP",
        "&multiplexing=MULTIPLEXING_LOW#Multi",
    ),
    "socks5h://user:sample@192.0.2.11:1080#Socks",
];

const FRAGMENT: &str = "\
proxies:
  - &base {name: DIRECT, type: socks5, server: 192.0.2.21, port: 1080}
  - {<<: *base, name: Edge, port: 1081}
  - {<<: *base, name: Edge, port: 1082}
  - {<<: *base, name: Proxy, port: 1083}
";

const NATIVE: &str = "\
# This provider's group and routing must survive unmodified.
proxies:
  - {name: Native, type: http, server: 192.0.2.31, port: 8080}
proxy-groups:
  - {name: Provider, type: select, proxies: [Native, DIRECT]}
rules:
  - MATCH,Provider
";

fn fixtures() -> TestResult<[(SourceKind, Vec<u8>); 3]> {
    let encoded = STANDARD.encode(LINKS.join("\n"));
    let mut gzip = Vec::new();
    GzEncoder::new(encoded.as_bytes(), Compression::fast()).read_to_end(&mut gzip)?;
    let mut zlib = Vec::new();
    ZlibEncoder::new(FRAGMENT.as_bytes(), Compression::fast()).read_to_end(&mut zlib)?;
    let headers = concat!(
        "Content-Encoding: gzip\r\n",
        "Subscription-Userinfo: upload=7; download=21679083060.1; total=50000000000; expire=1234\r\n",
        "Content-Disposition: attachment; filename*=UTF-8''%E8%8A%82%E7%82%B9%20List.yaml\r\n",
        "Profile-Update-Interval: 4\r\n",
    );
    Ok([
        (SourceKind::ShareLinks, reply(200, headers, &gzip)),
        (SourceKind::ClashProxiesFragment, reply(200, "", &zlib)),
        (
            SourceKind::ClashYaml,
            reply(200, "", format!("\u{feff}{NATIVE}").as_bytes()),
        ),
    ])
}

fn check_links(fetched: &FetchedSubscription, nodes: &[Value]) {
    assert_eq!(
        fetched.metadata.usage,
        Some(SubscriptionUsage {
            upload: 7,
            download: 21_679_083_060,
            total: 50_000_000_000,
            expire: 1234,
        })
    );
    assert_eq!(
        fetched.metadata.suggested_filename.as_deref(),
        Some("节点 List.yaml")
    );
    assert_eq!(fetched.metadata.update_interval_minutes, Some(240));
    let types: Vec<_> = nodes.iter().map(|node| &node["type"]).collect();
    assert_eq!(
        types,
        [
            "vless",
            "vmess",
            "trojan",
            "ss",
            "hysteria2",
            "tuic",
            "anytls",
            "naive",
            "wireguard",
            "mieru",
            "mieru",
            "socks5"
        ]
    );
    assert_eq!(nodes[0]["reality-opts"]["short-id"], "01");
    assert_eq!(nodes[1]["network"], "ws");
    assert_eq!(nodes[2]["grpc-opts"]["grpc-service-name"], "Tunnel");
    assert_eq!(nodes[3]["plugin"], "v2ray-plugin");
    assert_eq!(nodes[3]["plugin-opts"]["mode"], "websocket");
    assert_eq!(nodes[5]["uuid"], "00000000-0000-4000-8000-000000000001");
    assert_eq!(nodes[7]["protocol"], "https");
    assert_eq!(nodes[9]["transport"], "TCP");
    assert_eq!(nodes[10]["transport"], "UDP");
    assert_eq!(nodes[10]["port-range"], "4000-4005");
}

fn check_profile(fetched: &FetchedSubscription, compiled: &str) -> TestResult {
    let root = parse_mapping(compiled.as_bytes())?;
    let nodes = root["proxies"].as_array().ok_or("missing proxies")?;
    assert_eq!(root["mixed-port"], 7890);
    let groups = &root["proxy-groups"];
    let names: &[&str] = match fetched.kind {
        SourceKind::ShareLinks => {
            check_links(fetched, nodes);
            &[
                "DIRECT-1", "GLOBAL-1", "Proxy-1", "Auto-1", "Pair", "Pair-3", "anytls-7",
                "Pair-2", "WG", "Multi", "Multi-2", "Socks",
            ]
        }
        SourceKind::ClashProxiesFragment => {
            assert!(
                nodes
                    .iter()
                    .all(|n| n["server"] == "192.0.2.21" && n["type"] == "socks5")
            );
            assert_eq!(nodes[2]["port"], 1082);
            &["DIRECT-1", "Edge", "Edge-2", "Proxy-1"]
        }
        SourceKind::ClashYaml => {
            assert_eq!(fetched.yaml, format!("\u{feff}{NATIVE}").as_bytes());
            assert_eq!(groups[0]["name"], "Provider");
            assert_eq!(root["rules"], json!(["MATCH,Provider"]));
            return Ok(());
        }
    };
    let actual: Vec<_> = nodes.iter().map(|n| &n["name"]).collect();
    assert_eq!(actual, names);
    let choices: Vec<_> = ["Auto", "DIRECT"]
        .into_iter()
        .chain(names.iter().copied())
        .collect();
    assert_eq!(groups[0]["name"], "Proxy");
    assert_eq!(groups[0]["proxies"], json!(choices));
    assert_eq!(groups[1]["name"], "Auto");
    assert_eq!(groups[1]["proxies"], json!(names));
    assert_eq!(root["rules"][7], "MATCH,Proxy");
    assert!(!compiled.contains("GEOIP") && !compiled.contains("GEOSITE"));
    Ok(())
}

async fn compiled_profiles() -> TestResult<Vec<(SourceKind, String)>> {
    let runtime = settings()?;
    let options = FetchOptions {
        strategy: ProxyStrategy::Direct,
        timeout: Duration::from_secs(5),
        ..FetchOptions::default()
    };
    let mut profiles = Vec::new();
    for (kind, wire) in fixtures()? {
        let server = Server::start(vec![wire]).await?;
        let fetched = fetch_with_fallback(
            &ReqwestTransport,
            &server.source()?,
            &ProxyEndpoints::default(),
            &options,
            &runtime,
        )
        .await?;
        assert_eq!(server.requests().await?.len(), 1);
        assert_eq!(fetched.route, TransportRoute::Direct);
        assert_eq!(fetched.kind, kind);
        let compiled = mihomo_config::compile_profile(
            &fetched.yaml,
            mihomo_config::ProfileMode::Preserve,
            kind == SourceKind::ClashProxiesFragment,
            &runtime,
            None,
        )?;
        check_profile(&fetched, &compiled)?;
        profiles.push((kind, compiled));
        let extracted = mihomo_config::compile_profile(
            &fetched.yaml,
            mihomo_config::ProfileMode::ExtractNodes,
            kind == SourceKind::ClashProxiesFragment,
            &runtime,
            None,
        )?;
        let desktop = parse_mapping(extracted.as_bytes())?;
        assert_eq!(
            desktop["rule-providers"]["cn-domains"]["path"],
            "./rules/cn-domains.mrs"
        );
        assert!(extracted.contains("MATCH,节点选择"));
        profiles.push((kind, extracted));
    }
    Ok(profiles)
}

#[tokio::test]
async fn loopback_subscriptions_compile_without_kernel() -> TestResult {
    assert_eq!(compiled_profiles().await?.len(), 6);
    Ok(())
}

fn validate(binary: &Path, kind: SourceKind, yaml: &str) -> TestResult {
    let home = tempfile::tempdir()?;
    assert!(fs::read_dir(home.path())?.next().is_none());
    let config = home.path().join("compiled.yaml");
    fs::write(&config, yaml)?;
    let mut child = Command::new(binary)
        .current_dir(home.path())
        .arg("-t")
        .arg("-d")
        .arg(home.path())
        .arg("-f")
        .arg(&config)
        .stdin(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            assert!(status.success(), "kernel rejected {kind:?} with {status}");
            return Ok(());
        }
        if start.elapsed() >= Duration::from_secs(30) {
            child.kill()?;
            child.wait()?;
            return Err(format!("kernel validation timed out for {kind:?}").into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
#[ignore = "Hyper-V guest only, requires MIHOMO_VM_OS_TESTS=1 and MIHOMO_VM_BINARY"]
async fn guest_kernel_accepts_fetched_and_synthesized_subscriptions() -> TestResult {
    if env::var("MIHOMO_VM_OS_TESTS").as_deref() != Ok("1") {
        return Err("VM tests require explicit guest opt-in".into());
    }
    let binary = PathBuf::from(env::var_os("MIHOMO_VM_BINARY").ok_or("missing guest binary path")?);
    if !binary.is_absolute() || !binary.is_file() {
        return Err("expected absolute path to guest kernel".into());
    }
    let version = Command::new(&binary).arg("-v").output()?;
    let banner = String::from_utf8(version.stdout)?;
    assert!(
        version.status.success()
            && banner.contains("Mihomo Meta v1.19.36 ")
            && banner.contains("with_gvisor")
    );
    for (kind, compiled) in compiled_profiles().await? {
        validate(&binary, kind, &compiled)?;
    }
    Ok(())
}
