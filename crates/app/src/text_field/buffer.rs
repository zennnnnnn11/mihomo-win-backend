//! Byte offsets internally. GPUI's platform boundary always counts UTF-16 units.
use super::EditorKind;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy)]
pub(super) enum EditImpact {
    SingleLine {
        line: usize,
        removed: usize,
        inserted: usize,
    },
    Full,
}

#[derive(Default)]
pub(super) struct Buffer {
    pub(super) text: String,
    pub(super) anchor: usize,
    pub(super) head: usize,
    pub(super) kind: EditorKind,
    pub(super) oversized: bool,
    pub(super) lines: Vec<usize>,
    utf16_starts: Vec<usize>,
    pub(super) utf16_len: usize,
    pub(super) last_edit: Option<EditImpact>,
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
fn utf16_units(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.encode_utf16().count()
    }
}

fn shift_slice(values: &mut [usize], removed: usize, inserted: usize) {
    if inserted > removed {
        let delta = inserted - removed;
        for v in values {
            *v += delta;
        }
    } else if removed > inserted {
        let delta = removed - inserted;
        for v in values {
            *v -= delta;
        }
    }
}

fn offset(text: &str, units: usize) -> (usize, usize) {
    if text.is_ascii() {
        let n = units.min(text.len());
        return (n, n);
    }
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

    fn apply_replace(&mut self, r: Range<usize>, replacement: &str) {
        let old_len = r.end - r.start;
        let old_slice = &self.text[r.clone()];
        let old_utf16 = utf16_units(old_slice);
        let old_has_nl = old_slice.as_bytes().contains(&b'\n');
        let new_len = replacement.len();
        let new_utf16 = utf16_units(replacement);
        let new_has_nl = replacement.as_bytes().contains(&b'\n');

        self.oversized = false;
        self.revision = self.revision.wrapping_add(1);
        self.preferred = None;

        if self.kind.multiline() && !self.lines.is_empty() {
            let first_line = self.line(r.start);
            if !old_has_nl && !new_has_nl {
                self.text.replace_range(r, replacement);
                self.utf16_len = self.utf16_len - old_utf16 + new_utf16;
                shift_slice(&mut self.lines[first_line + 1..], old_len, new_len);
                shift_slice(
                    &mut self.utf16_starts[first_line + 1..],
                    old_utf16,
                    new_utf16,
                );
                self.last_edit = Some(EditImpact::SingleLine {
                    line: first_line,
                    removed: old_len,
                    inserted: new_len,
                });
                return;
            }
            let last_line = self.line(r.end);
            let start_utf16 = self.utf16_starts[first_line]
                + utf16_units(&self.text[self.lines[first_line]..r.start]);
            self.text.replace_range(r.clone(), replacement);
            self.utf16_len = self.utf16_len - old_utf16 + new_utf16;
            let mut new_bytes = Vec::new();
            let mut new_utf16s = Vec::new();
            let mut prev = 0;
            let mut acc_u = start_utf16;
            for (pos, _) in replacement.match_indices('\n') {
                acc_u += utf16_units(&replacement[prev..pos]) + 1;
                prev = pos + 1;
                new_bytes.push(r.start + prev);
                new_utf16s.push(acc_u);
            }
            shift_slice(&mut self.lines[last_line + 1..], old_len, new_len);
            shift_slice(
                &mut self.utf16_starts[last_line + 1..],
                old_utf16,
                new_utf16,
            );
            self.lines.splice(first_line + 1..=last_line, new_bytes);
            self.utf16_starts
                .splice(first_line + 1..=last_line, new_utf16s);
            self.last_edit = Some(EditImpact::Full);
        } else {
            self.text.replace_range(r, replacement);
            self.utf16_len = self.utf16_len - old_utf16 + new_utf16;
            self.last_edit = Some(EditImpact::Full);
        }
    }

    pub(super) fn reindex(&mut self) {
        self.preferred = None;
        self.utf16_len = utf16_units(&self.text);
        self.last_edit = Some(EditImpact::Full);
        if self.kind.multiline() {
            self.lines.clear();
            self.utf16_starts.clear();
            self.lines.push(0);
            self.utf16_starts.push(0);
            let mut prev = 0;
            let mut acc_u = 0;
            for (i, _) in self.text.match_indices('\n') {
                acc_u += utf16_units(&self.text[prev..i]) + 1;
                prev = i + 1;
                self.lines.push(prev);
                self.utf16_starts.push(acc_u);
            }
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
            self.apply_replace(c.start..c.start + c.old.len(), &c.new);
            self.select(c.start + c.new.len(), false);
            self.history.bytes += c.old.len() + c.new.len();
            self.history.undo.push_back(c);
        } else {
            let Some(c) = self.history.undo.pop_back() else {
                return;
            };
            self.apply_replace(c.start..c.start + c.new.len(), &c.old);
            (self.anchor, self.head) = c.selection;
            self.history.bytes -= c.old.len() + c.new.len();
            self.history.redo.push(c);
        }
        self.dirty = true;
    }
    pub(super) fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub(super) fn bytes(&self, r: Range<usize>) -> Range<usize> {
        self.resolve(r).0
    }
    fn byte_at_utf16(&self, target: usize) -> (usize, usize) {
        if self.kind.multiline() && !self.utf16_starts.is_empty() {
            let line = self
                .utf16_starts
                .partition_point(|&u| u <= target)
                .saturating_sub(1);
            let base_b = self.lines[line];
            let base_u = self.utf16_starts[line];
            let end_b = self.lines.get(line + 1).copied().unwrap_or(self.text.len());
            let (rel_b, rel_u) = offset(&self.text[base_b..end_b], target.saturating_sub(base_u));
            (base_b + rel_b, base_u + rel_u)
        } else {
            offset(&self.text, target)
        }
    }
    fn utf16_at(&self, byte_pos: usize) -> usize {
        if self.kind.multiline() && !self.utf16_starts.is_empty() {
            let line = self.line(byte_pos);
            self.utf16_starts[line] + utf16_units(&self.text[self.lines[line]..byte_pos])
        } else {
            utf16_units(&self.text[..byte_pos])
        }
    }
    pub(super) fn resolve(&self, r: Range<usize>) -> (Range<usize>, Range<usize>) {
        let (start, units) = self.byte_at_utf16(r.start);
        if r.end <= units {
            return (start..start, units..units);
        }
        let (end, end_units) = self.byte_at_utf16(r.end);
        (start..end, units..end_units)
    }
    pub(super) fn utf16(&self, r: Range<usize>) -> Range<usize> {
        let start = self.utf16_at(r.start);
        let end = if r.end == r.start {
            start
        } else {
            self.utf16_at(r.end)
        };
        start..end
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
            self.apply_replace(r, &change.old);
            (self.anchor, self.head) = change.selection;
            return;
        }
        let end = start + value.len();
        let changed = self.text[r.clone()] != value;
        if changed || composing {
            let mut change = self.preedit.take().unwrap_or_else(|| Change {
                start,
                old: self.text[r.clone()].to_owned(),
                new: String::new(),
                selection: (self.anchor, self.head),
            });
            change.new = value;
            if changed {
                self.apply_replace(r, &change.new);
            }
            self.preedit = Some(change);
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

    #[test]
    fn incremental_line_and_utf16_index_matches_full_reindex_across_edits_and_undo() {
        let mut b = Buffer::new(
            "第一行: 😀\nsecond: ok\n第三行: 节点\n".into(),
            EditorKind::Yaml,
        );
        let verify = |buf: &Buffer| {
            let mut fresh = Buffer::new(buf.text.clone(), EditorKind::Yaml);
            fresh.reindex();
            assert_eq!(buf.lines, fresh.lines);
            assert_eq!(buf.utf16_starts, fresh.utf16_starts);
            assert_eq!(buf.utf16_len, fresh.utf16_len);
            for pos in [0, buf.text.len() / 2, buf.text.len()] {
                if buf.text.is_char_boundary(pos) {
                    assert_eq!(buf.utf16(pos..pos), fresh.utf16(pos..pos));
                }
            }
            for u in 0..=buf.utf16_len {
                assert_eq!(buf.resolve(u..u), fresh.resolve(u..u));
            }
        };
        verify(&b);
        b.select(b.span(1).start + 3, false);
        b.replace(None, "XYZ", false, None);
        verify(&b);
        b.replace(None, "🚀中", false, None);
        verify(&b);
        b.replace(None, "\nline-a\n行-b😀\n", false, None);
        verify(&b);
        b.delete(false, false);
        verify(&b);
        b.undo(false);
        verify(&b);
        b.undo(false);
        verify(&b);
        b.undo(true);
        verify(&b);
    }
}
