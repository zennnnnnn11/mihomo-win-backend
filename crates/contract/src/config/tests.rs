use std::path::Path;

use super::{ConfigName, ConfigNameError, FindProcessMode, RuntimeSettings, TunSettings, TunStack};

#[test]
fn canonical_names_are_one_relative_component() {
    let longest = format!("{}.yaml", "a".repeat(64));
    for leaf in ["a.yaml", "9.yaml", "a-b_c.yaml", "com10.yaml", &longest] {
        let name = leaf.parse::<ConfigName>().unwrap();
        assert_eq!(name.as_str(), leaf);
        assert_eq!(name.to_string(), leaf);
        let base = Path::new("runtime");
        let joined = base.join(&name);
        assert_eq!(joined.parent(), Some(base));
        assert_eq!(joined.file_name().unwrap(), leaf);
        let encoded = serde_json::to_string(&name).unwrap();
        assert_eq!(serde_json::from_str::<ConfigName>(&encoded).unwrap(), name);
    }
}

#[test]
fn tun_defaults_to_mips_and_rejects_zero_mtu() {
    let mut value = serde_json::json!({"enable":true,"auto_route":true,"strict_route":false});
    let tun: TunSettings = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(TunSettings::default().stack, TunStack::Mips);
    assert!(!TunSettings::default().enable);
    assert!(TunSettings::default().auto_route);
    assert!(!TunSettings::default().strict_route);
    assert_eq!(tun.stack, TunStack::Mips);
    assert_eq!(tun.mtu, None);
    let encoded = serde_json::to_value(tun).unwrap();
    assert_eq!(encoded["stack"], "mips");
    assert!(encoded.get("mtu").is_none());
    value["mtu"] = 1500.into();
    for stack in ["mips", "mixed", "system", "gvisor"] {
        value["stack"] = stack.into();
        let settings: TunSettings = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(settings.mtu.unwrap().get(), 1500);
        assert_eq!(serde_json::to_value(settings).unwrap(), value);
    }
    value["mtu"] = 0.into();
    assert!(serde_json::from_value::<TunSettings>(value).is_err());
}

#[test]
fn reject_windows_paths_aliases_and_noncanonical_leaves() {
    let too_long = format!("{}.yaml", "a".repeat(65));
    for invalid in [
        "",
        ".",
        "..",
        ".yaml",
        "_x.yaml",
        "-x.yaml",
        "a.yml",
        "a.YAML",
        "A.yaml",
        "a..yaml",
        "x.yaml.",
        "x.yaml ",
        "x .yaml",
        "a\0b.yaml",
        "a\nb.yaml",
        "../a.yaml",
        r"..\a.yaml",
        "a/b.yaml",
        r"a\b.yaml",
        "/x.yaml",
        r"\x.yaml",
        r"C:\x.yaml",
        "C:x.yaml",
        r"\\server\share\x.yaml",
        r"\\?\C:\x.yaml",
        r"\\.\pipe\x.yaml",
        "x.yaml:stream.yaml",
        "x:stream.yaml",
        "x~1.yaml",
        "com¹.yaml",
        "lpt².yaml",
        "ａ.yaml",
        "conin$.yaml",
        "conout$.yaml",
        &too_long,
    ] {
        assert!(invalid.parse::<ConfigName>().is_err(), "{invalid:?}");
        let encoded = serde_json::to_string(invalid).unwrap();
        assert!(
            serde_json::from_str::<ConfigName>(&encoded).is_err(),
            "{invalid:?}"
        );
    }
}

#[test]
fn reject_reserved_device_stems_even_with_extensions() {
    for stem in [
        "con", "prn", "nul", "aux", "com0", "com1", "com9", "lpt0", "lpt9",
    ] {
        assert_eq!(
            format!("{stem}.yaml").parse::<ConfigName>(),
            Err(ConfigNameError::ReservedDevice)
        );
    }
}

#[test]
fn runtime_requires_a_port_dns_and_explicit_tun_state() {
    let defaults: RuntimeSettings =
        serde_json::from_str(r#"{"mixed_port":7890,"primary_dns":"192.0.2.1"}"#).unwrap();
    assert_eq!(defaults.find_process_mode, FindProcessMode::Strict);
    assert!(!defaults.allow_lan);
    assert!(!defaults.tun.enable);
    for json in [
        r#"{"mixed_port":0,"primary_dns":"192.0.2.1"}"#,
        r#"{"mixed_port":7890}"#,
        r#"{"mixed_port":7890,"primary_dns":"system"}"#,
        r#"{"mixed_port":7890,"primary_dns":"192.0.2.1","tun":{"stack":"mixed","auto_route":true,"strict_route":true}}"#,
    ] {
        assert!(serde_json::from_str::<RuntimeSettings>(json).is_err());
    }
}

#[test]
fn old_indexes_preserve_the_source_and_unknown_modes_fail_closed() {
    use super::{ProfileMetadata, ProfileMode};
    let mut data = serde_json::json!({
        "config":"a.yaml", "display_name":"A", "modified_at_unix_ms":1, "sha256":"00".repeat(32)
    });
    let old: ProfileMetadata = serde_json::from_value(data.clone()).unwrap();
    assert_eq!(old.mode, ProfileMode::Preserve);
    assert!(!old.proxy_fragment);
    data["mode"] = "extract_nodes".into();
    let new: ProfileMetadata = serde_json::from_value(data.clone()).unwrap();
    assert_eq!(new.mode, ProfileMode::ExtractNodes);
    assert_eq!(serde_json::to_value(new).unwrap()["mode"], "extract_nodes");
    data["mode"] = "unknown".into();
    assert!(serde_json::from_value::<ProfileMetadata>(data).is_err());
}
