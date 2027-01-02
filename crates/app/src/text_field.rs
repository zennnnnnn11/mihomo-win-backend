//! Single-line and multiline GPUI editor. The same shaped line drives hit tests, the IME
//! candidate rectangle, horizontal scrolling and paint.
mod buffer;
mod layout;
use crate::{surface, theme::Palette};
use buffer::Buffer;
use gpui::{
    Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    KeyDownEvent, MouseButton, Pixels, Point, Render, UTF16Selection, Window, canvas, div,
    prelude::*, px,
};
use std::ops::Range;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum EditorKind {
    #[default]
    SingleLine,
    Yaml,
    ShareLinks,
}

impl EditorKind {
    fn multiline(self) -> bool {
        self != Self::SingleLine
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Visibility {
    Plain,
    Secret,
}

pub(crate) struct EditorScroll;
impl gpui::EventEmitter<EditorScroll> for TextField {}

pub(crate) struct TextField {
    pub(crate) focus: FocusHandle,
    hint: &'static str,
    buffer: Buffer,
    layout: std::collections::VecDeque<layout::Line>,
    painted_first: usize,
    painted_last: usize,
    painted_top: Pixels,
    published_mark: Option<Bounds<Pixels>>,
    scale: f32,
    colors: &'static Palette,
    visibility: Visibility,
    follow: bool,
    dragging: bool,
    scroll: Point<Pixels>,
    limit: Point<Pixels>,
    glide: crate::scroll::Glide,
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
            cx.emit(EditorScroll);
            cx.stop_propagation();
            cx.notify();
        }
    }
    pub(crate) fn new(hint: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        cx.on_blur(&focus, window, |this, _, cx| {
            this.dragging = false;
            this.glide = crate::scroll::Glide::default();
            this.buffer.unmark();
            if !this.buffer.kind.multiline() {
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
            layout: std::collections::VecDeque::new(),
            painted_first: 0,
            painted_last: 0,
            painted_top: px(0.),
            published_mark: None,
            scale: 0.,
            colors: Palette::for_window(window, cx),
            visibility: Visibility::Plain,
            follow: true,
            dragging: false,
            scroll: Point::default(),
            limit: Point::default(),
            glide: crate::scroll::Glide::default(),
        }
    }
    pub(crate) fn yaml(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut f = Self::new("# 在此输入全局 YAML 覆写", w, cx);
        f.buffer.kind = EditorKind::Yaml;
        f.buffer.reindex();
        f
    }
    pub(crate) fn profile_yaml(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut f = Self::yaml(w, cx);
        f.hint = "# 在此输入独立 YAML 覆写";
        f
    }
    pub(crate) fn set_material(&mut self, material: crate::theme::EffectiveMaterial) {
        if self.colors.material != material {
            self.colors = self.colors.with_material(material);
            self.layout.clear();
        }
    }
    pub(crate) fn revision(&self) -> u64 {
        self.buffer.revision
    }
    pub(crate) fn share_links(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut f = Self::new("每行粘贴一个节点链接，或粘贴 Base64 编码的链接列表", w, cx);
        f.buffer.kind = EditorKind::ShareLinks;
        f.buffer.reindex();
        f
    }
    pub(crate) fn limit_error(&self) -> Option<&'static str> {
        self.buffer
            .oversized
            .then_some(if self.buffer.kind == EditorKind::Yaml {
                "覆写不能超过 8 MiB"
            } else {
                "节点链接内容不能超过 8 MiB"
            })
    }
    pub(crate) fn secret(&mut self) {
        self.visibility = Visibility::Secret;
    }
    pub(super) fn is_secret(&self) -> bool {
        self.visibility == Visibility::Secret
    }
    pub(crate) fn reset(&mut self, value: String, cx: &mut Context<Self>) {
        self.buffer.reset(value);
        self.layout.clear();
        self.painted_first = 0;
        self.painted_last = 0;
        self.published_mark = None;
        self.glide = crate::scroll::Glide::default();
        self.scroll = Point::default();
        self.limit = Point::default();
        self.dragging = false;
        self.follow = true;
        cx.notify();
    }
    pub(crate) fn can_submit(&self, window: &Window) -> bool {
        self.focus.is_focused(window) && self.buffer.mark.is_none()
    }
    pub(crate) fn text(&self) -> &str {
        &self.buffer.text
    }
    pub(crate) fn dirty(&self) -> bool {
        self.buffer.dirty || self.buffer.mark.is_some()
    }
    pub(crate) fn sync(&mut self, value: String, cx: &mut Context<Self>) {
        if self.buffer.mark.is_some() {
            return;
        }
        if value == self.buffer.text {
            self.buffer.dirty = false;
        } else if !self.buffer.dirty {
            self.reset(value, cx);
        }
    }
    pub(crate) fn accept(&mut self) {
        if self.buffer.mark.is_none() {
            self.buffer.dirty = false;
        }
    }
    fn edited(&mut self, revision: u64, cx: &mut Context<Self>) {
        if revision != self.buffer.revision {
            match self.buffer.last_edit.take() {
                Some(buffer::EditImpact::SingleLine {
                    line,
                    removed,
                    inserted,
                }) => {
                    self.layout.retain(|entry| entry.index != line);
                    for entry in &mut self.layout {
                        if entry.index > line {
                            entry.shift_range(removed, inserted);
                        }
                    }
                }
                Some(buffer::EditImpact::Full) | None => {
                    self.layout.clear();
                    self.painted_first = 0;
                    self.painted_last = 0;
                }
            }
        }
        self.follow = true;
        cx.notify();
    }
    fn key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.mark.is_some() {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
            }
            return;
        }
        if event.keystroke.modifiers.alt {
            return;
        }
        let k = &event.keystroke;
        let ctrl = k.modifiers.control;
        let extend = k.modifiers.shift;
        let b = &mut self.buffer;
        let revision = b.revision;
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
                    }
                }
            }
            "v" if ctrl => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    b.replace(None, &text, false, None);
                }
            }
            "enter" if b.kind.multiline() => {
                b.newline();
            }
            "escape" if b.kind == EditorKind::Yaml => {
                w.focus_next(cx);
                cx.stop_propagation();
                return;
            }
            "tab" if !ctrl && b.kind == EditorKind::Yaml => {
                b.indent(extend);
            }
            "up" | "down" if b.kind.multiline() => b.vertical(k.key == "down", extend),
            "z" | "y" if ctrl && b.kind.multiline() => {
                b.undo(k.key == "y" || extend);
            }
            "home" if !ctrl => b.select(b.span(b.line(b.head)).start, extend),
            "end" if !ctrl => b.select(b.span(b.line(b.head)).end, extend),
            "home" => b.select(0, extend),
            "end" => b.select(b.text.len(), extend),
            "left" | "right" => b.step(k.key == "right", extend, ctrl),
            "backspace" | "delete" => {
                b.delete(k.key == "delete", ctrl);
            }
            _ => return,
        }
        if revision == b.revision {
            w.notify_text_selection_changed(&self.focus);
        } else {
            w.notify_text_input_changed(&self.focus);
        }
        cx.stop_propagation();
        self.edited(revision, cx);
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.follow || self.dragging {
            self.glide = crate::scroll::Glide::default();
        } else if self.buffer.kind.multiline() {
            let mut frame = crate::motion::Frame::new(cx.reduce_motion() || !window.is_visible());
            self.glide.advance(&mut self.scroll, self.limit, &mut frame);
            frame.schedule(window);
        }
        let entity = cx.entity();
        let focus = self.focus.clone();
        let focused = focus.is_focused(window);
        let p = Palette::for_window(window, cx).with_material(self.colors.material);
        if self.colors.dark != p.dark {
            // ShapedLine retains foreground colors, including cached line numbers.
            self.layout.clear();
            self.colors = p;
        }
        div()
            .id("editor")
            .key_context(if self.buffer.mark.is_some() {
                "Composing"
            } else {
                match self.buffer.kind {
                    EditorKind::SingleLine => "Input",
                    EditorKind::Yaml => "Yaml",
                    EditorKind::ShareLinks => "ShareLinks",
                }
            })
            .relative()
            .track_focus(&focus)
            .aria_label(self.hint)
            .role(gpui::Role::TextInput)
            .flex()
            .items_center()
            .w_full()
            .when_else(
                self.buffer.kind.multiline(),
                |el| el.h_full().py(px(12.)).on_scroll(cx.listener(Self::wheel)),
                |el| el.h(px(32.)),
            )
            .px(px(10.))
            .cursor_text()
            .rounded(px(surface::CONTROL))
            .border_1()
            .border_color(p.stroke)
            .bg(if focused { p.input_active } else { p.control })
            .when(!focused, |el| el.hover(|s| s.bg(p.control_hover)))
            .child(surface::input_edge(p, focused))
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, w, cx| {
                    this.focus.focus(w, cx);
                    this.buffer.unmark();
                    this.dragging = true;
                    this.follow = true;
                    if e.click_count >= 2 {
                        this.buffer.anchor = 0;
                        this.buffer.head = this.text().len();
                    } else {
                        this.buffer.select(this.hit(e.position), e.modifiers.shift);
                    }
                    w.notify_text_selection_changed(&this.focus);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dragging = false;
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dragging = false;
                    cx.notify();
                }),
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
                .when_else(
                    self.buffer.kind.multiline(),
                    gpui::Styled::h_full,
                    |el| el.h(px(20.)),
                ),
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
        let (bytes, units) = self.buffer.resolve(r);
        *adjusted = Some(units);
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
        self.follow = true;
        cx.notify();
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.buffer.utf16_len)
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer.mark.clone().map(|r| self.buffer.utf16(r))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let revision = self.buffer.revision;
        self.buffer.replace(r, text, false, None);
        self.edited(revision, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        within: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let revision = self.buffer.revision;
        self.buffer.replace(r, text, true, within);
        self.edited(revision, cx);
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
