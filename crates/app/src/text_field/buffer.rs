//! Byte offsets internally. GPUI's platform boundary always counts UTF-16 units.
use super::EditorKind;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(super) struct Buffer {
    pub(super) text: String,
    pub(super) anchor: usize,
    pub(super) head: usize,
    pub(super) kind: EditorKind,
    pub(super) oversized: bool,
    pub(super) lines: Vec<usize>,
    history: History,
    preedit: Option<Change>,
    pub(super) dirty: bool,
    pub(super) revision: u64,
    pub(super) preferred: Option<usize>,
    pub(super) mark: Option<Range<usize>>,
}

struct Change {
    start: usize,
    old: String,
    new: String,
    selection: (usize, usize),
}
#[derive(Default)]
struct History {
    undo: std::collections::VecDeque<Change>,
    redo: Vec<Change>,
    bytes: usize,
}
impl History {
    fn record(&mut self, c: Change) {
        self.redo.clear();
        self.bytes += c.old.len() + c.new.len();
        self.undo.push_back(c);
        while self.undo.len() > 256
            || self.undo.len() > 1 && self.bytes > mihomo_backend::MAX_CONFIG_BYTES
        {
            if let Some(first) = self.undo.pop_front() {
                self.bytes -= first.old.len() + first.new.len();
            }
        }
    }
}
fn offset(text: &str, units: usize) -> (usize, usize) {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        if n >= units {
            return (i, n);
        }
        n += c.len_utf16();
    }
    (text.len(), n)
}
impl Buffer {
    pub(super) fn new(text: String, kind: EditorKind) -> Self {
        let mut buffer = Self {
            text,
            kind,
            ..Default::default()
        };
        buffer.reindex();
        buffer
    }
    pub(super) fn reset(&mut self, text: String) {
        let revision = self.revision.wrapping_add(1);
        *self = Self::new(text, self.kind);
        self.revision = revision;
    }
    fn changed(&mut self) {
        self.oversized = false;
        self.revision = self.revision.wrapping_add(1);
        self.reindex();
    }

    pub(super) fn reindex(&mut self) {
        self.preferred = None;
        if self.kind.multiline() {
            self.lines.clear();
            self.lines.push(0);
            self.lines
                .extend(self.text.match_indices('\n').map(|(i, _)| i + 1));
        }
    }
    pub(super) fn line(&self, pos: usize) -> usize {
        self.lines.partition_point(|v| *v <= pos).saturating_sub(1)
    }
    pub(super) fn span(&self, i: usize) -> Range<usize> {
        self.lines.get(i).copied().unwrap_or_default()
            ..self.lines.get(i + 1).map_or(self.text.len(), |n| n - 1)
    }
    pub(super) fn vertical(&mut self, down: bool, shift: bool) {
        let i = self.line(self.head);
        let c = self.preferred.unwrap_or_else(|| {
            self.text[self.span(i).start..self.head]
                .graphemes(true)
                .count()
        });
        let j = if down {
            (i + 1).min(self.lines.len().saturating_sub(1))
        } else {
            i.saturating_sub(1)
        };
        let r = self.span(j);
        let pos = self.text[r.clone()]
            .grapheme_indices(true)
            .nth(c)
            .map_or(r.end, |(k, _)| r.start + k);
        self.select(pos, shift);
        self.preferred = Some(c);
    }
    pub(super) fn newline(&mut self) {
        if self.kind == EditorKind::ShareLinks {
            self.replace(None, "\n", false, None);
            return;
        }
        let pos = self.selection().start;
        let prefix = &self.text[self.span(self.line(pos)).start..pos];
        let spaces = prefix.bytes().take_while(|v| *v == b' ').count()
            + if prefix.trim_end().ends_with(':') {
                2
            } else {
                0
            };
        self.replace(None, &format!("\n{}", " ".repeat(spaces)), false, None);
    }
    pub(super) fn indent(&mut self, out: bool) {
        let r = self.selection();
        if r.is_empty() && !out {
            self.replace(None, "  ", false, None);
            return;
        }
        let start = self.span(self.line(r.start)).start;
        let end = self
            .span(self.line(r.end.saturating_sub(usize::from(!r.is_empty()))))
            .end;
        let mut adjusted = String::with_capacity(end - start);
        for (i, line) in self.text[start..end].split('\n').enumerate() {
            if i > 0 {
                adjusted.push('\n');
            }
            if out {
                adjusted.push_str(
                    line.strip_prefix("  ")
                        .or_else(|| line.strip_prefix(' '))
                        .unwrap_or(line),
                );
            } else {
                adjusted.push_str("  ");
                adjusted.push_str(line);
            }
        }
        if self.text[start..end] == adjusted {
            return;
        }
        if adjusted.len()
            > mihomo_backend::MAX_CONFIG_BYTES.saturating_sub(self.text.len() - (end - start))
        {
            self.oversized = true;
            return;
        }
        let removed = (end - start).saturating_sub(adjusted.len());
        self.splice(start..end, adjusted, false, None);
        if r.is_empty() {
            self.select(r.start.saturating_sub(removed).max(start), false);
        } else {
            self.anchor = start;
        }
    }
    pub(super) fn undo(&mut self, redo: bool) {
        if redo {
            let Some(c) = self.history.redo.pop() else {
                return;
            };
            self.text
                .replace_range(c.start..c.start + c.old.len(), &c.new);
            self.select(c.start + c.new.len(), false);
            self.history.bytes += c.old.len() + c.new.len();
            self.history.undo.push_back(c);
        } else {
            let Some(c) = self.history.undo.pop_back() else {
                return;
            };
            self.text
                .replace_range(c.start..c.start + c.new.len(), &c.old);
            (self.anchor, self.head) = c.selection;
            self.history.bytes -= c.old.len() + c.new.len();
            self.history.redo.push(c);
        }
        self.dirty = true;
        self.changed();
    }
    pub(super) fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub(super) fn bytes(&self, r: Range<usize>) -> Range<usize> {
        self.resolve(r).0
    }
    pub(super) fn resolve(&self, r: Range<usize>) -> (Range<usize>, Range<usize>) {
        let (start, units) = offset(&self.text, r.start);
        let (len, count) = offset(&self.text[start..], r.end.saturating_sub(units));
        (start..start + len, units..units + count)
    }
    pub(super) fn utf16(&self, r: Range<usize>) -> Range<usize> {
        let start = self.text[..r.start].encode_utf16().count();
        start..start + self.text[r].encode_utf16().count()
    }
    pub(super) fn select(&mut self, index: usize, extend: bool) {
        self.preferred = None;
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
        // Windows may finish composition with an empty result or preedit.
        // A click may already have committed the mark and selected other text.
        if range.is_none() && text.is_empty() && self.mark.is_none() {
            return;
        }
        let r = range
            .map(|r| self.bytes(r))
            .or_else(|| self.mark.clone())
            .unwrap_or_else(|| self.selection());
        // Reject the whole replacement before allocating history or reindexing.
        // An IME update replaces its mark, just as a paste replaces a selection.
        if self.kind.multiline() {
            let remaining =
                mihomo_backend::MAX_CONFIG_BYTES.saturating_sub(self.text.len() - r.len());
            self.oversized = text.len() > mihomo_backend::MAX_CONFIG_BYTES
                || (text.len() > remaining
                    && text.len() - text.matches("\r\n").count() > remaining);
            if self.oversized {
                return;
            }
        }
        let value = if self.kind.multiline() {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.replace(['\n', '\r', '\t'], " ")
        };
        self.splice(r, value, composing, within);
    }

    // Preedit is one tentative change. Only a commit can discard redo.
    pub(super) fn unmark(&mut self) {
        self.mark = None;
        if let Some(change) = self.preedit.take()
            && change.old != change.new
        {
            self.dirty = true;
            if self.kind.multiline() {
                self.history.record(change);
            }
        }
    }

    fn splice(
        &mut self,
        r: Range<usize>,
        value: String,
        composing: bool,
        within: Option<Range<usize>>,
    ) {
        if self.mark.as_ref() != Some(&r) {
            self.unmark();
        }
        let start = r.start;
        if value.is_empty()
            && let Some(change) = self.preedit.take()
        {
            self.mark = None;
            self.text.replace_range(r, &change.old);
            (self.anchor, self.head) = change.selection;
            self.changed();
            return;
        }
        let end = start + value.len();
        let changed = self.text[r.clone()] != value;
        if changed || composing {
            let change = self.preedit.get_or_insert_with(|| Change {
                start,
                old: self.text[r.clone()].to_owned(),
                new: String::new(),
                selection: (self.anchor, self.head),
            });
            change.new = value;
            if changed {
                self.text.replace_range(r, &change.new);
                self.changed();
            }
        }
        if composing && start != end {
            self.mark = Some(start..end);
        } else {
            self.unmark();
        }
        if let Some(pos) = within {
            let inserted = &self.text[start..end];
            let (anchor, units) = offset(inserted, pos.start);
            self.anchor = start + anchor;
            self.head = self.anchor + offset(&inserted[anchor..], pos.end.saturating_sub(units)).0;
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
        let head = self.head;
        if self.selection().is_empty() {
            self.step(right, true, word);
        }
        let range = self.selection();
        self.head = head;
        if !range.is_empty() {
            self.splice(range, String::new(), false, None);
        }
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
        assert_eq!(b.text, "例子");
        assert_eq!(b.mark, None);
        b.select(3, false);
        b.select(6, true);
        b.replace(None, "", true, None);
        b.replace(None, "", false, None);
        assert_eq!(&b.text[b.selection()], "子");
    }
    #[test]
    fn no_ops_and_canceled_preedit_preserve_redo_and_sync() {
        let mut b = Buffer::new("abc".into(), EditorKind::Yaml);
        b.undo(false);
        b.undo(true);
        b.indent(true);
        b.delete(false, false);
        b.select(3, false);
        b.delete(true, false);
        assert!(!b.dirty);
        assert!(b.history.undo.is_empty());
        b.replace(None, "d", false, None);
        b.undo(false);
        b.dirty = false;
        b.replace(None, "zh", true, None);
        b.replace(None, "中", true, None);
        b.replace(None, "", false, None);
        assert_eq!(b.text, "abc");
        assert!(!b.dirty);
        b.undo(true);
        assert_eq!(b.text, "abcd");
    }
    #[test]
    fn undo_delete_restores_a_caret_and_not_a_synthetic_selection() {
        let mut b = Buffer::new("a😀b".into(), EditorKind::Yaml);
        b.select(5, false);
        b.delete(false, false);
        assert_eq!(b.text, "ab");
        b.undo(false);
        assert_eq!(b.selection(), 5..5);
        assert_eq!(b.resolve(2..99), (5..6, 3..4));
    }
    #[test]
    fn unmark_commits_once_and_keeps_utf16_offsets_aligned() {
        let mut b = Buffer::new("😀".into(), EditorKind::Yaml);
        assert_eq!(b.bytes(1..2), 4..4);
        b.replace(Some(2..2), "n", true, None);
        b.replace(None, "你", true, None);
        b.unmark();
        assert!(b.mark.is_none() && b.dirty);
        b.undo(false);
        assert_eq!(b.text, "😀");
        assert!(b.history.undo.is_empty());
    }
    #[test]
    fn share_links_normalize_pasted_lines_and_never_auto_indent() {
        let mut b = Buffer::new(String::new(), EditorKind::ShareLinks);
        b.replace(None, "  https://one.example:443#代理:", false, None);
        b.newline();
        assert_eq!(b.text, "  https://one.example:443#代理:\n");
        b.replace(None, "a\r\nb\rc\nd", false, None);
        assert_eq!(b.text, "  https://one.example:443#代理:\na\nb\nc\nd");
        assert_eq!(b.line(b.head), 4);
        assert_eq!(&b.text[b.span(1)], "a");
    }

    #[test]
    fn share_links_reject_oversized_replacement_and_reset_all_history() {
        let mut b = Buffer::new(String::new(), EditorKind::ShareLinks);
        let draft = "https://one.example:443#代理";
        b.replace(None, draft, false, None);
        b.newline();
        b.undo(false);
        b.select(0, true);
        let revision = b.revision;
        let oversized = "x".repeat(mihomo_backend::MAX_CONFIG_BYTES + 1);
        b.replace(None, &oversized, false, None);
        assert!(b.oversized);
        assert_eq!(b.text, draft);
        assert_eq!(b.selection(), 0..draft.len());
        assert_eq!(b.revision, revision);
        assert_eq!((b.history.undo.len(), b.history.redo.len()), (1, 1));

        b.reset(String::new());
        assert!(!b.oversized && !b.dirty);
        assert!(b.history.undo.is_empty() && b.history.redo.is_empty());
        assert_eq!(b.history.bytes, 0);
        assert_eq!(b.lines, [0]);
        b.undo(false);
        b.undo(true);
        assert_eq!(b.text, "");
    }

    #[test]
    fn multiline_auto_indent_tab_vertical_and_undo_redo() {
        let mut b = Buffer {
            kind: EditorKind::Yaml,
            ..Default::default()
        };
        b.reindex();
        b.replace(None, "dns:", false, None);
        b.newline();
        assert_eq!(b.text, "dns:\n  ");
        b.replace(None, "enable: true", false, None);
        b.newline();
        assert_eq!(b.text, "dns:\n  enable: true\n  ");
        b.indent(true);
        assert_eq!(b.text, "dns:\n  enable: true\n");
        b.anchor = 0;
        b.head = b.text.len();
        b.indent(false);
        assert_eq!(b.text, "  dns:\n    enable: true\n");
        b.indent(true);
        assert_eq!(b.text, "dns:\n  enable: true\n");
        assert_eq!(b.line(b.head), 1);
        b.vertical(false, false);
        assert_eq!(b.line(b.head), 0);
        b.vertical(true, false);
        assert_eq!(b.line(b.head), 1);
        b.undo(false);
        assert_eq!(b.text, "  dns:\n    enable: true\n");
        b.undo(true);
        assert_eq!(b.text, "dns:\n  enable: true\n");
    }
}
