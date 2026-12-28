use std::{borrow::Cow, fmt};

use base64::{Engine as _, engine::general_purpose::STANDARD};

// Presence (rank) is independent of representability (value).
#[derive(Default)]
pub(super) struct Slot<T> {
    rank: u8,
    pub(super) value: Option<T>,
}

impl<T> Slot<T> {
    pub(super) fn offer(&mut self, rank: u8, value: Option<T>) {
        if self.rank == 0 || rank < self.rank {
            self.rank = rank;
            self.value = value;
        }
    }

    pub(super) fn is_set(&self) -> bool {
        self.rank != 0
    }

    pub(super) fn or_else(self, fallback: impl FnOnce() -> Option<T>) -> Option<T> {
        if self.is_set() {
            self.value
        } else {
            fallback()
        }
    }
}

impl<T> fmt::Debug for Slot<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Slot { <redacted> }")
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct ShareBody<'a> {
    pub(super) endpoint: &'a str,
    pub(super) query: Option<&'a str>,
    fragment: Option<&'a str>,
}

impl<'a> ShareBody<'a> {
    pub(super) fn new(payload: &'a str) -> Self {
        let (main, fragment) = cut(payload, '#');
        let (endpoint, query) = cut(main, '?');
        Self {
            endpoint,
            query,
            fragment,
        }
    }

    pub(super) fn name(self) -> Option<String> {
        self.fragment.map(decode)
    }

    pub(super) fn parameters(self) -> ShareParameters<'a> {
        ShareParameters {
            remaining: self.query.unwrap_or_default(),
            plugin: false,
        }
    }
}

fn cut(text: &str, separator: char) -> (&str, Option<&str>) {
    text.split_once(separator)
        .map_or((text, None), |(before, after)| (before, Some(after)))
}

#[derive(Clone, Copy)]
pub(super) struct ShareUri<'a> {
    pub(super) user_raw: Option<&'a str>,
    host: &'a str,
    port: &'a str,
}

impl<'a> ShareUri<'a> {
    fn split_path(endpoint: &str, base64_user_info: bool) -> (&str, &str) {
        // Standard Base64 can contain a slash before the first @.
        let start = if base64_user_info {
            endpoint.find('@').map_or(0, |i| i + 1)
        } else {
            0
        };
        endpoint[start..]
            .find('/')
            .map_or((endpoint, ""), |i| endpoint.split_at(start + i))
    }

    pub(super) fn read(endpoint: &'a str, base64_user_info: bool) -> Option<Self> {
        let (authority, _) = Self::split_path(endpoint, base64_user_info);
        let (user_raw, address) = authority
            .rsplit_once('@')
            .map_or((None, authority), |(user, address)| (Some(user), address));
        let address = address.trim_end();
        let (host, port) = if let Some(ip) = address.strip_prefix('[') {
            let (host, tail) = ip.split_once(']')?;
            (
                host,
                if tail.is_empty() {
                    ""
                } else {
                    tail.strip_prefix(':')?
                },
            )
        } else {
            address
                .split_once(':')
                .filter(|(_, port)| !port.contains(':'))
                .unwrap_or((address, ""))
        };
        if host.contains(['[', ']', '/', '\\']) || host.contains(char::is_whitespace) {
            return None;
        }
        Some(Self {
            user_raw,
            host,
            port,
        })
    }

    pub(super) fn server(self) -> Option<String> {
        (!self.host.is_empty()).then(|| decode(self.host))
    }

    pub(super) fn port(self) -> Option<i64> {
        integer(self.port)
    }

    pub(super) fn user_info(self) -> Option<String> {
        self.user_raw.map(decode)
    }

    pub(super) fn credentials(self) -> (Option<String>, Option<String>) {
        let Some(user) = self.user_raw else {
            return (None, None);
        };
        let (name, password) = cut(user, ':');
        (Some(decode(name)), password.map(decode))
    }
}

pub(super) struct ShareParameters<'a> {
    remaining: &'a str,
    plugin: bool,
}

impl<'a> ShareParameters<'a> {
    pub(super) fn plugin(text: &'a str) -> Self {
        Self {
            remaining: text,
            plugin: true,
        }
    }

    fn split(&self, text: &'a str, separator: char) -> (&'a str, Option<&'a str>) {
        if !self.plugin {
            return cut(text, separator);
        }
        let mut chars = text.char_indices();
        while let Some((i, ch)) = chars.next() {
            if ch == separator {
                return (&text[..i], Some(&text[i + 1..]));
            }
            if ch == '\\' {
                chars.next();
            }
        }
        (text, None)
    }
}

impl<'a> Iterator for ShareParameters<'a> {
    type Item = ShareParameter<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.remaining.is_empty() {
            let (item, rest) = self.split(self.remaining, if self.plugin { ';' } else { '&' });
            self.remaining = rest.unwrap_or_default();
            let (key, raw) = self.split(item, '=');
            if key.is_empty() {
                continue;
            }
            let key = if !self.plugin && key.contains('%') {
                Cow::Owned(decode(key))
            } else {
                Cow::Borrowed(key)
            };
            return Some(ShareParameter {
                key,
                raw,
                plugin: self.plugin,
            });
        }
        None
    }
}

pub(super) struct ShareParameter<'a> {
    pub(super) key: Cow<'a, str>,
    raw: Option<&'a str>,
    plugin: bool,
}

impl ShareParameter<'_> {
    pub(super) fn text(&self) -> String {
        let raw = self.raw.unwrap_or_default();
        if self.plugin {
            decode_plugin(raw)
        } else {
            decode(raw)
        }
    }

    fn scalar(&self) -> Cow<'_, str> {
        let raw = self.raw.unwrap_or_default();
        if self.plugin || !raw.contains('%') {
            Cow::Borrowed(raw)
        } else {
            Cow::Owned(decode(raw))
        }
    }

    pub(super) fn flag(&self) -> Option<bool> {
        if self.raw.is_none() {
            Some(true)
        } else {
            boolean(&self.scalar())
        }
    }

    pub(super) fn number(&self) -> Option<i64> {
        integer(&self.scalar())
    }

    pub(super) fn list(&self) -> Vec<String> {
        list(&self.text())
    }
}

macro_rules! redact_borrowed {
    ($($name:ident),+) => {
        $(
            impl fmt::Debug for $name<'_> {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str(concat!(stringify!($name), " { <redacted> }"))
                }
            }
        )+
    };
}
redact_borrowed!(ShareBody, ShareUri, ShareParameters, ShareParameter);

fn escaped_scalar(input: &str) -> Option<char> {
    let mut bytes = [0; 4];
    for (i, chunk) in input
        .as_bytes()
        .as_chunks::<3>()
        .0
        .iter()
        .take(4)
        .enumerate()
    {
        if chunk[0] != b'%' {
            break;
        }
        let first = char::from(chunk[1]).to_digit(16)?;
        // Like the decimal parser, .NET's hex parser accepts a trailing NUL.
        let byte = match chunk[2] {
            0 => first,
            low => first * 16 + char::from(low).to_digit(16)?,
        };
        bytes[i] = u8::try_from(byte).ok()?;
        if let Ok(text) = str::from_utf8(&bytes[..=i]) {
            return text.chars().next();
        }
    }
    None
}

// Decode complete UTF-8 scalars only. Preserve malformed escapes and literal '+'.
pub(super) fn decode(mut text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    while let Some(index) = text.find('%') {
        result.push_str(&text[..index]);
        text = &text[index..];
        if let Some(ch) = escaped_scalar(text) {
            result.push(ch);
            text = &text[ch.len_utf8() * 3..];
        } else {
            result.push('%');
            text = &text[1..];
        }
    }
    result.push_str(text);
    result
}

fn decode_plugin(input: &str) -> String {
    let mut chars = input.chars().peekable();
    let mut result = String::with_capacity(input.len());
    while let Some(ch) = chars.next() {
        if ch != '\\' || !matches!(chars.peek(), Some('\\' | ';' | '=' | ':')) {
            result.push(ch);
        } else if let Some(escaped) = chars.next() {
            result.push(escaped);
        }
    }
    result
}

pub(super) fn decode_base64(input: &str) -> Option<String> {
    let mut normalized = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '-' => normalized.push('+'),
            '_' => normalized.push('/'),
            c if c.is_whitespace() => (),
            c if c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=') => normalized.push(c),
            _ => return None,
        }
    }
    match normalized.len() % 4 {
        1 => return None,
        2 => normalized.push_str("=="),
        3 => normalized.push('='),
        _ => (),
    }
    String::from_utf8(STANDARD.decode(normalized).ok()?).ok()
}

pub(super) fn integer(value: &str) -> Option<i64> {
    // Invariant NumberStyles.Integer permits ASCII whitespace and trailing NULs.
    value
        .trim_end_matches('\0')
        .trim_matches(|c| matches!(c, ' ' | '\t'..='\r'))
        .parse()
        .ok()
}

pub(super) fn boolean(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "t" | "yes" => Some(true),
        "0" | "false" | "off" | "f" | "no" => Some(false),
        _ => None,
    }
}

pub(super) fn list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) fn security(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "tls" | "xtls" | "reality" => Some(true),
        "none" | "" => Some(false),
        _ => None,
    }
}

pub(super) fn known_token(value: String, known: &[&str]) -> String {
    known
        .iter()
        .find(|token| token.eq_ignore_ascii_case(&value))
        .map_or(value, |token| (*token).to_owned())
}

pub(super) fn packet_encoding(value: String) -> String {
    match value.to_lowercase().as_str() {
        "packet" | "packetaddr" => "packetaddr".into(),
        "xudp" => "xudp".into(),
        "none" => "none".into(),
        _ => value,
    }
}
