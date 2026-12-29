//! Byte offsets internally. GPUI's platform boundary always counts UTF-16 units.
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(super) struct Buffer {
    pub(super) text: String,
    pub(super) anchor: usize,
    pub(super) head: usize,
    pub(super) mark: Option<Range<usize>>,
}

fn offset(text: &str, units: usize) -> usize {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        if n >= units {
            return i;
        }
        n += c.len_utf16();
    }
    text.len()
}
impl Buffer {
    pub(super) fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub(super) fn bytes(&self, r: Range<usize>) -> Range<usize> {
        offset(&self.text, r.start)..offset(&self.text, r.end.max(r.start))
    }
    pub(super) fn utf16(&self, r: Range<usize>) -> Range<usize> {
        self.text[..r.start].encode_utf16().count()..self.text[..r.end].encode_utf16().count()
    }
    pub(super) fn select(&mut self, index: usize, extend: bool) {
        if self.text.is_char_boundary(index) {
            self.head = index;
            if !extend {
                self.anchor = index;
            }
        }
    }
    pub(super) fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        composing: bool,
        within: Option<Range<usize>>,
    ) {
        let r = range
            .map(|r| self.bytes(r))
            .or_else(|| self.mark.clone())
            .unwrap_or_else(|| self.selection());
        let start = r.start;
        let value = text.replace(['\n', '\r', '\t'], " ");
        let end = start + value.len();
        self.text.replace_range(r, &value);
        self.mark = (composing && !value.is_empty()).then_some(start..end);
        if let Some(pos) = within {
            self.anchor = start + offset(&value, pos.start);
            self.head = start + offset(&value, pos.end);
        } else {
            self.select(end, false);
        }
    }
    pub(super) fn step(&mut self, right: bool, extend: bool, word: bool) {
        let r = self.selection();
        let pos = if !extend && !r.is_empty() {
            if right { r.end } else { r.start }
        } else if right {
            let tail = &self.text[self.head..];
            self.head
                + if word {
                    tail.unicode_word_indices()
                        .next()
                        .map_or(tail.len(), |(i, w)| i + w.len())
                } else {
                    tail.graphemes(true).next().map_or(0, str::len)
                }
        } else {
            let prefix = &self.text[..self.head];
            if word {
                prefix
                    .unicode_word_indices()
                    .next_back()
                    .map_or(0, |(i, _)| i)
            } else {
                prefix
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(i, _)| i)
            }
        };
        self.select(pos, extend);
    }
    pub(super) fn delete(&mut self, right: bool, word: bool) {
        if self.selection().is_empty() {
            self.step(right, true, word);
        }
        self.replace(None, "", false, None);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_composition_is_relative_and_commit_replaces_only_mark() {
        let mut b = Buffer::default();
        b.replace(None, "😀后", false, None);
        b.replace(Some(2..2), "ni", true, Some(1..1));
        assert_eq!(b.utf16(b.selection()), 3..3);
        b.replace(None, "你好", true, Some(0..1));
        assert_eq!(&b.text[b.selection()], "你");
        assert_eq!(b.mark.clone().map(|r| b.utf16(r)), Some(2..4));
        b.replace(None, "拟", false, None);
        assert_eq!(b.text, "😀拟后");
        assert_eq!(b.mark, None);
        assert_eq!(b.bytes(1..999), 4..b.text.len());
    }
    #[test]
    fn reverse_selection_graphemes_and_single_line_paste() {
        let mut b = Buffer::default();
        b.replace(None, "a\u{301}👩‍💻家", false, None);
        b.step(false, true, false);
        assert!(b.anchor > b.head);
        b.replace(None, "x\ny", false, None);
        assert_eq!(b.text, "a\u{301}👩‍💻x y");
        b.select("a\u{301}".len(), false);
        b.delete(true, false);
        b.delete(false, false);
        assert_eq!(b.text, "x y");
    }
    #[test]
    fn cancel_and_out_of_bounds_preedit_do_not_eat_suffix() {
        let mut b = Buffer::default();
        b.replace(None, "例子", false, None);
        b.replace(Some(0..1), "😀", true, Some(99..99));
        assert_eq!(b.head, 4);
        b.replace(None, "", true, None);
        assert_eq!(b.text, "子");
        assert_eq!(b.mark, None);
    }
}
