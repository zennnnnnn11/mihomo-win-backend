use super::{Buffer, TextField};
use crate::{
    theme::{INK, MUTED},
    typography,
};
use gpui::{
    Bounds, ContentMask, Context, Pixels, Point, ShapedLine, TextAlign, TextRun, Window, fill,
    point, px, rgb, size,
};
use std::ops::Range;
const HEIGHT: f32 = 21.;
fn y(i: usize) -> Pixels {
    let n = u32::try_from(i).unwrap_or_default();
    px(
        (f32::from(u16::try_from(n >> 16).unwrap_or_default()) * 65536.
            + f32::from(u16::try_from(n & 65535).unwrap_or_default()))
            * HEIGHT,
    )
}
pub(super) struct Line {
    range: Range<usize>,
    origin: Point<Pixels>,
    shaped: ShapedLine,
    masked: bool,
}
impl Line {
    fn x(&self, b: &Buffer, i: usize) -> Pixels {
        let end = i.clamp(self.range.start, self.range.end);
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
    fn paint(&self, b: &Buffer, focus: bool, w: &mut Window, cx: &mut Context<TextField>) {
        let sel = b.selection();
        if focus && !sel.is_empty() && sel.start <= self.range.end && sel.end > self.range.start {
            w.paint_quad(fill(self.rect(b, sel.clone()), rgb(INK).alpha(0.14)));
        }
        let _ = self
            .shaped
            .paint(self.origin, px(HEIGHT), TextAlign::Left, None, w, cx);
        if focus {
            if let Some(mark) = &b.mark
                && mark.start <= self.range.end
                && mark.end > self.range.start
            {
                let mut rect = self.rect(b, mark.clone());
                rect.origin.y += px(HEIGHT - 2.);
                rect.size.height = px(1.);
                w.paint_quad(fill(rect, rgb(INK)));
            }
            if sel.is_empty() && b.head >= self.range.start && b.head <= self.range.end {
                w.paint_quad(fill(self.rect(b, sel), rgb(INK)));
            }
        }
    }
}
fn shape(w: &Window, text: &str, mono: bool, muted: bool) -> ShapedLine {
    let color = rgb(if muted { MUTED } else { INK }).into();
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
    w.text_system()
        .shape_line(text.to_owned().into(), px(13.), &runs, None)
}
impl TextField {
    pub(super) fn hit(&self, p: Point<Pixels>) -> usize {
        let Some(l) = self
            .layout
            .iter()
            .find(|l| p.y < l.origin.y + px(HEIGHT))
            .or_else(|| self.layout.last())
        else {
            return self.buffer.head;
        };
        let k = l.shaped.closest_index_for_x(p.x - l.origin.x);
        if l.masked {
            return self
                .text()
                .char_indices()
                .nth(k / '•'.len_utf8())
                .map_or(self.text().len(), |(i, _)| i);
        }
        (l.range.start + k).min(l.range.end)
    }
    pub(super) fn bounds(&self, r: Range<usize>, fallback: Bounds<Pixels>) -> Bounds<Pixels> {
        self.layout
            .iter()
            .find(|l| r.start >= l.range.start && r.start <= l.range.end)
            .map_or(fallback, |l| l.rect(&self.buffer, r))
    }
    pub(super) fn paint(
        &mut self,
        mut bounds: Bounds<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.focus.is_focused(w);
        let b = &self.buffer;
        let mono = b.multiline;
        let count = b.lines.len().max(1);
        let current = b.line(b.head);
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
        let first = b
            .lines
            .partition_point(|&pos| top + y(b.line(pos) + 1) <= bounds.top());
        self.layout.clear();
        let gutter = if mono { px(58.) } else { px(0.) };
        let mut width = px(0.);
        for i in first..count {
            let pos = top + y(i);
            if pos >= bounds.bottom() {
                break;
            }
            let r = b.span(i);
            let empty = b.text.is_empty();
            let masked = self.is_secret() && !empty;
            let mask;
            let text = if empty {
                self.hint
            } else if masked {
                mask = "•".repeat(b.text.chars().count());
                &mask
            } else {
                &b.text[r.clone()]
            };
            let shaped = shape(w, text, mono, empty);
            width = width.max(shaped.width);
            self.layout.push(Line {
                origin: point(bounds.left() + gutter, pos),
                shaped,
                range: r,
                masked,
            });
        }
        if mono {
            w.with_content_mask(Some(ContentMask { bounds }), |w| {
                for (i, l) in self.layout.iter().enumerate() {
                    let n = shape(w, &(first + i + 1).to_string(), true, true);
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
            bounds.origin.x += gutter;
            bounds.size.width -= gutter;
        }
        if focus
            && self.follow
            && let Some(l) = self.layout.get(current.saturating_sub(first))
        {
            let x = l.x(b, b.head);
            self.scroll.x = self.scroll.x.min(x).max(x - bounds.size.width + px(2.));
        }
        self.follow = false;
        self.limit.x = (width - bounds.size.width + px(2.)).max(px(0.));
        self.scroll.x = self.scroll.x.clamp(px(0.), self.limit.x);
        w.with_content_mask(Some(ContentMask { bounds }), |w| {
            for line in &mut self.layout {
                line.origin.x -= self.scroll.x;
                line.paint(b, focus, w, cx);
            }
        });
    }
}
