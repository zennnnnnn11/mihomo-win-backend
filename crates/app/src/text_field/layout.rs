use super::{Buffer, EditorKind, TextField};
use crate::{theme::Palette, typography};
use gpui::{
    Bounds, ContentMask, Context, Pixels, Point, ShapedLine, TextAlign, TextRun, Window, fill,
    point, px, size,
};
use std::ops::Range;
const HEIGHT: f32 = 20.;
fn y(i: usize) -> Pixels {
    px(HEIGHT) * i
}
pub(super) struct Line {
    index: usize,
    number: Option<ShapedLine>,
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
                w.paint_quad(fill(rect, p.primary));
            }
            if sel.is_empty() && b.head >= self.range.start && b.head <= self.range.end {
                w.paint_quad(fill(self.rect(b, sel), p.primary));
            }
        }
    }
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
        let Some(first) = self.layout.front() else {
            return self.buffer.head;
        };
        let index = usize::from((p.y - first.origin.y) / HEIGHT);
        let l = self
            .layout
            .get(index)
            .or_else(|| self.layout.back())
            .unwrap_or(first);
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
        let Some(first) = self.layout.front() else {
            return fallback;
        };
        self.buffer
            .line(r.start)
            .checked_sub(first.index)
            .and_then(|i| self.layout.get(i))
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
        let b = &self.buffer;
        let numbered = b.kind == EditorKind::Yaml;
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
        let first = usize::from(self.scroll.y / HEIGHT).min(count);
        let last = usize::from(((self.scroll.y + bounds.size.height) / HEIGHT).ceil()).min(count);
        let gutter = if numbered { px(58.) } else { px(0.) };
        let empty = b.text.is_empty();
        let mono = numbered || (b.kind == EditorKind::ShareLinks && !empty);
        let masked = self.is_secret() && !empty;
        let make_line = |i: usize| {
            let range = b.span(i);
            let mask;
            let text = if empty {
                self.hint
            } else if masked {
                mask = "•".repeat(b.text.chars().count());
                &mask
            } else {
                &b.text[range.clone()]
            };
            Line {
                index: i,
                number: numbered.then(|| shape(w, self.colors, &(i + 1).to_string(), true, true)),
                origin: Point::default(),
                shaped: shape(w, self.colors, text, mono, empty),
                range,
                masked,
            }
        };
        // Edits invalidate the layout. Scrolling keeps overlapping rows and
        // shapes only the newly exposed ends of the viewport.
        self.layout
            .retain(|line| (first..last).contains(&line.index));
        let start = self.layout.front().map_or(first, |line| line.index);
        for i in (first..start).rev() {
            self.layout.push_front(make_line(i));
        }
        let end = self.layout.back().map_or(first, |line| line.index + 1);
        self.layout.extend((end..last).map(make_line));
        let mut width = px(0.);
        for line in &mut self.layout {
            line.origin = point(bounds.left() + gutter, top + y(line.index));
            width = width.max(line.shaped.width);
        }
        if numbered {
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
        self.limit.x = if empty {
            px(0.)
        } else {
            (width - bounds.size.width + px(2.)).max(px(0.))
        };
        self.scroll.x = self.scroll.x.clamp(px(0.), self.limit.x);
        w.with_content_mask(Some(ContentMask { bounds }), |w| {
            for line in &mut self.layout {
                line.origin.x -= self.scroll.x;
                line.paint(self.colors, b, focus, w, cx);
            }
        });
    }
}
