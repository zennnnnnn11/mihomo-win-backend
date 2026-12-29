use std::{borrow::Cow, net::Ipv6Addr};

use crate::{Error, Result, status::ProxySettings};

const MAX_BYPASS_BYTES: usize = 32_767;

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

/// Prepare a semicolon-delimited bypass preference (W-024, W-029).
/// Keep opaque patterns, order, duplicates and IPv6 spelling. Never use this
/// to decide whether a live snapshot still belongs to us.
///
/// # Errors
/// Rejects controls other than ASCII whitespace and lists exceeding the
/// preference byte limit before or after adding brackets.
pub fn normalize_bypass(value: &str) -> Result<Cow<'_, str>> {
    // U+0085 is Unicode whitespace but WinINet rejects it as a C1 control.
    // Rust's ASCII whitespace predicate would exclude vertical tab.
    if value.len() > MAX_BYPASS_BYTES
        || value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t'..='\r'))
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
            ("*.*;::1;*.*;::1", "*.*;[::1];*.*;[::1]"),
            (
                "http://example.test/;10.0.0.0/8",
                "http://example.test;10.0.0.0/8",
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
            "2001:db8::/32;https://host/path;http://[::1]:80",
            "foo::bar;::xyz;fe80::1%;fe80::1%a%b;fe80::1%eth0:80",
        ] {
            assert_eq!(normalize_bypass(opaque)?, opaque);
        }
        Ok(())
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
