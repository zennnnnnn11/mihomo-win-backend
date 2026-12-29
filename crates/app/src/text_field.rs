//! Single-line and multiline GPUI editor. The same shaped line drives hit tests, the IME
//! candidate rectangle, horizontal scrolling and paint.
mod buffer;
mod layout;
use crate::{
    squircle::Surface,
    theme::{COBALT, LINE},
};
use buffer::Buffer;
use gpui::{
    Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    KeyDownEvent, MouseButton, Pixels, Point, Render, UTF16Selection, Window, canvas, div,
    prelude::*, px, rgb, rgba,
};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Visibility {
    Plain,
    Secret,
}

pub(crate) struct TextField {
    pub(crate) focus: FocusHandle,
    hint: &'static str,
    buffer: Buffer,
    layout: Vec<layout::Line>,
    visibility: Visibility,
    follow: bool,
    dragging: bool,
    scroll: Point<Pixels>,
    limit: Point<Pixels>,
    glide: crate::scroll::Glide,
    dirty: bool,
}
impl TextField {
    fn wheel(&mut self, event: &gpui::ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.glide.wheel(
            &mut self.scroll,
            self.limit,
            crate::scroll::Axis::Editor,
            event,
            cx.reduce_motion(),
        ) {
            self.follow = false;
            cx.stop_propagation();
            cx.notify();
        }
    }
    pub(crate) fn new(hint: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        cx.on_blur(&focus, window, |this, _, cx| {
            this.dragging = false;
            this.glide = crate::scroll::Glide::default();
            this.buffer.mark = None;
            if !this.buffer.multiline {
                this.scroll = Point::default();
            }
            cx.notify();
        })
        .detach();
        cx.on_focus(&focus, window, |_, _, cx| cx.notify()).detach();
        Self {
            focus,
            hint,
            buffer: Buffer::default(),
            layout: Vec::new(),
            visibility: Visibility::Plain,
            follow: true,
            dragging: false,
            scroll: Point::default(),
            limit: Point::default(),
            glide: crate::scroll::Glide::default(),
            dirty: false,
        }
    }
    pub(crate) fn yaml(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut f = Self::new("# 在此输入全局 YAML 覆写", w, cx);
        f.buffer.multiline = true;
        f.buffer.reindex();
        f
    }
    pub(crate) fn secret(&mut self) {
        self.visibility = Visibility::Secret;
    }
    pub(super) fn is_secret(&self) -> bool {
        self.visibility == Visibility::Secret
    }
    pub(crate) fn reset(&mut self, value: String, cx: &mut Context<Self>) {
        self.dirty = false;
        self.glide = crate::scroll::Glide::default();
        self.scroll = Point::default();
        self.sync(value, cx);
    }
    pub(crate) fn can_submit(&self, window: &Window) -> bool {
        self.focus.is_focused(window) && self.buffer.mark.is_none()
    }
    pub(crate) fn text(&self) -> &str {
        &self.buffer.text
    }
    pub(crate) fn sync(&mut self, value: String, cx: &mut Context<Self>) {
        if value == self.buffer.text {
            self.dirty = false;
        } else if !self.dirty {
            self.buffer = Buffer {
                multiline: self.buffer.multiline,
                text: value,
                ..Default::default()
            };
            self.buffer.reindex();
            self.layout.clear();
            self.follow = true;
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
        self.follow = true;
        self.layout.clear();
        cx.notify();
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
            "c" | "x" if ctrl && self.visibility == Visibility::Plain => {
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
            "enter" if b.multiline => {
                b.newline();
                self.edit(cx);
            }
            "tab" if b.multiline => {
                b.indent(extend);
                self.edit(cx);
            }
            "up" | "down" if b.multiline => b.vertical(k.key == "down", extend),
            "z" | "y" if ctrl && b.multiline => {
                b.undo(k.key == "y" || extend);
                self.edit(cx);
            }
            "home" if !ctrl => b.select(b.span(b.line(b.head)).start, extend),
            "end" if !ctrl => b.select(b.span(b.line(b.head)).end, extend),
            "home" => b.select(0, extend),
            "end" => b.select(b.text.len(), extend),
            "left" | "right" => b.step(k.key == "right", extend, ctrl),
            "backspace" | "delete" => {
                b.delete(k.key == "delete", ctrl);
                self.edit(cx);
            }
            _ => return,
        }
        self.follow = true;
        if self.layout.is_empty() {
            w.notify_text_input_changed(&self.focus);
        } else {
            w.notify_text_selection_changed(&self.focus);
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.follow || self.dragging {
            self.glide = crate::scroll::Glide::default();
        } else if self.buffer.multiline {
            let mut frame = crate::motion::Frame::new(cx.reduce_motion());
            self.glide.advance(&mut self.scroll, self.limit, &mut frame);
            frame.schedule(window);
        }
        let entity = cx.entity();
        let focus = self.focus.clone();
        let edge = if focus.is_focused(window) {
            rgb(COBALT).alpha(0.62)
        } else {
            rgba(LINE)
        };
        div()
            .id("editor")
            .key_context(if self.buffer.multiline {
                "Yaml"
            } else {
                "Input"
            })
            .relative()
            .track_focus(&focus)
            .aria_label(self.hint)
            .role(gpui::Role::TextInput)
            .flex()
            .items_center()
            .w_full()
            .when_else(
                self.buffer.multiline,
                |el| el.h_full().py(px(12.)).on_scroll(cx.listener(Self::wheel)),
                |el| el.h(px(35.)),
            )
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
                    this.follow = true;
                    if e.click_count >= 2 {
                        this.buffer.anchor = 0;
                        this.buffer.head = this.text().len();
                    } else {
                        this.buffer.select(this.hit(e.position), e.modifiers.shift);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                if this.dragging {
                    this.buffer.select(this.hit(e.position), true);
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
                .when_else(self.buffer.multiline, gpui::Styled::h_full, |el| {
                    el.h(px(21.))
                }),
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
        Some(self.bounds(self.buffer.bytes(r), bounds))
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let i = self.hit(p);
        Some(self.buffer.utf16(i..i).start)
    }
}
