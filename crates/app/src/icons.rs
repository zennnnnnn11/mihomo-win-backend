//! Embedded Fluent Color navigation icons and original vector control marks.
use crate::model::Page;
use gpui::{
    Canvas, Div, Image, ImageFormat, LineCap, LineJoin, PathBuilder, PathStyle, Pixels, Point,
    StrokeOptions, Styled, WindowControlArea, canvas, div, img, point, prelude::*, px, rgb,
};
use std::sync::{Arc, LazyLock};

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

// GPUI keys its decoded image cache by Image::id. Construct the encoded images once.
static NAV: LazyLock<[Arc<Image>; Page::ALL.len()]> = LazyLock::new(|| {
    Page::ALL.map(|page| {
        let bytes: &[u8] = match page {
            Page::Overview => include_bytes!("../assets/icons/ic_fluent_apps_24_color.png"),
            Page::Proxies => include_bytes!("../assets/icons/ic_fluent_globe_24_color.png"),
            Page::Profiles => {
                include_bytes!("../assets/icons/ic_fluent_document_folder_24_color.png")
            }
            Page::Pipeline => include_bytes!("../assets/icons/ic_fluent_org_24_color.png"),
            Page::Rules => include_bytes!("../assets/icons/ic_fluent_options_24_color.png"),
            Page::Activity => include_bytes!("../assets/icons/ic_fluent_history_24_color.png"),
            Page::Preferences => include_bytes!("../assets/icons/ic_fluent_settings_24_color.png"),
        };
        Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()))
    })
});

pub(crate) fn nav_image(page: Page) -> Arc<Image> {
    NAV[page as usize].clone()
}

#[derive(Clone, Copy)]
pub(crate) enum NodeIcon {
    Library,
    Edit,
    Confirmed,
    Document,
}

impl NodeIcon {
    pub(crate) fn image(self) -> Arc<Image> {
        static ICONS: LazyLock<[Arc<Image>; 4]> = LazyLock::new(|| {
            let pngs: [&[u8]; 4] = [
                include_bytes!("../assets/icons/ic_fluent_library_24_color.png"),
                include_bytes!("../assets/icons/ic_fluent_document_edit_24_color.png"),
                include_bytes!("../assets/icons/ic_fluent_checkmark_circle_24_color.png"),
                include_bytes!("../assets/icons/ic_fluent_document_text_24_color.png"),
            ];
            pngs.map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png.to_vec())))
        });
        ICONS[self as usize].clone()
    }
}

pub(crate) fn nav(page: Page, dark: bool) -> Div {
    div()
        .relative()
        .size(px(20.))
        .flex_none()
        .when(dark && page == Page::Overview, |el| {
            // The Apps tile ends at #383B3D. Outline its two exposed edges
            // on dark surfaces without recoloring the official gradient.
            el.child(
                div()
                    .absolute()
                    .left(px(1.5))
                    .bottom(px(1.5))
                    .size(px(9.))
                    .rounded(px(1.5))
                    .rounded_bl(px(3.))
                    .bg(rgb(crate::theme::APPS_EDGE)),
            )
        })
        .child(
            img(nav_image(page))
                .size(px(20.))
                .flex_none()
                .debug_selector(|| format!("nav-icon-{page:?}")),
        )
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

pub(crate) fn outbound() -> Canvas<()> {
    mark(16., 1.3, |pen| {
        pen.line(&[(2., 13.), (2., 10.), (5., 7.), (14., 7.)]);
        pen.line(&[(10.5, 3.5), (14., 7.), (10.5, 10.5)]);
        pen.line(&[(2., 3.), (2., 4.), (5., 7.)]);
    })
}

pub(crate) fn system_proxy() -> Canvas<()> {
    mark(16., 1.3, |pen| {
        pen.rect(1.5, 2., 13., 9.);
        pen.line(&[(8., 11.), (8., 14.)]);
        pen.line(&[(5., 14.), (11., 14.)]);
        pen.line(&[(5., 6.5), (11., 6.5)]);
        pen.line(&[(9., 4.5), (11., 6.5), (9., 8.5)]);
    })
}

pub(crate) fn network_adapter() -> Canvas<()> {
    mark(16., 1.3, |pen| {
        pen.rect(1.5, 2.5, 13., 10.);
        pen.line(&[
            (4., 5.),
            (12., 5.),
            (12., 8.),
            (10., 8.),
            (10., 10.),
            (6., 10.),
            (6., 8.),
            (4., 8.),
            (4., 5.),
        ]);
        pen.line(&[(4., 14.5), (12., 14.5)]);
    })
}

pub(crate) fn refresh() -> Canvas<()> {
    mark(16., 1.35, |pen| {
        pen.path.move_to(pen.at(15.5, 11.5));
        pen.path.arc_to(
            point(px(5.7), px(5.7)),
            px(0.),
            true,
            true,
            pen.at(14.8, 7.),
        );
        pen.line(&[(14.8, 3.5), (14.8, 7.), (11.3, 7.)]);
    })
}

pub(crate) fn forward() -> Canvas<()> {
    mark(16., 1.25, |pen| pen.line(&[(6., 4.), (10., 8.), (6., 12.)]))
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

#[cfg(all(test, feature = "visual-tests"))]
#[test]
fn fluent_color_icons_are_distinct_transparent_64px_pngs() -> Result<(), Box<dyn std::error::Error>>
{
    assert_eq!(Page::ALL.len(), 7);
    let mut ids = std::collections::HashSet::new();
    let nodes = [
        NodeIcon::Library,
        NodeIcon::Edit,
        NodeIcon::Confirmed,
        NodeIcon::Document,
    ];
    let images = Page::ALL
        .map(nav_image)
        .into_iter()
        .chain(nodes.map(NodeIcon::image));
    let mut pixels = std::collections::HashSet::new();
    for image in images {
        assert!(ids.insert(image.id()));
        let rgba = image::load_from_memory_with_format(&image.bytes, image::ImageFormat::Png)?
            .into_rgba8();
        assert_eq!(rgba.dimensions(), (64, 64));
        assert!(rgba.pixels().any(|p| p[3] == 0));
        assert!(rgba.pixels().any(|p| p[3] == 255));
        assert!(rgba.pixels().any(|p| (1..255).contains(&p[3])));
        assert!(pixels.insert(rgba.into_raw()));
    }
    assert_eq!(ids.len(), 11);
    for page in Page::ALL {
        assert!(Arc::ptr_eq(&nav_image(page), &nav_image(page)));
    }
    for icon in nodes {
        assert!(Arc::ptr_eq(&icon.image(), &icon.image()));
    }
    Ok(())
}
