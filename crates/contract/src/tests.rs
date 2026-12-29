use std::{fmt::Debug, num::NonZeroU64};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;

use crate::{
    controller::{ConnectionIntervalMs, Connections, GroupKind, LogEntry, LogSeverity, ProxyGroup},
    update::{Asset, Sha256Digest, UpdateManifest, UpdateProgress, UpdateStage},
    windows::{ProxyOwnership, ProxySettings, SystemProxyStatus},
};

fn round_trip<T: Serialize + DeserializeOwned + Eq + Debug>(value: &T) {
    let bytes = serde_json::to_vec(value).unwrap();
    let decoded: T = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(&decoded, value);
}

#[test]
fn manifests_require_a_full_hex_digest_and_nonzero_size() {
    let manifest = UpdateManifest {
        asset: Asset::Core,
        version: "1.19.36".into(),
        url: "https://example.invalid/core".parse().unwrap(),
        size_bytes: NonZeroU64::new(512).unwrap(),
        sha256: Sha256Digest([0xab; 32]),
    };
    round_trip(&manifest);
    let value = serde_json::to_value(&manifest).unwrap();
    assert_eq!(value["sha256"], "ab".repeat(32));
    assert_eq!(manifest.sha256.to_string(), "ab".repeat(32));
    assert_eq!(Sha256Digest([1; 32]).to_string(), "01".repeat(32));
    for invalid in [
        json!(null),
        json!("ab".repeat(31)),
        json!("ab".repeat(33)),
        json!("zz".repeat(32)),
    ] {
        let mut bad = value.clone();
        bad["sha256"] = invalid;
        assert!(serde_json::from_value::<UpdateManifest>(bad).is_err());
    }
    let mut zero = value.clone();
    zero["size_bytes"] = json!(0);
    assert!(serde_json::from_value::<UpdateManifest>(zero).is_err());
    let mut missing = value;
    missing.as_object_mut().unwrap().remove("sha256");
    assert!(serde_json::from_value::<UpdateManifest>(missing).is_err());

    round_trip(&UpdateProgress {
        asset: Asset::Mrs {
            key: "private".parse().unwrap(),
        },
        stage: UpdateStage::Downloading {
            received_bytes: 12,
            total_bytes: manifest.size_bytes,
        },
    });
}

#[test]
fn connection_interval_enforces_minimum_even_on_decode() {
    for value in ["-1", "0", "99", "100.5", "4294967296"] {
        assert!(serde_json::from_str::<ConnectionIntervalMs>(value).is_err());
    }
    assert!(ConnectionIntervalMs::try_from(99).is_err());
    let minimum = ConnectionIntervalMs::try_from(100).unwrap();
    assert_eq!(minimum.get(), 100);
    assert_eq!(serde_json::to_string(&minimum).unwrap(), "100");
    round_trip(&minimum);
}

#[test]
fn observations_preserve_unicode_counters_and_native_proxy_expressions() {
    round_trip(&ProxyGroup {
        name: "出口".into(),
        kind: GroupKind::Selector,
        members: vec!["日本".into(), "DIRECT".into()],
        selected: Some("日本".into()),
        fixed: None,
    });
    round_trip(&Connections {
        upload_total_bytes: u64::MAX,
        download_total_bytes: 1 << 54,
        connections: Vec::new(),
    });
    round_trip(&LogEntry {
        received_at_unix_ms: 1234,
        severity: LogSeverity::Warning,
        payload: "λ\n\"sample\"".into(),
    });
    round_trip(&SystemProxyStatus {
        connection: None,
        current: ProxySettings {
            flags: 3,
            server: Some("http=proxy:3128;https=secure:443".into()),
            bypass: Some("*.internal;<local>".into()),
            auto_config_url: None,
        },
        ownership: ProxyOwnership::RestorePending,
    });
}

#[test]
fn delay_overrides_are_bounded_before_url_normalization() {
    use crate::controller::{DelayProbeOverride, valid_probe_url};

    let mut probe = DelayProbeOverride::default();
    assert!(probe.is_valid() && probe.is_empty());
    for input in [
        "http://example.org",
        "https://[::1]:8080/a?b=c&d=e",
        "https://example.org/path%20with%20spaces",
    ] {
        probe.url = Some(input.into());
        assert!(probe.is_valid());
        assert!(!format!("{probe:?}").contains(input));
        round_trip(&probe);
    }
    for input in [
        "",
        "file:///C:/file",
        "ftp://example.org",
        "https://",
        "http:///host",
        "https://@example.org",
        "https://user:pass@host",
        "http://host:0",
        "http://example.org:65536",
        "http://host\\@other",
        "http://a\tb",
        "http://a/\n",
        " https://a",
        "http://a/\u{7f}",
        "http:host/path://other",
        &format!("https://a/{}", "x".repeat(2048)),
    ] {
        assert!(!valid_probe_url(input), "{input:?}");
    }
    for (ms, allowed) in [
        (0, false),
        (499, false),
        (500, true),
        (30_000, true),
        (30_001, false),
        (32_768, false),
    ] {
        probe.timeout_ms = Some(ms);
        assert_eq!(probe.is_valid(), allowed);
    }
}
