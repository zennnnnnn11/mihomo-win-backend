//! Normalize the query once. Reuse scratch space for formatted identifiers
//! and Unicode case mappings that can expand to multiple code points.
use std::fmt::{self, Write};

pub(crate) struct Search {
    term: String,
    ascii: bool,
    first_lower: u8,
    first_upper: u8,
    scratch: String,
}
impl Search {
    pub(crate) fn new(query: &str) -> Self {
        let term = query.trim().to_lowercase();
        let ascii = term.is_ascii();
        let first_lower = term.as_bytes().first().copied().unwrap_or(0);
        let first_upper = first_lower.to_ascii_uppercase();
        Self {
            term,
            ascii,
            first_lower,
            first_upper,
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
        // An ASCII needle can be matched directly on UTF-8 bytes unless the
        // text could contain the rare Unicode foldings İ/ſ/K into ASCII i/s/k.
        let ascii_byte_safe = self.ascii
            && (text.is_ascii()
                || !matches!(self.first_lower, b'i' | b'k' | b's')
                    && !self
                        .term
                        .as_bytes()
                        .iter()
                        .any(|&b| matches!(b, b'i' | b'k' | b's')));
        if text.is_ascii() && !self.ascii {
            return false;
        }
        if ascii_byte_safe {
            let hay = text.as_bytes();
            let needle = self.term.as_bytes();
            let len = needle.len();
            if hay.len() < len {
                return false;
            }
            let rest = &needle[1..];
            let end = hay.len() - len;
            for i in 0..=end {
                let b = hay[i];
                if (b == self.first_lower || b == self.first_upper)
                    && hay[i + 1..i + len].eq_ignore_ascii_case(rest)
                {
                    return true;
                }
            }
            return false;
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
    pub(crate) fn matches_rule_index(&self, index: u32) -> bool {
        let mut buf = [0_u8; 12];
        buf[0] = b'#';
        let mut n = index;
        let mut digits = [0_u8; 10];
        let mut count = 0_usize;
        loop {
            digits[count] = b'0' + u8::try_from(n % 10).unwrap_or_default();
            count += 1;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        let width = count.max(4);
        for pad in 0..(width - count) {
            buf[1 + pad] = b'0';
        }
        for i in 0..count {
            buf[1 + (width - count) + i] = digits[count - 1 - i];
        }
        let hay = &buf[..=width];
        let needle = self.term.as_bytes();
        hay.len() >= needle.len() && hay.windows(needle.len()).any(|w| w == needle)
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
        // Verify ASCII fast path preserves Unicode to_lowercase foldings and rule index matching.
        assert!(Search::new("i").matches("İstanbul"));
        assert!(Search::new("k").matches("\u{212a}"));
        assert!(!Search::new("zzzzz").matches("节点选择"));
        assert!(Search::new("#0042").matches_rule_index(42));
        assert!(Search::new("42").matches_rule_index(42));
        assert!(Search::new("#99999").matches_rule_index(99_999));
        assert!(!Search::new("#0043").matches_rule_index(42));
    }
}
