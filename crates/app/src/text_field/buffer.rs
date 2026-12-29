//! Byte offsets internally. GPUI's platform boundary always counts UTF-16 units.
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(super) struct Buffer {
    pub(super) text: String,
    pub(super) anchor: usize,
    pub(super) head: usize,
    pub(super) multiline: bool,
    pub(super) lines: Vec<usize>,
    pub(super) history: History,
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
pub(super) struct History {
    undo: std::collections::VecDeque<Change>,
    redo: Vec<Change>,
}
impl History {
    fn record(&mut self, c: Change) {
        self.redo.clear();
        self.undo.push_back(c);
        while self.undo.len() > 256
            || self.undo.len() > 1
                && self
                    .undo
                    .iter()
                    .map(|c| c.old.len() + c.new.len())
                    .sum::<usize>()
                    > mihomo_backend::MAX_CONFIG_BYTES
        {
            self.undo.pop_front();
        }
    }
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
    pub(super) fn reindex(&mut self) {
        self.preferred = None;
        if self.multiline {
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
        let adjusted = self.text[start..end]
            .split('\n')
            .map(|line| {
                if out {
                    line.strip_prefix("  ")
                        .or_else(|| line.strip_prefix(' '))
                        .unwrap_or(line)
                        .to_owned()
                } else {
                    format!("  {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.replace(Some(self.utf16(start..end)), &adjusted, false, None);
        if r.is_empty() {
            self.select(
                r.start
                    .saturating_sub((end - start).saturating_sub(adjusted.len()))
                    .max(start),
                false,
            );
        } else {
            self.anchor = start;
        }
    }
    pub(super) fn undo(&mut self, redo: bool) {
        if redo {
            if let Some(c) = self.history.redo.pop() {
                self.text
                    .replace_range(c.start..c.start + c.old.len(), &c.new);
                self.select(c.start + c.new.len(), false);
                self.history.undo.push_back(c);
            }
        } else if let Some(c) = self.history.undo.pop_back() {
            self.text
                .replace_range(c.start..c.start + c.new.len(), &c.old);
            (self.anchor, self.head) = c.selection;
            self.history.redo.push(c);
        }
        self.mark = None;
        self.reindex();
    }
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
        let range_missing = range.is_none();
        let r = range
            .map(|r| self.bytes(r))
            .or_else(|| self.mark.clone())
            .unwrap_or_else(|| self.selection());
        let start = r.start;
        let value = if self.multiline {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.replace(['\n', '\r', '\t'], " ")
        };
        if self.multiline {
            if self.mark.is_some()
                && range_missing
                && let Some(last) = self.history.undo.back_mut()
            {
                last.new.clone_from(&value);
            } else {
                self.history.record(Change {
                    start,
                    old: self.text[r.clone()].to_string(),
                    new: value.clone(),
                    selection: (self.anchor, self.head),
                });
            }
        }
        let end = start + value.len();
        self.text.replace_range(r, &value);
        self.reindex();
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
    #[test]
    fn multiline_auto_indent_tab_vertical_and_undo_redo() {
        let mut b = Buffer {
            multiline: true,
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
