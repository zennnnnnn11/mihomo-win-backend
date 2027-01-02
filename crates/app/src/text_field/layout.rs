use super::{Buffer, EditorKind, TextField};
use crate::{theme::Palette, typography};
use gpui::{
    Bounds, ContentMask, Context, Pixels, Point, ShapedLine, TextAlign, TextRun, Window, fill,
    point, px, size,
};
use std::ops::Range;
const HEIGHT: f32 = 20.;
const LONG_LINE_BYTES: usize = 512;
const SLICE_OVERSCAN: usize = 64;
fn y(i: usize) -> Pixels {
    px(HEIGHT) * i
}
pub(super) struct Line {
    pub(super) index: usize,
    number: Option<ShapedLine>,
    range: Range<usize>,
    slice: Range<usize>,
    slice_x: Pixels,
    full_width: Pixels,
    cell: Pixels,
    origin: Point<Pixels>,
    shaped: ShapedLine,
    masked: bool,
}
impl Line {
    pub(super) fn shift_range(&mut self, removed: usize, inserted: usize) {
        let shift = |v: &mut usize| {
            if inserted >= removed {
                *v += inserted - removed;
            } else {
                *v -= removed - inserted;
            }
        };
        shift(&mut self.range.start);
        shift(&mut self.range.end);
        shift(&mut self.slice.start);
        shift(&mut self.slice.end);
    }
    fn sliced(&self) -> bool {
        self.slice != self.range
    }
    fn covers(&self, scroll_x: Pixels, viewport_w: Pixels) -> bool {
        if !self.sliced() {
            return true;
        }
        let margin = self.cell * 16;
        let left_ok = self.slice.start == self.range.start || scroll_x >= self.slice_x + margin;
        let right_ok = self.slice.end == self.range.end
            || scroll_x + viewport_w <= self.slice_x + self.shaped.width - margin;
        left_ok && right_ok
    }
    fn x(&self, b: &Buffer, i: usize) -> Pixels {
        let end = i.clamp(self.range.start, self.range.end);
        if self.sliced() {
            // Sliced lines are guaranteed printable ASCII, so byte delta equals cell delta.
            if end < self.slice.start {
                return (self.slice_x - self.cell * (self.slice.start - end)).max(px(0.));
            }
            if end > self.slice.end {
                return self.slice_x + self.shaped.width + self.cell * (end - self.slice.end);
            }
            return self.slice_x + self.shaped.x_for_index(end - self.slice.start);
        }
        self.shaped.x_for_index(if self.masked {
            b.text[self.range.start..end].chars().count() * '•'.len_utf8()
        } else {
            end - self.range.start
        })
    }
    fn rect(&self, b: &Buffer, r: Range<usize>) -> Bounds<Pixels> {
        let x = self.x(b, r.start);
        Bounds::new(
            self.origin + point(x, px(0.)),
            size((self.x(b, r.end) - x).max(px(1.)), px(HEIGHT)),
        )
    }
    fn paint(
        &self,
        p: &Palette,
        b: &Buffer,
        focus: bool,
        w: &mut Window,
        cx: &mut Context<TextField>,
    ) {
        let sel = b.selection();
        if focus && !sel.is_empty() && sel.start <= self.range.end && sel.end > self.range.start {
            w.paint_quad(fill(self.rect(b, sel.clone()), p.accent.alpha(0.26)));
        }
        let _ = self.shaped.paint(
            self.origin + point(self.slice_x, px(0.)),
            px(HEIGHT),
            TextAlign::Left,
            None,
            w,
            cx,
        );
        if focus {
            if let Some(mark) = &b.mark
                && mark.start <= self.range.end
                && mark.end > self.range.start
            {
                let mut rect = self.rect(b, mark.clone());
                rect.origin.y += px(HEIGHT - 2.);
                rect.size.height = px(1.);
                w.paint_quad(fill(rect, p.primary));
            }
            if sel.is_empty() && b.head >= self.range.start && b.head <= self.range.end {
                w.paint_quad(fill(self.rect(b, sel), p.primary));
            }
        }
    }
}
fn is_printable_ascii(text: &str) -> bool {
    text.bytes().all(|b| (0x20..=0x7E).contains(&b))
}

fn slice_ascii_long_line(
    line_len: usize,
    range_start: usize,
    scroll_x: Pixels,
    viewport_w: Pixels,
    cell: Pixels,
) -> (Range<usize>, Pixels, Pixels) {
    let start_col = usize::from(px(scroll_x / cell)).saturating_sub(SLICE_OVERSCAN);
    let vis_cols = usize::from(px((viewport_w / cell).ceil())) + SLICE_OVERSCAN * 2;
    let rel_start = start_col.min(line_len);
    let rel_end = (start_col + vis_cols).min(line_len);
    (
        (range_start + rel_start)..(range_start + rel_end),
        cell * rel_start,
        cell * line_len,
    )
}
fn shape(w: &Window, p: &Palette, text: &str, mono: bool, muted: bool) -> ShapedLine {
    let color = if muted { p.secondary } else { p.primary }.into();
    let runs = if mono {
        typography::code_runs(text, color)
    } else {
        vec![TextRun {
            len: text.len(),
            font: typography::ui(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }]
    };
    w.text_system().shape_line(
        text.to_owned().into(),
        px(if mono { 13. } else { 14. }),
        &runs,
        None,
    )
}
impl TextField {
    pub(super) fn hit(&self, p: Point<Pixels>) -> usize {
        if self.painted_last <= self.painted_first {
            return self.buffer.head;
        }
        // Compute target row from last-painted viewport geometry (independent of
        // any edited row removed from `self.layout`) and clamp to painted rows
        // so out-of-bounds drag selection stays bounded.
        let target = if p.y <= self.painted_top {
            self.painted_first
        } else {
            (self.painted_first + usize::from((p.y - self.painted_top) / HEIGHT))
                .min(self.painted_last - 1)
        };
        let Some(l) = self
            .layout
            .binary_search_by_key(&target, |line| line.index)
            .ok()
            .and_then(|pos| self.layout.get(pos))
        else {
            if target == self.buffer.line(self.buffer.head) {
                return self.buffer.head;
            }
            return self.buffer.span(target).start;
        };
        let k = l.shaped.closest_index_for_x(p.x - l.origin.x - l.slice_x);
        if l.masked {
            return self
                .text()
                .char_indices()
                .nth(k / '•'.len_utf8())
                .map_or(self.text().len(), |(i, _)| i);
        }
        (l.slice.start + k).min(l.slice.end)
    }
    pub(super) fn bounds(&self, r: Range<usize>, fallback: Bounds<Pixels>) -> Bounds<Pixels> {
        let target = self.buffer.line(r.start);
        self.layout
            .binary_search_by_key(&target, |line| line.index)
            .ok()
            .and_then(|pos| self.layout.get(pos))
            .map_or(fallback, |l| l.rect(&self.buffer, r))
    }
    fn track_drag(&self, bounds: Bounds<Pixels>, w: &mut Window, cx: &Context<Self>) {
        if self.dragging {
            // Div::on_mouse_move is hitbox-limited. Continue selecting outside
            // the editor until mouse-up, scrolling only on pointer movement.
            let field = cx.weak_entity();
            w.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, w, cx| {
                if phase != gpui::DispatchPhase::Capture {
                    return;
                }
                let _ = field.update(cx, |this, cx| {
                    if !this.dragging {
                        return;
                    }
                    if event.pressed_button == Some(gpui::MouseButton::Left) {
                        let p = event.position;
                        this.buffer.select(this.hit(p), true);
                        if this.buffer.kind.multiline()
                            && (p.y < bounds.top() || p.y > bounds.bottom())
                        {
                            this.buffer.vertical(p.y > bounds.bottom(), true);
                        }
                        this.follow = true;
                        w.notify_text_selection_changed(&this.focus);
                    } else {
                        this.dragging = false;
                    }
                    cx.notify();
                });
            });
        }
    }
    fn build_line(&self, i: usize, viewport_w: Pixels, cell: Pixels, w: &Window) -> Line {
        let b = &self.buffer;
        let empty = b.text.is_empty();
        let numbered = b.kind == EditorKind::Yaml;
        let mono = numbered || (b.kind == EditorKind::ShareLinks && !empty);
        let masked = self.is_secret() && !empty;
        let range = b.span(i);
        let mask;
        let (slice, slice_x, text, full_width) = if empty {
            (range.clone(), px(0.), self.hint, None)
        } else if masked {
            mask = "•".repeat(b.text.chars().count());
            (range.clone(), px(0.), mask.as_str(), None)
        } else if mono
            && range.len() > LONG_LINE_BYTES
            && is_printable_ascii(&b.text[range.clone()])
        {
            // Direct monospace slicing is exact only for printable ASCII (no tabs/CJK/ZWJ).
            let (slice, slice_x, full) =
                slice_ascii_long_line(range.len(), range.start, self.scroll.x, viewport_w, cell);
            (slice.clone(), slice_x, &b.text[slice], Some(full))
        } else {
            (range.clone(), px(0.), &b.text[range.clone()], None)
        };
        let shaped = shape(w, self.colors, text, mono, empty);
        let full_width = full_width.unwrap_or(shaped.width);
        Line {
            index: i,
            number: numbered.then(|| shape(w, self.colors, &(i + 1).to_string(), true, true)),
            origin: Point::default(),
            slice,
            slice_x,
            full_width,
            cell,
            shaped,
            range,
            masked,
        }
    }
    fn sync_layout(
        &mut self,
        first: usize,
        last: usize,
        viewport_w: Pixels,
        cell: Pixels,
        w: &Window,
    ) {
        let scroll_x = self.scroll.x;
        let mut prev = std::mem::take(&mut self.layout);
        let mut next = std::collections::VecDeque::with_capacity(last.saturating_sub(first));
        for i in first..last {
            while prev.front().is_some_and(|line| line.index < i) {
                prev.pop_front();
            }
            if prev
                .front()
                .is_some_and(|line| line.index == i && line.covers(scroll_x, viewport_w))
                && let Some(reused) = prev.pop_front()
            {
                next.push_back(reused);
            } else {
                next.push_back(self.build_line(i, viewport_w, cell, w));
            }
        }
        self.layout = next;
    }

    fn revalidate_slices(
        &mut self,
        left: Pixels,
        top: Pixels,
        viewport_w: Pixels,
        cell: Pixels,
        w: &mut Window,
    ) {
        let final_x = self.scroll.x;
        for slot in 0..self.layout.len() {
            if !self.layout[slot].covers(final_x, viewport_w) {
                let line_idx = self.layout[slot].index;
                let mut rebuilt = self.build_line(line_idx, viewport_w, cell, w);
                rebuilt.origin = point(left, top + y(line_idx));
                self.layout[slot] = rebuilt;
            }
        }
    }

    fn paint_gutter(
        &self,
        bounds: Bounds<Pixels>,
        gutter: Pixels,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        w.with_content_mask(Some(ContentMask { bounds }), |w| {
            for l in &self.layout {
                let Some(n) = &l.number else { continue };
                let _ = n.paint(
                    point(bounds.left() + gutter - px(16.) - n.width, l.origin.y),
                    px(HEIGHT),
                    TextAlign::Left,
                    None,
                    w,
                    cx,
                );
            }
        });
    }

    pub(super) fn paint(
        &mut self,
        mut bounds: Bounds<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.track_drag(bounds, w, cx);
        let scale = w.scale_factor();
        if (self.scale - scale).abs() > f32::EPSILON {
            self.layout.clear();
            self.scale = scale;
        }
        let focus = self.focus.is_focused(w);
        let numbered = self.buffer.kind == EditorKind::Yaml;
        let count = self.buffer.lines.len().max(1);
        let current = self.buffer.line(self.buffer.head);
        if focus && self.follow {
            self.scroll.y = self
                .scroll
                .y
                .min(y(current))
                .max(y(current + 1) - bounds.size.height);
        }
        self.limit.y = (y(count) - bounds.size.height).max(px(0.));
        self.scroll.y = self.scroll.y.clamp(px(0.), self.limit.y);
        let top = bounds.top() - self.scroll.y;
        let first = usize::from(self.scroll.y / HEIGHT).min(count);
        let last = usize::from(((self.scroll.y + bounds.size.height) / HEIGHT).ceil()).min(count);
        self.painted_first = first;
        self.painted_last = last;
        self.painted_top = top + y(first);
        let gutter = if numbered { px(58.) } else { px(0.) };
        let viewport_w = (bounds.size.width - gutter).max(px(200.));
        let empty = self.buffer.text.is_empty();
        let mono = numbered || (self.buffer.kind == EditorKind::ShareLinks && !empty);
        let cell = if mono {
            let system = w.text_system();
            system
                .ch_advance(system.resolve_font(&typography::mono()), px(13.))
                .unwrap_or(px(7.8))
        } else {
            px(0.)
        };
        let initial_scroll_x = self.scroll.x;
        self.sync_layout(first, last, viewport_w, cell, w);
        let mut width = px(0.);
        for line in &mut self.layout {
            line.origin = point(bounds.left() + gutter, top + y(line.index));
            width = width.max(line.full_width);
        }
        let text_w = bounds.size.width - gutter;
        if focus
            && self.follow
            && let Some(l) = self.layout.get(current.saturating_sub(first))
        {
            let x = l.x(&self.buffer, self.buffer.head);
            self.scroll.x = self.scroll.x.min(x).max(x - text_w + px(2.));
        }
        self.follow = false;
        self.limit.x = if empty {
            px(0.)
        } else {
            (width - text_w + px(2.)).max(px(0.))
        };
        self.scroll.x = self.scroll.x.clamp(px(0.), self.limit.x);
        if self.scroll.x != initial_scroll_x {
            self.revalidate_slices(bounds.left() + gutter, top, viewport_w, cell, w);
        }
        if numbered {
            self.paint_gutter(bounds, gutter, w, cx);
            bounds.origin.x += gutter;
            bounds.size.width -= gutter;
        }
        w.with_content_mask(Some(ContentMask { bounds }), |w| {
            for line in &mut self.layout {
                line.origin.x -= self.scroll.x;
                line.paint(self.colors, &self.buffer, focus, w, cx);
            }
        });
        // Compare finalized IME marked-text geometry across rendered frames so wheel,
        // glide, caret-follow and parent layout shifts all trigger coordinate refresh.
        let current_mark = self
            .buffer
            .mark
            .clone()
            .map(|mark| self.bounds(mark, bounds));
        if current_mark != self.published_mark {
            self.published_mark = current_mark;
            if self.buffer.mark.is_some() {
                w.invalidate_character_coordinates();
            }
        }
    }
}
