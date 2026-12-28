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

/// Prepare a semicolon-delimited bypass list for a per-connection write (W-024).
/// Keep opaque patterns, order, duplicates and IPv6 spelling. Never use this
/// to decide whether a live snapshot still belongs to us.
///
/// # Errors
/// Rejects embedded NULs and lists exceeding the preference byte limit
/// before or after adding brackets.
pub fn normalize_bypass(value: &str) -> Result<Cow<'_, str>> {
    if value.len() > MAX_BYPASS_BYTES || value.contains('\0') {
        return Err(Error::Invalid("proxy bypass list"));
    }
    if !value.contains([':', '/']) {
        return Ok(Cow::Borrowed(value));
    }
    let mut result = String::with_capacity(value.len());
    let mut first = true;
    for raw in value.split(';') {
        let trimmed = raw.trim();
        let token = trimmed.trim_end_matches(|c: char| c == '/' || c.is_whitespace());
        if token.is_empty() && !trimmed.is_empty() {
            continue; // A slash-only entry has no host.
        }
        if !first {
            result.push(';');
        }
        first = false;
        if bare_ipv6(token) {
            result.push('[');
            result.push_str(token);
            result.push(']');
        } else if token != trimmed {
            result.push_str(token);
        } else {
            result.push_str(raw);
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

pub(super) fn for_write(mut settings: ProxySettings) -> Result<ProxySettings> {
    if let Some(bypass) = &mut settings.bypass
        && let Cow::Owned(normalized) = normalize_bypass(bypass)?
    {
        *bypass = normalized;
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
            " ;*.例子.test;;EXAMPLE;EXAMPLE;",
        ] {
            assert_eq!(normalize_bypass(opaque)?, opaque);
        }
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
