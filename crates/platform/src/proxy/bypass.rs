use std::{borrow::Cow, net::Ipv6Addr};

use crate::{Error, Result, status::ProxySettings};

const MAX_BYPASS_BYTES: usize = 32_767;

// Union of Unicode 17.0 General_Category=Cf (extracted/DerivedGeneralCategory.txt)
// and Default_Ignorable_Code_Point (DerivedCoreProperties.txt), plus U+1806,
// the remaining entry in RFC 3454 table B.1. See W-030 for the data sources.
fn format_or_ignorable(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00ad
            | 0x034f
            | 0x0600..=0x0605
            | 0x061c
            | 0x06dd
            | 0x070f
            | 0x0890..=0x0891
            | 0x08e2
            | 0x115f..=0x1160
            | 0x17b4..=0x17b5
            | 0x1806
            | 0x180b..=0x180f
            | 0x200b..=0x200f
            | 0x202a..=0x202e
            | 0x2060..=0x206f
            | 0x3164
            | 0xfe00..=0xfe0f
            | 0xfeff
            | 0xffa0
            | 0xfff0..=0xfffb
            | 0x110bd
            | 0x110cd
            | 0x13430..=0x1343f
            | 0x1bca0..=0x1bca3
            | 0x1d173..=0x1d17a
            | 0xe0000..=0xe0fff
    )
}

fn bare_ipv6(token: &str) -> bool {
    let address = match token.split_once('%') {
        Some((address, zone)) => {
            if zone.is_empty()
                || !zone
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
            {
                return false;
            }
            address
        }
        None => token,
    };
    address.parse::<Ipv6Addr>().is_ok()
}

// Only a scheme separator can survive trailing-slash repair. A bare IPv6
// literal (including one ending in ::) has already been handled by the caller.
fn valid_slash_entry(trimmed: &str) -> bool {
    let Some((scheme, authority)) = trimmed.split_once("://") else {
        // Reject CIDR, paths, and a missing host trimmed from e.g. "http://".
        return !trimmed.contains('/') && !trimmed.ends_with(':');
    };
    // RFC 3986 section 3.1, plus WinINet's wildcard scheme.
    if scheme != "*"
        && !(scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)))
    {
        return false;
    }
    // Colons inside a bracketed literal are part of the address, not a port.
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !authority.ends_with(']') => {
            if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err() {
                return false;
            }
            host
        }
        _ => authority,
    };
    if let Some(address) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return bare_ipv6(address);
    }
    !host.is_empty() && !host.contains(['/', '\\', ':', '[', ']', '@', '?', '#'])
}

/// Prepare a semicolon-delimited bypass preference (W-024, W-029, W-030).
/// Keep opaque patterns, order, duplicates and IPv6 spelling. Never use this
/// to decide whether a live snapshot still belongs to us.
///
/// # Errors
/// Rejects unsupported controls, format or ignorable characters, invalid slash
/// syntax and lists exceeding the byte limit before or after adding brackets.
pub fn normalize_bypass(value: &str) -> Result<Cow<'_, str>> {
    // U+0085 is Unicode whitespace but WinINet rejects it as a C1 control.
    // Rust's ASCII whitespace predicate would exclude vertical tab.
    if value.len() > MAX_BYPASS_BYTES
        || value
            .chars()
            .any(|c| (c.is_control() && !matches!(c, '\t'..='\r')) || format_or_ignorable(c))
    {
        return Err(Error::Invalid("proxy bypass list"));
    }
    let mut result = String::with_capacity(value.len());
    for raw in value.split(|c: char| matches!(c, ';' | ',') || c.is_whitespace()) {
        let token = raw.trim_end_matches('/');
        if token.is_empty() {
            continue;
        }
        if !result.is_empty() {
            result.push(';');
        }
        if token.contains(':') && bare_ipv6(token) {
            result.push('[');
            result.push_str(token);
            result.push(']');
        } else {
            if raw.contains('/') && !valid_slash_entry(token) {
                return Err(Error::Invalid("proxy bypass list"));
            }
            result.push_str(token);
        }
    }
    if result.len() > MAX_BYPASS_BYTES {
        return Err(Error::Invalid("proxy bypass list"));
    }
    Ok(if result == value {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(result)
    })
}

/// `WinINet` returns NULL for an empty list. Only collapse empties on the write side.
///
/// # Errors
/// Rejects invalid preferences as in [`normalize_bypass`].
pub fn bypass_for_write(value: Option<&str>) -> Result<Option<Cow<'_, str>>> {
    Ok(value
        .map(normalize_bypass)
        .transpose()?
        .filter(|s| !s.is_empty()))
}

pub(super) fn for_write(mut settings: ProxySettings) -> Result<ProxySettings> {
    match bypass_for_write(settings.bypass.as_deref())? {
        Some(Cow::Borrowed(_)) => (),
        Some(Cow::Owned(value)) => settings.bypass = Some(value),
        None => settings.bypass = None,
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bypass_repairs_are_token_local_and_idempotent() -> Result<()> {
        for (input, expected) in [
            ("localhost;::1;<local>", "localhost;[::1];<local>"),
            ("localhost;fe80::1;<local>", "localhost;[fe80::1];<local>"),
            ("fe80::1%12;FE80::2%eth0/", "[fe80::1%12];[FE80::2%eth0]"),
            (
                "::ffff:192.0.2.1;2001:0DB8::A",
                "[::ffff:192.0.2.1];[2001:0DB8::A]",
            ),
            (
                "localhost;example.test/;<local>",
                "localhost;example.test;<local>",
            ),
            ("localhost;/;<local>", "localhost;<local>"),
            ("///;  ::1///  ;[fe80::1%3]/;/", "[::1];[fe80::1%3]"),
            ("::1/;2001:db8::/;:://", "[::1];[2001:db8::];[::]"),
            ("*.*;::1;*.*;::1", "*.*;[::1];*.*;[::1]"),
            (
                "http://example.test/;https://[::1]:80/;*://*.例子.test///",
                "http://example.test;https://[::1]:80;*://*.例子.test",
            ),
            ("/", ""),
            ("", ""),
            (
                " ;*.例子.test;;EXAMPLE;EXAMPLE;",
                "*.例子.test;EXAMPLE;EXAMPLE",
            ),
            (
                "LocalHost,127.0.0.1, <LOCAL>;<-loopback>",
                "LocalHost;127.0.0.1;<LOCAL>;<-loopback>",
            ),
            (
                "; ,\t::1/\r\n,FE80::A%4;\u{3000}a/ b;;",
                "[::1];[FE80::A%4];a;b",
            ),
        ] {
            let actual = normalize_bypass(input)?;
            assert_eq!(actual, expected);
            assert_eq!(normalize_bypass(&actual)?, expected);
        }
        for opaque in [
            "localhost;127.*;10.*;*.example.test;<local>;<-loopback>",
            "[::1];[fe80::1%4]:8080;host:80;127.0.0.1:1234",
            "http://example.test;http://[::1]:80;ftp://example.test;*://example.test",
            "HTTP://[2001:DB8::];https://[fe80::1%4]:443;x+Y-2.0://*.例子.test:8080",
            "*.例子.test;café.test;cafe\u{301}.test;例え.テスト;مثال.test",
            "foo::bar;::xyz;fe80::1%;fe80::1%a%b;fe80::1%eth0:80",
        ] {
            assert_eq!(normalize_bypass(opaque)?, opaque);
        }
        Ok(())
    }

    #[test]
    fn reject_cidr_paths_and_incomplete_scheme_entries() {
        for entry in [
            "10.0.0.0/8",
            "2001:db8::/32",
            "[2001:db8::]/32",
            "https://[2001:db8::]/32",
            "https://host/path",
            "foo/bar",
            "/example.test",
            "//example.test",
            "://example.test",
            "http:/example.test",
            "http:///example.test",
            "http:/",
            "http://",
            "http:////",
            "*://",
            "1ftp://example.test",
            "bad_scheme://example.test",
            "a/b://example.test",
            "http://http://host",
            "http://http://",
            "http://:80",
            "http://host:",
            "http://host:65536",
            "http://host:+80",
            "http://host:80:80",
            "http://::1",
            "http://[::1",
            "http://[]",
            "http://user@host",
            "http://host?query",
            "http://host#fragment",
            "http://host\\path",
        ] {
            for trailing in ["", "/"] {
                let list = format!("localhost;{entry}{trailing};<local>");
                assert!(normalize_bypass(&list).is_err(), "{list:?}");
            }
        }
    }

    #[test]
    fn invisible_characters_reject_the_entire_list_without_changing_hostnames() {
        for c in [
            '\u{feff}',
            '\u{ad}',
            '\u{200b}',
            '\u{200c}',
            '\u{200d}',
            '\u{2060}',
            '\u{200e}',
            '\u{202e}', // Win11 probes
            '\u{600}',
            '\u{fff9}',
            '\u{110cd}',
            '\u{1343f}', // Cf only
            '\u{34f}',
            '\u{115f}',
            '\u{180f}',
            '\u{2065}',
            '\u{fe0f}',
            '\u{e0100}', // ignorable
            '\u{1806}',  // Nameprep B.1 only
        ] {
            for list in [
                c.to_string(),
                format!("{c}localhost;<local>"),
                format!("localhost;foo{c}bar;<local>"),
                format!("http://例{c}子.test/"),
            ] {
                assert!(normalize_bypass(&list).is_err(), "U+{:04X}", u32::from(c));
            }
        }
    }

    #[test]
    fn delimiters_and_controls_follow_the_wininet_write_contract() -> Result<()> {
        for separator in [
            ';', ',', ' ', '\t', '\r', '\n', '\u{b}', '\u{c}', '\u{a0}', '\u{3000}',
        ] {
            let raw = format!("{separator}foo{separator}{separator}bar{separator}");
            assert_eq!(normalize_bypass(&raw)?, "foo;bar");
            assert_eq!(bypass_for_write(Some(&format!("/{separator};,///")))?, None);
        }
        for c in ('\0'..='\u{1f}').chain('\u{7f}'..='\u{9f}') {
            if !matches!(c, '\t'..='\r') {
                assert!(normalize_bypass(&format!("a;{c};b")).is_err());
            }
        }
        assert_eq!(bypass_for_write(Some(""))?, None);
        assert_eq!(bypass_for_write(None)?, None);
        Ok(())
    }

    #[test]
    fn bypass_limit_applies_before_and_after_expansion() -> Result<()> {
        let max = "x".repeat(MAX_BYPASS_BYTES);
        assert_eq!(normalize_bypass(&max)?, max);
        assert!(normalize_bypass(&format!("{max}/")).is_err());
        let fits = format!("{};::1", "x".repeat(MAX_BYPASS_BYTES - 6));
        assert_eq!(normalize_bypass(&fits)?.len(), MAX_BYPASS_BYTES);
        assert!(normalize_bypass(&format!("x{fits}")).is_err());
        assert!(normalize_bypass("a;\0/;<local>").is_err());
        Ok(())
    }
}
