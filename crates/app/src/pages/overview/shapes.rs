//! Overview artwork in the demo's 100 × 100 coordinate system.
use crate::{
    surface::OVERLAY,
    theme::{EffectiveMaterial, Palette},
};
use gpui::{
    Background, Bounds, Canvas, Div, PathBuilder, Pixels, Point, Rgba, canvas, div, fill,
    linear_color_stop, linear_gradient, point, prelude::*, px, rgb, size,
};
use std::{f32::consts::TAU, sync::LazyLock};

// Cubic handle length for a quarter circle of unit radius.
const KAPPA: f32 = 0.552_284_8;

#[derive(Clone, Copy, Debug)]
pub(super) enum Shape {
    Cookie9,
    Cookie4,
    Clover4,
    Clover8,
    SoftBurst,
    Gem,
    Circle,
    Sparkle,
}

// Cache the normalized contours, so resizes and motion only transform points.
// An even number of samples per lobe lands exactly on both peaks and valleys.
fn petals(lobes: u16, base: f32, amp: f32, fullness: f32, rotation: f32) -> Vec<Point<f32>> {
    let steps = 2 * lobes * (72 / lobes);
    (0..steps)
        .map(|i| {
            let angle = TAU * f32::from(i) / f32::from(steps);
            let phase = f32::from(lobes) * (angle - rotation.to_radians());
            let radius = base + amp * phase.cos().midpoint(1.).powf(fullness);
            let (sin, cos) = angle.sin_cos();
            point(50. + radius * cos, 50. + radius * sin)
        })
        .collect()
}

static COOKIE9: LazyLock<Vec<Point<f32>>> = LazyLock::new(|| petals(9, 34., 11., 0.90, -90.));
static COOKIE4: LazyLock<Vec<Point<f32>>> = LazyLock::new(|| petals(4, 30., 17., 0.62, 45.));
static CLOVER4: LazyLock<Vec<Point<f32>>> = LazyLock::new(|| petals(4, 24., 23., 0.52, 45.));
static CLOVER8: LazyLock<Vec<Point<f32>>> = LazyLock::new(|| petals(8, 29., 17., 0.58, -90.));
static BURST: LazyLock<Vec<Point<f32>>> = LazyLock::new(|| petals(10, 32., 14., 0.85, -90.));

fn rounded_polygon(
    path: &mut PathBuilder,
    mut at: impl FnMut(f32, f32) -> Point<Pixels>,
    vertices: &[(f32, f32)],
    radius: f32,
) {
    let n = vertices.len();
    for (i, &(x, y)) in vertices.iter().enumerate() {
        let edge = |(a, b): (f32, f32)| (a - x, b - y, (a - x).hypot(b - y));
        let (dx, dy, before) = edge(vertices[(i + n - 1) % n]);
        let (ex, ey, after) = edge(vertices[(i + 1) % n]);
        let r = radius.min(0.45 * before.min(after));
        let start = at(x + dx * r / before, y + dy * r / before);
        if i == 0 {
            path.move_to(start);
        } else {
            path.line_to(start);
        }
        path.curve_to(at(x + ex * r / after, y + ey * r / after), at(x, y));
    }
}

fn transform(center: Point<Pixels>, side: f32, degrees: f32) -> impl Fn(f32, f32) -> Point<Pixels> {
    let (sin, cos) = degrees.to_radians().sin_cos();
    move |x, y| {
        let u = (x - 50.) * side / 100.;
        let v = (y - 50.) * side / 100.;
        center + point(px(u * cos - v * sin), px(u * sin + v * cos))
    }
}

impl Shape {
    fn path(self, mut at: impl FnMut(f32, f32) -> Point<Pixels>) -> PathBuilder {
        let mut path = PathBuilder::fill();
        let mut polar = |points: &[Point<f32>]| {
            path.move_to(at(points[0].x, points[0].y));
            for p in &points[1..] {
                path.line_to(at(p.x, p.y));
            }
        };
        match self {
            Self::Cookie9 => polar(&COOKIE9),
            Self::Cookie4 => polar(&COOKIE4),
            Self::Clover4 => polar(&CLOVER4),
            Self::Clover8 => polar(&CLOVER8),
            Self::SoftBurst => polar(&BURST),
            Self::Gem => rounded_polygon(
                &mut path,
                at,
                &[
                    (50., 10.),
                    (84., 31.),
                    (84., 69.),
                    (50., 90.),
                    (16., 69.),
                    (16., 31.),
                ],
                15.,
            ),
            Self::Circle => {
                let k = 40. * KAPPA;
                path.move_to(at(50., 10.));
                path.cubic_bezier_to(at(90., 50.), at(50. + k, 10.), at(90., 50. - k));
                path.cubic_bezier_to(at(50., 90.), at(90., 50. + k), at(50. + k, 90.));
                path.cubic_bezier_to(at(10., 50.), at(50. - k, 90.), at(10., 50. + k));
                path.cubic_bezier_to(at(50., 10.), at(10., 50. - k), at(50. - k, 10.));
            }
            Self::Sparkle => {
                path.move_to(at(50., 8.));
                path.cubic_bezier_to(at(92., 50.), at(53., 35.), at(65., 47.));
                path.cubic_bezier_to(at(50., 92.), at(65., 53.), at(53., 65.));
                path.cubic_bezier_to(at(8., 50.), at(47., 65.), at(35., 53.));
                path.cubic_bezier_to(at(50., 8.), at(35., 47.), at(47., 35.));
            }
        }
        path.close();
        path
    }
}

#[derive(Clone, Copy)]
pub(super) enum Tint {
    Blue,
    Lavender,
    Purple,
    Mint,
    Sky,
    Slate,
}

impl Tint {
    pub(super) fn wash(self, p: &Palette) -> Rgba {
        let (day, night, light_alpha, dark_alpha) = match self {
            Self::Blue => (0x7c_b6f5, 0x5e_a8ff, 0.40, 0.13),
            Self::Lavender => (0xbe_aefb, 0xa7_8bfa, 0.36, 0.11),
            Self::Purple => (0xb2_94f5, 0xb0_92f8, 0.38, 0.13),
            Self::Mint => (0x78_dba0, 0x42_c96d, 0.38, 0.12),
            Self::Sky => (0x70_c4f7, 0x38_bdf8, 0.40, 0.13),
            Self::Slate => (0xb6_c3d4, 0x94_a3b8, 0.42, 0.10),
        };
        if p.dark {
            rgb(night).alpha(dark_alpha)
        } else {
            rgb(day).alpha(light_alpha)
        }
    }
}

#[derive(Debug)]
pub(super) struct Stamp {
    shape: Shape,
    color: Rgba,
    side: f32,
    degrees: f32,
    offset: Point<Pixels>,
}

impl Shape {
    // Center relative to the anchor at full size.
    pub(super) fn stamp(self, color: Rgba, side: f32, degrees: f32, (x, y): (f32, f32)) -> Stamp {
        Stamp {
            shape: self,
            color,
            side,
            degrees,
            offset: point(px(x), px(y)),
        }
    }
}

impl Stamp {
    // Scale about the card corner so it stays covered throughout a crossfade.
    pub(super) fn scaled(mut self, scale: f32) -> Self {
        self.offset *= scale;
        self.side *= scale;
        self
    }

    fn brush(&self, angle: f32) -> Background {
        if matches!(self.shape, Shape::Sparkle) {
            return self.color.into();
        }
        // D3D11 evaluates the gradient over the entire path before clipping.
        // Retain the silhouette even at the farthest inward petal.
        linear_gradient(
            angle,
            linear_color_stop(self.color, 0.08),
            linear_color_stop(self.color.opacity(0.62), 0.98),
        )
    }

    // Rotation-independent disk inside the contour. The sampled petals lose
    // less than 0.1 normalized units to chords (at least 140 segments). The
    // closest chord across a rounded gem vertex is over 31 units from center.
    fn inner_radius(&self) -> f32 {
        let radius = match self.shape {
            Shape::Cookie9 => 33.9,
            Shape::Cookie4 => 29.9,
            Shape::Clover8 => 28.9,
            Shape::SoftBurst => 31.9,
            Shape::Gem => 31.,
            Shape::Circle => 36.,
            Shape::Clover4 | Shape::Sparkle => 0.,
        };
        self.side * radius / 100.
    }
}

#[derive(Clone, Copy)]
pub(super) enum Anchor {
    TopRight,
    RightCenter,
    BottomRight,
}

impl Anchor {
    // Even-odd fill would add ink wherever the cutout falls outside the shape.
    // Its entire Bezier control hull fits in the square from 1 to OVERLAY.
    fn covers_corner(self, stamp: &Stamp) -> bool {
        let y = match self {
            Self::TopRight => stamp.offset.y,
            Self::BottomRight => -stamp.offset.y,
            Self::RightCenter => return false,
        };
        let farthest = |v: Pixels| {
            let v = f32::from(v);
            (v - 1.).abs().max((v - OVERLAY).abs())
        };
        farthest(-stamp.offset.x).hypot(farthest(y)) < stamp.inner_radius()
    }

    fn round_corner(self, path: &mut PathBuilder, origin: Point<Pixels>, stamp: &Stamp) {
        if !self.covers_corner(stamp) {
            return;
        }
        let r = px(OVERLAY - 1.);
        let (tip, from, to) = match self {
            Self::RightCenter => return,
            Self::TopRight => (
                origin + point(px(-1.), px(1.)),
                point(-r, px(0.)),
                point(px(0.), r),
            ),
            Self::BottomRight => (
                origin + point(px(-1.), px(-1.)),
                point(px(0.), -r),
                point(-r, px(0.)),
            ),
        };
        path.move_to(tip + from);
        path.cubic_bezier_to(tip + to, tip + from * (1. - KAPPA), tip + to * (1. - KAPPA));
        path.line_to(tip);
        path.close();
    }

    pub(super) fn layer<const N: usize>(self, p: &Palette, stamps: [Stamp; N]) -> Option<Div> {
        if p.material == EffectiveMaterial::Contrast {
            return None;
        }
        // Only this non-interactive sibling clips. Focus outlines and the card's
        // actual controls stay outside its mask, above the artwork.
        let artwork = canvas(
            |_, _, _| (),
            move |bounds, (), w, _| {
                // GPUI uses CSS angles. Keep the fade fixed while contours turn.
                let (origin, angle) = match self {
                    Self::TopRight => (bounds.top_right(), 215.),
                    Self::RightCenter => (point(bounds.right(), bounds.center().y), 270.),
                    Self::BottomRight => (bounds.bottom_right(), 315.),
                };
                let mask = gpui::ContentMask {
                    bounds: bounds.inset(px(1.)),
                };
                w.with_content_mask(Some(mask), |w| {
                    for stamp in stamps {
                        if stamp.color.a <= 0. {
                            continue;
                        }
                        let at = transform(origin + stamp.offset, stamp.side, stamp.degrees);
                        let mut path = stamp.shape.path(at);
                        self.round_corner(&mut path, origin, &stamp);
                        if let Ok(path) = path.build() {
                            w.paint_path(path, stamp.brush(angle));
                        }
                    }
                });
            },
        )
        .size_full();
        Some(div().absolute().inset_0().overflow_hidden().child(artwork))
    }
}

pub(super) fn badge(shape: Shape, bg: Rgba, dot: Rgba, degrees: f32, side: f32) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), w, _| {
            let center = bounds.center();
            if let Ok(path) = shape.path(transform(center, side, degrees)).build() {
                w.paint_path(path, bg);
                let r = px(side * 0.14);
                let bounds = Bounds::centered_at(center, size(r * 2., r * 2.));
                w.paint_quad(fill(bounds, dot).corner_radii(r));
            }
        },
    )
    .size(px(side))
    .flex_none()
}

pub(super) fn unit(t: f32) -> f32 {
    t.clamp(0., 1.)
}

pub(super) fn mode_weights(position: f32) -> [f32; 3] {
    let t = position.clamp(0., 2.);
    [1. - unit(t), 1. - (t - 1.).abs(), unit(t - 1.)]
}

#[cfg(test)]
mod tests {
    use super::super::{hero_stamps, memory_stamp, route_styles, routing_stamps, tiles};
    use super::*;

    #[test]
    fn every_overview_stamp_covers_or_skips_the_corner_cutout() {
        let p = Palette::for_appearance(gpui::WindowAppearance::Light);
        let top = Anchor::TopRight;
        let bottom = Anchor::BottomRight;
        assert!(!Anchor::RightCenter.covers_corner(&memory_stamp(p)));
        for t in [0., 0.25, 0.5, 0.75, 1.] {
            for small in [false, true] {
                let [cookie, star] = hero_stamps(p, t, small);
                assert!(top.covers_corner(&cookie), "{cookie:?}");
                assert!(!top.covers_corner(&star));
                assert_eq!(star.brush(215.).as_solid(), Some(star.color.into()));
                let action_top = if small { 96. } else { 132. };
                assert!(f32::from(cookie.offset.y) + 0.45 * cookie.side < action_top);
            }
            for show_live in [false, true] {
                for small in [false, true] {
                    let list_top = if small { 51. } else { 55. };
                    // Both legs of the segment track, including the zero-weight contours.
                    for position in [t, 1. + t] {
                        for stamp in routing_stamps(route_styles(p, position), show_live, small) {
                            assert!(top.covers_corner(&stamp), "{stamp:?}");
                            assert!(
                                f32::from(stamp.offset.y) + 0.47 * stamp.side < list_top,
                                "{stamp:?} overlaps route-0 at y={list_top}"
                            );
                        }
                    }
                }
            }
            for wide in [false, true] {
                let [circle, gem] = tiles::proxy_stamps(p, t, wide);
                let burst = tiles::outbound_stamp(p, t, wide);
                let clover = tiles::tun_stamp(p, t, wide);
                for stamp in [burst, circle, gem, clover] {
                    assert!(bottom.covers_corner(&stamp), "{stamp:?}");
                }
            }
        }
        // Shrinking in place instead of about the anchor would expose the wedge.
        let mut undersized = tiles::tun_stamp(p, 1., true);
        undersized.side *= 0.55;
        assert!(!bottom.covers_corner(&undersized));
    }

    // Every point on a line or Bezier is in the convex hull of its controls.
    // Project the hull onto the chord's radial direction to bound it away from
    // the origin. The resulting disk stays inside the contour at any rotation.
    fn check_hull(radius: f32, a: Point<f32>, b: Point<f32>, controls: &[Point<f32>]) {
        let axis = a + b;
        let limit = radius * axis.x.hypot(axis.y);
        for v in [a, b].iter().chain(controls) {
            assert!(
                axis.x * v.x + axis.y * v.y > limit,
                "{v:?}, radius {radius}"
            );
        }
    }

    #[test]
    fn corner_disks_fit_the_actual_path_segments() {
        for shape in [
            Shape::Cookie9,
            Shape::Cookie4,
            Shape::SoftBurst,
            Shape::Clover8,
            Shape::Gem,
            Shape::Circle,
        ] {
            let radius = shape.stamp(rgb(0), 100., 0., (0., 0.)).inner_radius();
            let mut vertices = Vec::new();
            let path = shape.path(|x, y| {
                vertices.push(point(x - 50., y - 50.));
                point(px(x), px(y))
            });
            assert!(path.build().is_ok());
            // GPUI receives endpoints before Bezier controls.
            match shape {
                Shape::Gem => {
                    let corners = vertices.as_chunks::<3>().0;
                    for (i, &[a, b, control]) in corners.iter().enumerate() {
                        check_hull(radius, a, b, &[control]);
                        check_hull(radius, b, corners[(i + 1) % corners.len()][0], &[]);
                    }
                }
                Shape::Circle => {
                    let mut a = vertices[0];
                    for &[b, c, d] in vertices[1..].as_chunks::<3>().0 {
                        // Subdivide each quarter circle once to tighten the bound.
                        let ac = (a + c) * 0.5;
                        let db = (d + b) * 0.5;
                        let cd = (c + d) * 0.5;
                        let left = (ac + cd) * 0.5;
                        let right = (cd + db) * 0.5;
                        let mid = (left + right) * 0.5;
                        check_hull(radius, a, mid, &[ac, left]);
                        check_hull(radius, mid, b, &[right, db]);
                        a = b;
                    }
                }
                _ => {
                    vertices.push(vertices[0]);
                    for edge in vertices.windows(2) {
                        check_hull(radius, edge[0], edge[1], &[]);
                    }
                }
            }
        }
    }

    #[test]
    fn all_contours_stay_inside_the_normalized_square() {
        for shape in [
            Shape::Cookie9,
            Shape::Cookie4,
            Shape::Clover4,
            Shape::Clover8,
            Shape::SoftBurst,
            Shape::Gem,
            Shape::Circle,
            Shape::Sparkle,
        ] {
            for scale in [0.22, 0.55, 0.84, 0.95, 1., 1.06] {
                for turn in -24_i16..=24 {
                    let angle = f32::from(turn) * 17.3;
                    let at = transform(point(px(50.), px(50.)), 100. * scale, angle);
                    let mut count = 0;
                    let path = shape.path(|x, y| {
                        let v = at(x, y);
                        for coordinate in [v.x, v.y].map(f32::from) {
                            assert!(coordinate.is_finite());
                            assert!(coordinate > 0. && coordinate < 100., "{shape:?} {v:?}");
                        }
                        count += 1;
                        v
                    });
                    assert!(count >= 3 && path.build().is_ok(), "{shape:?}");
                }
            }
        }
    }

    #[test]
    fn crossfades_are_bounded_and_conserve_weight() {
        for (input, toggle, modes) in [
            (-1., 0., [1., 0., 0.]),
            (0., 0., [1., 0., 0.]),
            (0.5, 0.5, [0.5, 0.5, 0.]),
            (1., 1., [0., 1., 0.]),
            (1.5, 1., [0., 0.5, 0.5]),
            (2., 1., [0., 0., 1.]),
            (3., 1., [0., 0., 1.]),
        ] {
            let weights = mode_weights(input);
            assert!((unit(input) - toggle).abs() < f32::EPSILON);
            assert!((weights.iter().sum::<f32>() - 1.).abs() < f32::EPSILON);
            for (weight, expected) in weights.into_iter().zip(modes) {
                assert!(weight.is_finite() && (0. ..=1.).contains(&weight));
                assert!((weight - expected).abs() < f32::EPSILON);
            }
        }
    }
}
