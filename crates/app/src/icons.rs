//! Original vector marks, drawn on a 20-unit grid.
use crate::model::Page;
use gpui::{
    Canvas, LineCap, LineJoin, PathBuilder, PathStyle, Pixels, Point, StrokeOptions, Styled,
    WindowControlArea, canvas, point, px,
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

fn mark(side: f32, width: f32, draw: impl FnOnce(&mut Pen) + 'static) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let mut pen = Pen {
                path: PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: width,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                })),
                origin: bounds.center() - point(px(10.), px(10.)),
            };
            draw(&mut pen);
            if let Ok(path) = pen.path.build() {
                window.paint_path(path, window.text_style().color);
            }
        },
    )
    .size(px(side))
    .flex_none()
}

pub(crate) fn nav(page: Page) -> Canvas<()> {
    mark(20., 1.5, move |pen| pen.icon(page))
}

pub(crate) fn caption(area: WindowControlArea, maximized: bool) -> Canvas<()> {
    mark(16., 1., move |pen| match area {
        WindowControlArea::Min => pen.line(&[(5.5, 10.5), (14.5, 10.5)]),
        WindowControlArea::Max if maximized => {
            pen.rect(5.5, 7.5, 7., 7.);
            pen.line(&[
                (7.5, 6.),
                (7.5, 5.5),
                (14.5, 5.5),
                (14.5, 12.5),
                (14., 12.5),
            ]);
        }
        WindowControlArea::Max => pen.rect(5.5, 5.5, 9., 9.),
        WindowControlArea::Close => {
            pen.line(&[(5.5, 5.5), (14.5, 14.5)]);
            pen.line(&[(5.5, 14.5), (14.5, 5.5)]);
        }
        WindowControlArea::Drag => {}
    })
}

pub(crate) fn chevron(expanded: bool) -> Canvas<()> {
    mark(16., 1.5, move |pen| {
        let dy = if expanded { -2. } else { 2. };
        pen.line(&[(6., 10. - dy), (10., 10. + dy), (14., 10. - dy)]);
    })
}

pub(crate) fn close() -> Canvas<()> {
    mark(16., 1.4, |pen| {
        pen.line(&[(5.5, 5.5), (14.5, 14.5)]);
        pen.line(&[(14.5, 5.5), (5.5, 14.5)]);
    })
}

pub(crate) fn status(kind: crate::components::InfoBar) -> Canvas<()> {
    use crate::components::InfoBar;
    mark(16., 1.5, move |pen| match kind {
        InfoBar::Information => {
            pen.line(&[(10., 6.), (10., 6.3)]);
            pen.line(&[(10., 9.), (10., 14.)]);
        }
        InfoBar::Caution => {
            pen.line(&[(10., 6.), (10., 10.8)]);
            pen.line(&[(10., 13.7), (10., 14.)]);
        }
        InfoBar::Critical => {
            pen.line(&[(7.25, 7.25), (12.75, 12.75)]);
            pen.line(&[(7.25, 12.75), (12.75, 7.25)]);
        }
    })
}
