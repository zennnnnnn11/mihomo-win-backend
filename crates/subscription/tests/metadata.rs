use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::{HeaderMap, HeaderValue, header::CONTENT_DISPOSITION};
use mihomo_subscription::{
    SubscriptionError, SubscriptionMetadata, SubscriptionUrl, SubscriptionUsage, mask_url,
    suggested_filename,
};
use url::Url;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn request_parts_repair_only_the_first_path_ampersand_without_a_query() -> TestResult {
    for (input, target) in [
        ("sub&token=123", "sub?token=123"),
        ("a%20b&first=a&last=b#ignore", "a%20b?first=a&last=b"),
        ("a%26b", "a%26b"),
        ("a&b?c=d", "a&b?c=d"),
        ("a&b?", "a&b?"),
        ("sub#x&token=y", "sub"),
    ] {
        let source = SubscriptionUrl::parse(&format!("https://example.com/{input}"))?;
        let (url, auth) = source.request_parts()?;
        assert_eq!(url.as_str(), format!("https://example.com/{target}"));
        assert!(auth.is_none());
    }
    Ok(())
}

#[test]
fn credentials_are_decoded_once_and_sensitive() -> TestResult {
    for (userinfo, decoded) in [
        ("us%40er:p%3Aa%2B%25%2F", "us@er:p:a+%/"),
        ("user", "user:"),
        (":%E5%AF%86%E7%A0%81", ":密码"),
        ("a+b:b%2520", "a+b:b%20"),
    ] {
        let source: SubscriptionUrl = format!("http://{userinfo}@example.com/sub#title").parse()?;
        let (target, auth) = source.request_parts()?;
        assert_eq!(target.as_str(), "http://example.com/sub");
        let auth = auth.ok_or("missing auth")?;
        assert!(auth.is_sensitive());
        assert_eq!(auth, format!("Basic {}", STANDARD.encode(decoded)));
        assert!(!format!("{auth:?}").contains("Basic"));
    }
    Ok(())
}

#[test]
fn redaction_is_fail_closed_for_bad_urls_and_opaque_components() -> TestResult {
    let raw = "https://secretUser:secretPass@[::1]:8443/api/v1/sub/longsecret1234567890/tiny?secretKey=secretValue&extra#secretTitle";
    let src = SubscriptionUrl::parse(raw)?;
    assert_eq!(
        src.masked(),
        "https://***@[::1]:8443/api/v1/sub/***/***?***#***"
    );
    assert_eq!(mask_url(raw), src.masked());
    assert!(!format!("{src:?}").contains("secret"));
    for raw in [
        "",
        "https://",
        "https:///secret",
        "mailto:secret",
        "file:///secret",
        "ftp://secret",
        "http://example.com/\0secret",
        "http://example.com/\nsecret",
        "https://example.com/\u{7f}secret",
    ] {
        let err = SubscriptionUrl::parse(raw)
            .err()
            .ok_or("expected failure")?;
        assert_eq!(err, SubscriptionError::InvalidUrl);
        assert!(!format!("{err:?} {err}").contains("secret"));
        assert_eq!(mask_url(raw), "***");
    }
    Ok(())
}

#[test]
fn usage_prefers_standard_header_and_preserves_exact_integers() {
    let mut h = HeaderMap::new();
    h.insert("X-AmZ-Meta-Subscription-Userinfo", HeaderValue::from_static(
        "UpLoad = 123 ; download = 21679083060.1 ; Toto=99; TOTAL=18446744073709551615;expire=1.25e3"
    ));
    assert_eq!(
        SubscriptionUsage::from_headers(&h),
        Some(SubscriptionUsage {
            upload: 123,
            download: 21_679_083_060,
            total: u64::MAX,
            expire: 1250
        })
    );
    h.insert(
        "Subscription-Userinfo",
        HeaderValue::from_static("upload=9; download=0.999; total=3.5; expire=1000"),
    );
    assert_eq!(
        SubscriptionUsage::from_headers(&h),
        Some(SubscriptionUsage {
            upload: 9,
            download: 0,
            total: 3,
            expire: 1000
        })
    );
}

#[test]
fn invalid_counters_never_saturate_or_erase_a_valid_counter() {
    let mut h = HeaderMap::new();
    h.insert(
        "notsubscription-userinfo",
        HeaderValue::from_static("upload=1"),
    );
    h.insert(
        "x-subscription-userinfo",
        HeaderValue::from_static(
            "upload=-1;download=NaN;total=18446744073709551616;expire=inf;other=99;bad",
        ),
    );
    assert_eq!(SubscriptionUsage::from_headers(&h), None);
    h.insert(
        "subscription-userinfo",
        HeaderValue::from_static("total=4;total=1e30;upload=-0.1;download=5;expire=1e309"),
    );
    assert_eq!(
        SubscriptionUsage::from_headers(&h),
        Some(SubscriptionUsage {
            upload: 0,
            download: 5,
            total: 4,
            expire: 0
        })
    );
}

#[test]
fn filename_handles_quoted_pairs_extended_values_and_unsafe_fallbacks() -> TestResult {
    let url = Url::parse("https://panel.example/download/My%20Profile.yaml?secret")?;
    for (header, expected) in [
        (
            r#"attachment; filename="ascii.yaml"; FILENAME*=UTF-8'en'%E4%B8%AD%20A.yaml"#,
            "中 A.yaml",
        ),
        (
            "attachment; filename*=ISO-8859-1''caf%E9; filename=a",
            "café",
        ),
        (
            r#"attachment; filename="a;b\;c\"d.yaml"; size=42"#,
            "a;b;c\"d.yaml",
        ),
        (
            r#"attachment; filename="x;filename*=UTF-8''fake"; other=z"#,
            "x;filename*=UTF-8''fake",
        ),
        ("attachment; filename=plain; filename*=UTF-8''%ZZ", "plain"),
        (
            r#"attachment; filename*=utf-8''..%2Fsecret; filename="safe""#,
            "safe",
        ),
        ("attachment; filename*=utf-8''x%00y", "My Profile.yaml"),
        (r#"attachment; filename="a\\b""#, "My Profile.yaml"),
        (r#"attachment; filename="   ""#, "My Profile.yaml"),
        (r#"attachment; filename="../x""#, "My Profile.yaml"),
        (r#"attachment; filename="unterminated"#, "My Profile.yaml"),
    ] {
        let mut h = HeaderMap::new();
        h.insert(CONTENT_DISPOSITION, HeaderValue::from_str(header)?);
        assert_eq!(
            suggested_filename(&h, &url).as_deref(),
            Some(expected),
            "{header}"
        );
    }
    for leaf in ["", "%20", "%2e%2e%2Fprivate", "bad%5Cpath", "%0a", "%FF"] {
        let url = Url::parse(&format!("https://example.com/{leaf}"))?;
        assert_eq!(suggested_filename(&HeaderMap::new(), &url), None);
    }
    Ok(())
}

#[test]
fn interval_and_web_page_are_validated_independently() -> TestResult {
    let url = Url::parse("https://example.com/secretFilename")?;
    for (hours, minutes) in [
        ("0", None),
        ("-1", None),
        ("2.0", None),
        (" 3 ", Some(180)),
        ("18446744073709551615", None),
    ] {
        let mut h = HeaderMap::new();
        h.insert("Profile-Update-Interval", HeaderValue::from_str(hours)?);
        h.insert(
            "profile-web-page-url",
            HeaderValue::from_static("https://panel.example/page?a=secretValue"),
        );
        let info = SubscriptionMetadata::from_headers(&h, &url);
        assert_eq!(info.update_interval_minutes, minutes);
        assert_eq!(
            info.web_page_url.as_ref().and_then(Url::query),
            Some("a=secretValue")
        );
        assert!(!format!("{info:?}").contains("secret"));
    }
    for value in [
        "file:///x",
        "ftp://example.com",
        "javascript:x",
        "https://",
        "/page",
    ] {
        let mut h = HeaderMap::new();
        h.insert("profile-web-page-url", HeaderValue::from_str(value)?);
        assert_eq!(
            SubscriptionMetadata::from_headers(&h, &url).web_page_url,
            None
        );
    }
    Ok(())
}
