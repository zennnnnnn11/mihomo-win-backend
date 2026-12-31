use super::{
    Mark, Symbol,
    geometry::{Op, Point, draw},
};
use crate::theme::{Palette, mix};
use gpui::{
    Canvas, LineCap, LineJoin, PathBuilder, PathStyle, Rgba, canvas, point, prelude::*, px,
};

impl Symbol {
    pub(super) fn tone(self, palette: &Palette, neutral: Rgba) -> Rgba {
        match self {
            Symbol::Stopped | Symbol::Offline => neutral,
            Symbol::Retrying => palette.caution,
            Symbol::Error => palette.critical,
            Symbol::Rule
            | Symbol::Global
            | Symbol::Direct
            | Symbol::Working
            | Symbol::Probing
            | Symbol::Syncing => palette.accent,
        }
    }
}

impl Mark {
    pub(crate) fn tile(self, palette: &Palette) -> Rgba {
        let tone = self.symbol.tone(palette, palette.secondary);
        mix(palette.accent, tone, self.pose(0., 48.).openness)
    }

    pub(crate) fn hero(self, hover: f32, size: f32) -> Canvas<()> {
        let pose = self.pose(hover, size);
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let palette = Palette::for_window(window, cx);
                let origin = bounds.origin;
                let scale = bounds.size.width / 48.;
                let map = |p: Point| point(origin.x + scale * p.0, origin.y + scale * p.1);
                draw(pose, palette, |ops, ink| {
                    let mut path = if ink.stroke > 0. {
                        PathBuilder::stroke(scale * ink.stroke)
                    } else {
                        PathBuilder::fill()
                    };
                    if let PathStyle::Stroke(options) = &mut path.style {
                        options.line_cap = LineCap::Round;
                        options.line_join = LineJoin::Round;
                    }
                    for &op in ops {
                        match op {
                            Op::Move(p) => path.move_to(map(p)),
                            Op::Line(p) => path.line_to(map(p)),
                            Op::Quad(a, b) => path.curve_to(map(b), map(a)),
                            Op::Cubic(a, b, c) => path.cubic_bezier_to(map(c), map(a), map(b)),
                            Op::Close => path.close(),
                        }
                    }

                    if let Ok(built) = path.build() {
                        window.paint_path(
                            built,
                            ink.color.alpha((ink.opacity * 255.).round() / 255.),
                        );
                    }
                });
            },
        )
        .size(px(size))
        .flex_none()
    }

    pub(crate) fn logo(self, hover: f32) -> Canvas<()> {
        self.hero(hover, 28.)
    }

    pub(crate) fn indicator(self) -> Canvas<()> {
        self.hero(0., 16.)
    }
}
