//! Single-line GPUI editor. The same shaped line drives hit tests, the IME
//! candidate rectangle, horizontal scrolling and paint.
mod buffer;
use crate::{
    squircle::Surface,
    theme::{COBALT, INK, LINE, MUTED},
    typography,
};
use buffer::Buffer;
use gpui::{
    Bounds, ClipboardItem, ContentMask, Context, ElementInputHandler, EntityInputHandler,
    FocusHandle, KeyDownEvent, MouseButton, Pixels, Point, Render, ShapedLine, TextAlign, TextRun,
    UTF16Selection, Window, canvas, div, fill, point, prelude::*, px, rgb, rgba, size,
};
use std::ops::Range;

pub(crate) struct TextField {
    pub(crate) focus: FocusHandle,
    hint: &'static str,
    buffer: Buffer,
    layout: Option<(ShapedLine, Point<Pixels>)>,
    dragging: bool,
    scroll: Pixels,
    dirty: bool,
}
impl TextField {
    pub(crate) fn new(hint: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        cx.on_blur(&focus, window, |this, _, cx| {
            this.dragging = false;
            this.buffer.mark = None;
            this.scroll = px(0.);
            cx.notify();
        })
        .detach();
        cx.on_focus(&focus, window, |_, _, cx| cx.notify()).detach();
        Self {
            focus,
            hint,
            buffer: Buffer::default(),
            layout: None,
            dragging: false,
            scroll: px(0.),
            dirty: false,
        }
    }
    pub(crate) fn text(&self) -> &str {
        &self.buffer.text
    }
    pub(crate) fn sync(&mut self, value: String, cx: &mut Context<Self>) {
        if value == self.buffer.text {
            self.dirty = false;
        } else if !self.dirty {
            self.buffer = Buffer {
                text: value,
                ..Default::default()
            };
            self.layout = None;
            cx.notify();
        }
    }
    pub(crate) fn accept(&mut self) {
        if self.buffer.mark.is_none() {
            self.dirty = false;
        }
    }
    fn edit(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.layout = None;
        cx.notify();
    }
    fn hit(&self, x: Pixels) -> usize {
        self.layout.as_ref().map_or(0, |(line, origin)| {
            line.closest_index_for_x(x - origin.x)
                .min(self.text().len())
        })
    }
    fn key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.mark.is_some() || event.keystroke.modifiers.alt {
            return;
        }
        let k = &event.keystroke;
        let ctrl = k.modifiers.control;
        let extend = k.modifiers.shift;
        let b = &mut self.buffer;
        match k.key.as_str() {
            "a" if ctrl => {
                b.anchor = 0;
                b.head = b.text.len();
            }
            "c" | "x" if ctrl => {
                if !b.selection().is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(b.text[b.selection()].into()));
                    if k.key == "x" {
                        b.delete(false, false);
                        self.edit(cx);
                    }
                }
            }
            "v" if ctrl => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    b.replace(None, &text, false, None);
                    self.edit(cx);
                }
            }
            "home" => b.select(0, extend),
            "end" => b.select(b.text.len(), extend),
            "left" | "right" => b.step(k.key == "right", extend, ctrl),
            "backspace" | "delete" => {
                b.delete(k.key == "delete", ctrl);
                self.edit(cx);
            }
            _ => return,
        }
        if self.layout.is_none() {
            w.notify_text_input_changed(&self.focus);
        } else {
            w.notify_text_selection_changed(&self.focus);
        }
        cx.stop_propagation();
        cx.notify();
    }
    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.focus.is_focused(window);
        let b = &self.buffer;
        let empty = b.text.is_empty();
        let text = if empty { self.hint } else { &b.text };
        let run = TextRun {
            len: text.len(),
            font: typography::ui(),
            color: rgb(if empty { MUTED } else { INK }).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.to_owned().into(), px(13.), &[run], None);
        let caret = line.x_for_index(b.head);
        if focus {
            self.scroll = self
                .scroll
                .min(caret)
                .max(caret - bounds.size.width + px(2.))
                .max(px(0.));
        }
        let origin = bounds.origin - point(self.scroll, px(0.));
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let rect = |r: Range<usize>, top: f32, h: f32| {
                let x = line.x_for_index(r.start);
                Bounds::new(
                    origin + point(x, px(top)),
                    size((line.x_for_index(r.end) - x).max(px(1.)), px(h)),
                )
            };
            if focus && !b.selection().is_empty() {
                window.paint_quad(fill(rect(b.selection(), 0., 20.), rgb(COBALT).alpha(0.15)));
            }
            let _ = line.paint(origin, px(20.), TextAlign::Left, None, window, cx);
            if focus {
                if let Some(mark) = &b.mark {
                    window.paint_quad(fill(rect(mark.clone(), 19., 1.), rgb(COBALT)));
                }
                if b.selection().is_empty() {
                    window.paint_quad(fill(rect(b.selection(), 1., 18.), rgb(COBALT)));
                }
            }
        });
        self.layout = Some((line, origin));
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let focus = self.focus.clone();
        let edge = if focus.is_focused(window) {
            rgb(COBALT).alpha(0.62)
        } else {
            rgba(LINE)
        };
        div()
            .id("editor")
            .relative()
            .track_focus(&focus)
            .aria_label(self.hint)
            .role(gpui::Role::TextInput)
            .flex()
            .items_center()
            .w_full()
            .h(px(35.))
            .px(px(11.))
            .cursor_text()
            .child(
                Surface {
                    edge,
                    ..Surface::glass(0.12)
                }
                .layer(10.),
            )
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, w, cx| {
                    this.focus.focus(w, cx);
                    this.dragging = true;
                    if e.click_count >= 2 {
                        this.buffer.anchor = 0;
                        this.buffer.head = this.text().len();
                    } else {
                        this.buffer
                            .select(this.hit(e.position.x), e.modifiers.shift);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                if this.dragging {
                    this.buffer.select(this.hit(e.position.x), true);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), w, cx| {
                        w.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                        entity.update(cx, |this, cx| this.paint(bounds, w, cx));
                    },
                )
                .w_full()
                .h(px(20.)),
            )
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.buffer.bytes(r);
        *adjusted = Some(self.buffer.utf16(bytes.clone()));
        Some(self.text()[bytes].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.utf16(self.buffer.selection()),
            reversed: self.buffer.head < self.buffer.anchor,
        })
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, _: &mut Window, cx: &mut Context<Self>) {
        let r = self.buffer.bytes(r);
        self.buffer.anchor = r.start;
        self.buffer.head = r.end;
        cx.notify();
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text().encode_utf16().count())
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer.mark.clone().map(|r| self.buffer.utf16(r))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.mark = None;
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.replace(r, text, false, None);
        self.edit(cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        within: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.replace(r, text, true, within);
        self.edit(cx);
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let Some((line, origin)) = &self.layout else {
            return Some(bounds);
        };
        let r = self.buffer.bytes(r);
        let x = line.x_for_index(r.start);
        Some(Bounds::new(
            *origin + point(x, px(0.)),
            size(
                (line.x_for_index(r.end) - x).max(px(1.)),
                bounds.size.height,
            ),
        ))
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let i = self.hit(p.x);
        Some(self.buffer.utf16(i..i).start)
    }
}
