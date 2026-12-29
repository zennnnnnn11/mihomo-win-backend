//! Original vector marks, drawn on a 20-unit grid.
use crate::{
    model::Page,
    theme::{COBALT, RED, WHITE},
};
use gpui::{
    Bounds, Canvas, PathBuilder, Pixels, Point, Rgba, Styled, WindowControlArea, canvas, fill,
    point, px, rgb, size,
};

struct Pen {
    path: PathBuilder,
    origin: Point<Pixels>,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> Point<Pixels> {
        self.origin + point(px(x), px(y))
    }

    fn line(&mut self, points: &[(f32, f32)]) {
        for (i, &(x, y)) in points.iter().enumerate() {
            let p = self.at(x, y);
            if i == 0 {
                self.path.move_to(p);
            } else {
                self.path.line_to(p);
            }
        }
    }

    fn oval(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let dx = w * 0.552_284_8;
        let dy = h * 0.552_284_8;
        self.path.move_to(self.at(x, y - h));
        self.path.cubic_bezier_to(
            self.at(x + w, y),
            self.at(x + dx, y - h),
            self.at(x + w, y - dy),
        );
        self.path.cubic_bezier_to(
            self.at(x, y + h),
            self.at(x + w, y + dy),
            self.at(x + dx, y + h),
        );
        self.path.cubic_bezier_to(
            self.at(x - w, y),
            self.at(x - dx, y + h),
            self.at(x - w, y + dy),
        );
        self.path.cubic_bezier_to(
            self.at(x, y - h),
            self.at(x - w, y - dy),
            self.at(x - dx, y - h),
        );
        self.path.close();
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.line(&[(x + 1., y), (x + w - 1., y)]);
        self.path
            .curve_to(self.at(x + w, y + 1.), self.at(x + w, y));
        self.path.line_to(self.at(x + w, y + h - 1.));
        self.path
            .curve_to(self.at(x + w - 1., y + h), self.at(x + w, y + h));
        self.path.line_to(self.at(x + 1., y + h));
        self.path
            .curve_to(self.at(x, y + h - 1.), self.at(x, y + h));
        self.path.line_to(self.at(x, y + 1.));
        self.path.curve_to(self.at(x + 1., y), self.at(x, y));
        self.path.close();
    }

    fn icon(&mut self, page: Page) {
        match page {
            Page::Overview => {
                for x in [2.5, 11.5] {
                    for y in [2.5, 11.5] {
                        self.rect(x, y, 6., 6.);
                    }
                }
            }
            Page::Proxies => {
                self.oval(10., 10., 8., 8.);
                self.oval(10., 10., 3.7, 8.);
                self.line(&[(2., 10.), (18., 10.)]);
            }
            Page::Profiles => {
                self.line(&[(2., 6.5), (10., 2.5), (18., 6.5), (10., 10.5)]);
                self.path.close();
                for y in [10., 13.5] {
                    self.line(&[(2., y), (10., y + 4.), (18., y)]);
                }
            }
            Page::Rules => {
                for (y, x) in [(4.5, 13.), (10., 6.), (15.5, 11.)] {
                    self.line(&[(2., y), (x - 2., y)]);
                    self.oval(x, y, 1.85, 1.85);
                    self.line(&[(x + 2., y), (18., y)]);
                }
            }
            Page::Activity => self.line(&[
                (1., 10.),
                (5., 10.),
                (8., 3.),
                (12., 17.),
                (15., 10.),
                (19., 10.),
            ]),
            Page::Preferences => {
                self.oval(10., 10., 3., 3.);
                for i in 0..8_u8 {
                    for (offset, r) in [
                        (-0.5, 6.8),
                        (-0.28, 6.8),
                        (-0.17, 8.5),
                        (0.17, 8.5),
                        (0.28, 6.8),
                    ] {
                        let (s, c) =
                            ((f32::from(i) + offset) * std::f32::consts::FRAC_PI_4).sin_cos();
                        let p = self.at(10. + r * c, 10. + r * s);
                        if i == 0 && offset < -0.4 {
                            self.path.move_to(p);
                        } else {
                            self.path.line_to(p);
                        }
                    }
                }
                self.path.close();
            }
        }
    }
}

fn mark(color: Rgba, width: f32, draw: impl FnOnce(&mut Pen) + 'static) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let mut pen = Pen {
                path: PathBuilder::stroke(px(width)),
                origin: bounds.origin,
            };
            draw(&mut pen);
            if let Ok(path) = pen.path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(20.))
    .flex_none()
}

pub(crate) fn nav(page: Page, color: Rgba) -> Canvas<()> {
    mark(color, 1.38, move |pen| pen.icon(page))
}

pub(crate) fn cross() -> Canvas<()> {
    mark(rgb(WHITE), 1.9, |pen| {
        pen.line(&[(3., 10.), (17., 10.)]);
        pen.line(&[(10., 3.), (10., 17.)]);
    })
}

pub(crate) fn caption(area: WindowControlArea, maximized: bool, color: Rgba) -> Canvas<()> {
    mark(color, 1.2, move |pen| match area {
        WindowControlArea::Min => pen.line(&[(4.5, 10.5), (15.5, 10.5)]),
        WindowControlArea::Max if maximized => {
            pen.rect(4.5, 7.5, 8., 8.);
            pen.line(&[
                (7.5, 6.),
                (7.5, 4.5),
                (15.5, 4.5),
                (15.5, 12.5),
                (14., 12.5),
            ]);
        }
        WindowControlArea::Max => pen.rect(5.5, 5.5, 9., 9.),
        WindowControlArea::Close => {
            pen.line(&[(5., 5.), (15., 15.)]);
            pen.line(&[(5., 15.), (15., 5.)]);
        }
        WindowControlArea::Drag => {}
    })
}

// An engraved meridian on the overview plate. Decorative, never telemetry.
pub(crate) fn atlas() -> Canvas<()> {
    canvas(
        |_, _, _| (),
        |bounds, (), window, _| {
            let center = bounds.center();
            let r = bounds.size.height * 0.46;
            let mut path = PathBuilder::stroke(px(0.82));
            let project = |x: f32, y: f32| {
                center + point(r * (0.94 * x - 0.342 * y), r * (0.342 * x + 0.94 * y))
            };
            for i in -7_i8..=7 {
                let k = f32::from(i) / 7.;
                path.move_to(project(0., -1.));
                path.cubic_bezier_to(
                    project(k, 0.),
                    project(k * 0.5523, -1.),
                    project(k, -0.5523),
                );
                path.cubic_bezier_to(project(0., 1.), project(k, 0.5523), project(k * 0.5523, 1.));
            }
            for i in -5_i8..=5 {
                let y = f32::from(i) / 6.;
                let x = (1. - y * y).sqrt();
                path.move_to(project(-x, y));
                path.cubic_bezier_to(
                    project(x, y),
                    project(-x * 0.45, y + 0.26 * x),
                    project(x * 0.45, y + 0.26 * x),
                );
            }
            if let Ok(p) = path.build() {
                window.paint_path(p, rgb(COBALT).alpha(0.38));
            }
            let anchor = project(0.52, -0.41);
            for (rad, color) in [(6., WHITE), (3.5, RED)] {
                let dot = Bounds::centered_at(anchor, size(px(rad * 2.), px(rad * 2.)));
                window.paint_quad(fill(dot, rgb(color)).corner_radii(px(rad)));
            }
        },
    )
    .flex_none()
}
