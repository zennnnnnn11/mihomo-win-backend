//! Borrow JSON tokens only while translating them into the typed wire models.
//! Preserve number spellings, null vs absence, and duplicate header order.

use std::collections::BTreeMap;

use serde_json::{Deserializer, value::RawValue};

use super::syntax::{boolean, integer, list};

#[derive(Default)]
pub(super) struct Object<'a>(Vec<(String, Field<'a>)>);

#[derive(Clone, Copy, Default)]
pub(super) struct Field<'a>(Option<&'a str>);

impl<'a> Object<'a> {
    pub(super) fn parse(text: &'a str) -> Option<Self> {
        if !text.trim_start().starts_with('{') || !within_depth_limit(text) {
            return None;
        }
        // Validate the whole envelope before reading any fields. Raw tokens
        // let one unpaired surrogate invalidate just its own string.
        let raw: &RawValue = serde_json::from_str(text).ok()?;
        Field(Some(raw.get())).object()
    }

    pub(super) fn field(&self, keys: &[&str]) -> Field<'a> {
        for key in keys {
            if let Some((_, value)) = self.0.iter().rev().find(|(k, _)| k == key) {
                return *value;
            }
        }
        Field(None)
    }

    pub(super) fn text(&self, keys: &[&str]) -> Option<String> {
        self.field(keys).text()
    }

    pub(super) fn headers<T>(&self, read: impl Fn(Field<'a>) -> Option<T>) -> BTreeMap<String, T> {
        let mut headers = BTreeMap::new();
        for (name, field) in &self.0 {
            if let Some(value) = read(*field) {
                headers.entry(name.clone()).or_insert(value);
            }
        }
        headers
    }
}

fn within_depth_limit(text: &str) -> bool {
    let mut quoted = false;
    let mut depth = 0_u8;
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            b'{' | b'[' if !quoted => {
                if depth == 64 {
                    return false;
                }
                depth += 1;
            }
            b'}' | b']' if !quoted => depth = depth.saturating_sub(1),
            _ => (),
        }
    }
    true
}

fn token(text: &str) -> Option<(&str, &str)> {
    let mut stream = Deserializer::from_str(text).into_iter::<&RawValue>();
    let raw = stream.next()?.ok()?;
    Some((raw.get(), text[stream.byte_offset()..].trim_start()))
}

impl<'a> Field<'a> {
    pub(super) fn present(self) -> bool {
        self.0.is_some()
    }

    pub(super) fn string_or_null(self) -> bool {
        self.0.is_some_and(|v| v == "null" || v.starts_with('"'))
    }

    pub(super) fn or(self, other: Self) -> Self {
        Self(self.0.or(other.0))
    }

    pub(super) fn object(self) -> Option<Object<'a>> {
        // Object::parse has already validated commas, colons and nesting.
        let mut remaining = self.0?.strip_prefix('{')?.strip_suffix('}')?.trim_start();
        let mut items = Vec::new();
        while !remaining.is_empty() {
            let (key, rest) = token(remaining)?;
            let (value, rest) = token(rest.strip_prefix(':')?)?;
            if let Ok(name) = serde_json::from_str::<String>(key) {
                items.push((name, Self(Some(value))));
            }
            remaining = rest.strip_prefix(',').unwrap_or(rest).trim_start();
        }
        Some(Object(items))
    }

    pub(super) fn text(self) -> Option<String> {
        serde_json::from_str(self.0?).ok()
    }

    pub(super) fn raw_headers(self) -> Option<String> {
        let raw = self.0?;
        if raw.starts_with('{') {
            Some(raw.into())
        } else {
            self.text()
        }
    }

    pub(super) fn scalar(self) -> Option<String> {
        let raw = self.0?;
        if matches!(raw.as_bytes().first(), Some(b'-' | b'0'..=b'9')) {
            Some(raw.to_owned())
        } else {
            self.text()
        }
    }

    pub(super) fn number(self) -> Option<i64> {
        integer(&self.scalar()?)
    }

    pub(super) fn flag(self) -> Option<bool> {
        match self.0? {
            "true" => Some(true),
            "false" => Some(false),
            _ => boolean(&self.scalar()?),
        }
    }

    pub(super) fn array(self) -> Option<Vec<String>> {
        let items: Vec<&RawValue> = serde_json::from_str(self.0?).ok()?;
        Some(
            items
                .into_iter()
                .filter_map(|v| serde_json::from_str(v.get()).ok())
                .collect(),
        )
    }

    pub(super) fn strings(self) -> Option<Vec<String>> {
        self.text().map(|s| list(&s)).or_else(|| self.array())
    }

    pub(super) fn headers(self) -> Option<BTreeMap<String, String>> {
        Some(self.object()?.headers(Self::text))
    }
}

pub(super) fn headers(raw: &str) -> Option<BTreeMap<String, String>> {
    Some(Object::parse(raw)?.headers(Field::text))
}
