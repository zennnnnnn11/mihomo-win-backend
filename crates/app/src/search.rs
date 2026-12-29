//! Normalize the query once. Reuse scratch space for formatted identifiers
//! and Unicode case mappings that can expand to multiple code points.
use std::fmt::{self, Write};

pub(crate) struct Search {
    term: String,
    scratch: String,
}
impl Search {
    pub(crate) fn new(query: &str) -> Self {
        Self {
            term: query.trim().to_lowercase(),
            scratch: String::new(),
        }
    }
    pub(crate) fn empty(&self) -> bool {
        self.term.is_empty()
    }

    pub(crate) fn matches(&mut self, text: &str) -> bool {
        if self.empty() {
            return true;
        }
        if text.is_ascii() {
            return text
                .as_bytes()
                .windows(self.term.len())
                .any(|part| part.eq_ignore_ascii_case(self.term.as_bytes()));
        }
        // Rust's string mapping also handles context-dependent final sigma.
        if text.contains('Σ') {
            return text.to_lowercase().contains(&self.term);
        }
        self.scratch.clear();
        self.scratch
            .extend(text.chars().flat_map(char::to_lowercase));
        self.scratch.contains(&self.term)
    }

    pub(crate) fn formatted(&mut self, value: fmt::Arguments<'_>) -> bool {
        self.scratch.clear();
        self.scratch.write_fmt(value).is_ok() && self.scratch.contains(&self.term)
    }
    pub(crate) fn numeric(&self) -> bool {
        self.term.bytes().all(|b| b.is_ascii_digit() || b == b'#')
    }
    pub(crate) fn address(&self) -> bool {
        self.term
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b".:[]%".contains(&b))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_scripts_and_formatted_keys() {
        assert!(Search::new("  ÜR ").matches("苏黎世 Zürich"));
        assert!(Search::new("ος").matches("ΟΣ"));
        assert!(Search::new("db8").formatted(format_args!("{}", "2001:db8::1")));
        assert!(!Search::new("节点").address());
        assert!(Search::new("#003").numeric());
    }
}
