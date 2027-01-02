//! Exercise the real CLI against a private profile store and loopback HTTP.
//! No service, installed profile, system proxy or core is needed.
#![forbid(unsafe_code)]

use std::{
    fs, io,
    path::Path,
    process::{Command, Output},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn serve(listener: TcpListener) -> io::Result<()> {
    for _ in 0..8 {
        let (mut socket, _) = listener.accept().await?;
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            if request.len() >= 16_384 || socket.read_buf(&mut request).await? == 0 {
                return Err(io::Error::other("invalid HTTP request"));
            }
        }
        let (status, body) = if request.starts_with(b"GET /missing?") {
            ("404 Not Found", "privateBody")
        } else {
            ("200 OK", "socks5://user:privateBody@192.0.2.1:1080#Test")
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await?;
        socket.shutdown().await?;
    }
    Ok(())
}

async fn ctl(dir: &Path, args: &[&str]) -> TestResult<Output> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mihomo-ctl"));
    cmd.env_remove("RUST_LOG")
        .args(["--service-name", "MeridianIsolatedCliTest"])
        .args(["--pipe-name", r"\\.\pipe\MeridianIsolatedCliTest"])
        .arg("--data-dir")
        .arg(dir)
        .arg("--inbox-dir")
        .arg(dir.join("inbox"))
        .arg("profile")
        .args(args);
    let out = tokio::task::spawn_blocking(move || cmd.output()).await??;
    for bytes in [&out.stdout, &out.stderr] {
        assert!(!std::str::from_utf8(bytes)?.contains("private"));
    }
    Ok(out)
}

async fn report(dir: &Path, args: &[&str], code: i32) -> TestResult<Value> {
    let out = ctl(dir, args).await?;
    assert_eq!(
        out.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stderr, b"");
    if args.contains(&"--json") {
        assert_eq!(std::str::from_utf8(&out.stdout)?.lines().count(), 1);
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

#[tokio::test]
async fn profile_commands_keep_batch_results_on_stdout_even_when_one_refresh_fails() -> TestResult {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(serve(listener));
    let url = format!("http://privateUser:privatePass@{address}/sub?token=privateToken");
    for name in ["a.yaml", "b.yaml"] {
        let summary = report(
            dir,
            &[
                "import-url",
                name,
                &url,
                "--proxy",
                "direct",
                "--timeout-secs",
                "5",
                "--interval-minutes",
                "30",
                "--json",
            ],
            0,
        )
        .await?;
        assert_eq!(summary["config"], name);
        assert_eq!(summary["source_kind"], "share_links");
        assert_eq!(
            summary["masked_url"],
            format!("http://***@{address}/sub?***")
        );
        assert!(summary.get("url").is_none());
    }
    let all = report(dir, &["subscriptions"], 0).await?;
    assert_eq!(all.as_array().map(Vec::len), Some(2));
    assert_eq!(
        report(dir, &["subscription", "a.yaml", "--json"], 0).await?,
        all[0]
    );
    let one = report(dir, &["update", "a.yaml", "--json"], 0).await?;
    assert_eq!(one["revision"], 2);
    assert_eq!(
        report(dir, &["update", "--due", "--json"], 0).await?,
        json!([])
    );

    let missing = format!("http://{address}/missing?key=privateToken");
    let patched = report(
        dir,
        &["set-subscription", "a.yaml", "--url", &missing, "--json"],
        0,
    )
    .await?;
    assert_eq!(patched["revision"], 3);

    // Make both sources due without sleeping or changing the system clock.
    let index_path = dir.join("subscriptions.json");
    let mut index: Value = serde_json::from_slice(&fs::read(&index_path)?)?;
    for record in index["records"]
        .as_object_mut()
        .ok_or("missing records")?
        .values_mut()
    {
        record["last_updated_unix_ms"] = json!(1);
    }
    fs::write(index_path, serde_json::to_vec(&index)?)?;
    for args in [&["update", "--due", "--json"][..], &["update", "--all"][..]] {
        let outcomes = report(dir, args, 1).await?;
        assert_eq!(outcomes.as_array().map(Vec::len), Some(2));
        assert_eq!(outcomes[0]["config"], "a.yaml");
        assert_eq!(outcomes[0]["error"], "subscription returned HTTP 404");
        assert_eq!(outcomes[1]["config"], "b.yaml");
        assert!(outcomes[1]["error"].is_null());
    }
    let failed = ctl(dir, &["update", "a.yaml", "--json"]).await?;
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(failed.stdout, b"");
    let diagnostic: Value = serde_json::from_slice(&failed.stderr)?;
    assert_eq!(diagnostic["code"], "subscription_failed");
    timeout(Duration::from_secs(5), server).await???;
    Ok(())
}

#[tokio::test]
async fn profile_override_commands_disclose_text_only_on_explicit_read() -> TestResult {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let source = dir.join("raw.yaml");
    let patch = dir.join("layer.yaml");
    let yaml = "append-rules: ['DOMAIN,layer.example,DIRECT']\n";
    fs::write(&source, "rules: ['MATCH,DIRECT']")?;
    fs::write(&patch, yaml)?;
    let name = "work.yaml";
    let metadata = report(
        dir,
        &[
            "import",
            name,
            "Work",
            source.to_str().ok_or("invalid path")?,
            "--mode",
            "preserve",
        ],
        0,
    )
    .await?;
    let inspect = ["show-override", name, "--json"];
    assert_eq!(report(dir, &inspect, 0).await?, Value::Null);
    let args = [
        "set-override",
        name,
        patch.to_str().ok_or("invalid path")?,
        "--json",
    ];
    let saved = report(dir, &args, 0).await?;
    assert!(!saved.to_string().contains("layer.example"));
    assert_eq!(saved["metadata"]["sha256"], metadata["sha256"]);
    assert_eq!(saved["override_sha256"].as_str().map(str::len), Some(64));
    assert_eq!(report(dir, &inspect, 0).await?, yaml);
    let listed = report(dir, &["list"], 0).await?;
    assert_eq!(listed[0], saved["metadata"]);
    assert!(!listed.to_string().contains("layer.example"));
    assert!(listed[0].get("override_yaml").is_none());
    let candidate = report(dir, &["compile", name, "--json"], 0).await?;
    assert!(
        candidate
            .as_str()
            .is_some_and(|text| text.contains("layer.example"))
    );
    fs::write(&patch, "prepend-rules: [private, false]")?;
    let rejected = ctl(dir, &args).await?;
    assert!(!rejected.status.success());
    assert_eq!(rejected.stdout, b"");
    assert!(std::str::from_utf8(&rejected.stderr)?.contains("prepend-rules"));
    assert_eq!(report(dir, &inspect, 0).await?, yaml);
    let cleared = report(dir, &["clear-override", name], 0).await?;
    assert!(cleared["override_sha256"].is_null());
    assert_eq!(report(dir, &inspect, 0).await?, Value::Null);
    Ok(())
}
