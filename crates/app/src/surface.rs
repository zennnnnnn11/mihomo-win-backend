//! Native rounded quads keep borders and fills on the same pixel grid.
use crate::theme::Palette;
use gpui::{
    BoxShadow, Canvas, ContentMask, Div, Rgba, Styled, canvas, div, fill, prelude::*, px, rgb, rgba,
};

pub(crate) const CONTROL: f32 = 4.;
pub(crate) const OVERLAY: f32 = 8.;

pub(crate) fn card(p: &Palette) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(OVERLAY))
        .bg(p.card)
        .border_1()
        .border_color(p.card_stroke)
}

pub(crate) fn flyout(p: &Palette) -> Div {
    let shadow = |y, blur, opacity| {
        BoxShadow::new(px(0.), px(y), rgb(0).alpha(opacity).into()).blur_radius(px(blur))
    };
    card(p).bg(p.flyout).shadow(vec![
        shadow(2., 4., if p.dark { 0.22 } else { 0.08 }),
        shadow(8., 20., if p.dark { 0.28 } else { 0.12 }),
    ])
}

// A GPUI quad has one border color. Clip the stronger edge to the rounded
// silhouette, including the ends of the TextBox focus underline.
fn edge(color: Rgba, top: bool, thickness: f32) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), w, _| {
            let mut band = bounds;
            band.size.height = px(thickness);
            if !top {
                band.origin.y = bounds.bottom() - band.size.height;
            }
            w.with_content_mask(Some(ContentMask { bounds: band }), |w| {
                w.paint_quad(fill(bounds, color).corner_radii(px(CONTROL)));
            });
        },
    )
    .absolute()
    .inset_0()
}

pub(crate) fn input_edge(p: &Palette, focused: bool) -> Canvas<()> {
    if focused {
        edge(p.accent, false, 2.)
    } else {
        edge(p.strong, false, 1.)
    }
}

pub(crate) fn control(p: &Palette, fill: Rgba, accent: bool, pressed: f32) -> Div {
    let (stroke, bevel) = if accent {
        (
            rgba(0xffff_ff14),
            rgba(if p.dark { 0x0000_0023 } else { 0x0000_0066 }),
        )
    } else {
        (p.stroke, p.stroke_elevated)
    };
    // Normal controls catch light along the top in dark mode. Accent
    // controls have a darker lower edge in both themes.
    let top = p.dark && !accent;
    let extra = if accent {
        bevel
    } else {
        bevel.alpha((bevel.a - stroke.a) / (1. - stroke.a))
    };
    div()
        .absolute()
        .inset_0()
        .rounded(px(CONTROL))
        .border_1()
        .border_color(stroke)
        .bg(fill)
        .child(edge(extra.opacity(1. - pressed), top, 1.))
}

pub(crate) fn segment_track(p: &Palette) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(6.))
        .bg(p.segment_track)
        .border_1()
        .border_color(p.stroke)
}

pub(crate) fn segment_pill(p: &Palette, x: f32, cell: f32, press: f32) -> Div {
    let fill = p.segment_pill.blend(p.subtle_pressed.opacity(press));
    div()
        .absolute()
        .top(px(2.))
        .left(px(x + 2.))
        .h(px(28.))
        .w(px(cell - 4.))
        .child(control(p, fill, false, press))
}

pub(crate) fn indicator(p: &Palette, height: f32) -> Div {
    div()
        .absolute()
        .left_0()
        .top(gpui::relative(0.5))
        .mt(px(-height / 2.))
        .w(px(3.))
        .h(px(height))
        .rounded_full()
        .bg(p.accent)
}
