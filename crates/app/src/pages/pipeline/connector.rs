//! Source centers are measured after Taffy's absolute edge snapping. All drawing
//! uses window pixels, including the page's scroll and transition offsets.
use crate::{components::Ui, theme::EffectiveMaterial, typography::caption};
use gpui::{
    Bounds, Div, PathBuilder, Pixels, Rgba, Window, canvas, div, point, prelude::*, px, relative,
};
use mihomo_backend::ProfileMode;
use std::{cell::Cell, rc::Rc};

#[cfg(all(test, feature = "visual-tests"))]
#[derive(Default)]
pub(crate) struct Attachments(pub(crate) Rc<Cell<Option<[Pixels; 3]>>>);
#[cfg(all(test, feature = "visual-tests"))]
impl gpui::Global for Attachments {}

fn paint(builder: PathBuilder, color: Rgba, window: &mut Window) {
    match builder.build() {
        Ok(path) => window.paint_path(path, color),
        Err(error) => eprintln!("Pipeline connector: {error}"),
    }
}

fn neutral(ui: &Ui<'_, '_>) -> (Pixels, Rgba) {
    if ui.colors.material == EffectiveMaterial::Contrast {
        (px(2.), ui.colors.primary)
    } else {
        (px(1.5), ui.colors.strong)
    }
}

fn branch(
    bounds: Bounds<Pixels>,
    x: Pixels,
    right: bool,
    active: bool,
    width: Pixels,
) -> PathBuilder {
    let mut path = if active {
        PathBuilder::stroke(width)
    } else {
        PathBuilder::stroke(width).dash_array(&[px(4.), px(4.)])
    };
    let dir = if right { -1. } else { 1. };
    let y = bounds.top();
    let center = bounds.center().x;
    let radius = point(px(8.), px(8.));
    path.move_to(point(x, y));
    path.line_to(point(x, y + px(8.)));
    path.arc_to(
        radius,
        px(0.),
        false,
        right,
        point(x + px(8. * dir), y + px(16.)),
    );
    if active {
        path.line_to(point(center - px(8. * dir), y + px(16.)));
        path.arc_to(radius, px(0.), false, !right, point(center, y + px(24.)));
    } else {
        path.line_to(point(center - px(12. * dir), y + px(16.)));
    }
    path
}

fn trunk(bounds: Bounds<Pixels>, inset: f32, width: Pixels) -> PathBuilder {
    let x = bounds.center().x;
    let y = bounds.bottom() - px(4.);
    let mut path = PathBuilder::stroke(width);
    path.move_to(point(x, bounds.top() + px(inset)));
    path.line_to(point(x, y));
    path.move_to(point(x - px(4.), y - px(4.)));
    path.line_to(point(x, y));
    path.line_to(point(x + px(4.), y - px(4.)));
    path
}

fn strip(ui: &Ui<'_, '_>, text: &'static str, merge: bool) -> Div {
    let height = if merge {
        ui.fit(56., 44.)
    } else {
        ui.fit(32., 24.)
    };
    div().relative().flex_none().w_full().h(height).child(
        caption(text)
            .absolute()
            .left(relative(0.5))
            .ml(px(12.))
            .top(height / 2. - px(8.) + if merge { px(10.) } else { px(0.) })
            .text_color(ui.colors.secondary),
    )
}

pub(super) fn sources(ui: &Ui<'_, '_>, row: Div, mode: Option<ProfileMode>) -> Div {
    let centers = Rc::new(Cell::new(None));
    let measured = Rc::clone(&centers);
    let row = row.on_children_prepainted(move |children, _, _| {
        if let [left, right] = children.as_slice() {
            measured.set(Some([left.center().x, right.center().x]));
        }
    });
    let accent = (px(2.), ui.colors.accent);
    let muted = neutral(ui);
    #[cfg(all(test, feature = "visual-tests"))]
    let probe = ui.cx.try_global::<Attachments>().map(|a| Rc::clone(&a.0));
    let merge = canvas(
        |_, _, _| (),
        move |bounds, (), w, _| {
            let Some([left, right]) = centers.get() else {
                return;
            };
            #[cfg(all(test, feature = "visual-tests"))]
            if let Some(probe) = probe {
                probe.set(Some([left, bounds.center().x, right]));
            }
            for (x, is_right, active) in [
                (left, false, mode == Some(ProfileMode::Preserve)),
                (right, true, mode == Some(ProfileMode::ExtractNodes)),
            ] {
                let (width, color) = if active { accent } else { muted };
                paint(branch(bounds, x, is_right, active, width), color, w);
            }
            let (width, color) = if mode.is_some() { accent } else { muted };
            paint(trunk(bounds, 24., width), color, w);
        },
    );
    crate::components::column()
        .flex_none()
        .w_full()
        .child(row)
        .child(
            strip(ui, "通用基线", true)
                .debug_selector(|| "pipeline-merge".into())
                .child(merge.absolute().inset_0()),
        )
}

pub(super) fn step(ui: &Ui<'_, '_>, text: &'static str) -> Div {
    let (width, color) = neutral(ui);
    strip(ui, text, false).child(
        canvas(
            |_, _, _| (),
            move |bounds, (), w, _| {
                paint(trunk(bounds, 0., width), color, w);
            },
        )
        .absolute()
        .inset_0(),
    )
}
