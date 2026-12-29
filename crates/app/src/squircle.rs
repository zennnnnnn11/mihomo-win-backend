//! A continuous corner in local coordinates. Units are multiples of the nominal radius.
//! Three cubics per turn, with zero curvature at each straight edge.
use crate::theme::{INK, LINE, WHITE};
use gpui::{
    Background, Bounds, BoxShadow, Canvas, Corners, PathBuilder, Pixels, Point, Rgba, Styled,
    Window, canvas, fill, linear_color_stop, linear_gradient, point, px, rgb, rgba,
};
use std::sync::LazyLock;

const SMOOTHING: f32 = 0.60;
const REACH: f32 = 1. + SMOOTHING;
type Knot = (f32, f32);

// Top edge -> right edge around (0,0). The middle cubic approximates the
// remaining circular arc. Match its *actual* endpoint curvature, not 1/r.
// For a cubic with final handle h and penultimate arm b turning by θ,
// k(end) = 2 b sin(θ) / (3 h²). Solve this for b on each shoulder.
static CORNER: LazyLock<[Knot; 10]> = LazyLock::new(|| {
    let theta = std::f32::consts::FRAC_PI_4 * SMOOTHING;
    let sweep = std::f32::consts::FRAC_PI_2 - 2. * theta;
    let (sin, cos) = theta.sin_cos();
    let h = (theta * 0.5).tan();
    let arc = 4. / 3. * (sweep * 0.25).tan();
    let curvature = 2. * (1. - sweep.cos() - arc * sweep.sin()) / (3. * arc * arc);
    let b = 1.5 * curvature * h * h / sin;
    let p = (sin - 1., 1. - cos);
    let q = (p.0 + arc * cos, p.1 + arc * sin);
    let u = h - 1.;
    [
        (-REACH, 0.),
        (u - b, 0.),
        (u, 0.),
        p,
        q,
        (-q.1, -q.0),
        (-p.1, -p.0),
        (0., -u),
        (0., b - u),
        (0., REACH),
    ]
});

fn radius(bounds: Bounds<Pixels>, requested: f32) -> f32 {
    let extent = f32::from(bounds.size.width.min(bounds.size.height));
    requested.min(extent / (2. * REACH)).max(0.)
}

fn trace(builder: &mut PathBuilder, bounds: Bounds<Pixels>, r: f32, top_only: bool) {
    let corners = [
        bounds.origin,
        bounds.top_right(),
        bounds.bottom_right(),
        bounds.bottom_left(),
    ];
    for (i, origin) in corners
        .into_iter()
        .enumerate()
        .take(if top_only { 2 } else { 4 })
    {
        let transform = |(x, y): Knot| -> Point<Pixels> {
            let (a, b) = match i {
                0 => (y, -x),
                1 => (x, y),
                2 => (-y, x),
                _ => (-x, -y),
            };
            origin + point(px(a * r), px(b * r))
        };
        let start = transform(CORNER[0]);
        if i == 0 {
            builder.move_to(start);
        } else {
            builder.line_to(start);
        }
        for cubic in CORNER[1..].as_chunks::<3>().0 {
            builder.cubic_bezier_to(
                transform(cubic[2]),
                transform(cubic[0]),
                transform(cubic[1]),
            );
        }
    }
    if !top_only {
        builder.close();
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Surface {
    pub(crate) fill: Background,
    pub(crate) edge: Rgba,
    pub(crate) light: f32,
    pub(crate) elevation: f32,
}

impl Surface {
    pub(crate) fn glass(elevation: f32) -> Self {
        Self {
            fill: linear_gradient(
                180.,
                linear_color_stop(rgba(0xffff_ffed), 0.),
                linear_color_stop(rgba(0xfefe_fed6), 1.),
            ),
            edge: rgba(LINE),
            light: 0.95,
            elevation,
        }
    }

    pub(crate) fn flat(color: Rgba) -> Self {
        Self {
            fill: color.into(),
            edge: color.alpha(0.),
            light: 0.,
            elevation: 0.,
        }
    }

    pub(crate) fn layer(self, r: f32) -> Canvas<()> {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| self.paint(bounds, r, window),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    pub(crate) fn paint(self, bounds: Bounds<Pixels>, requested: f32, window: &mut Window) {
        let r = radius(bounds, requested);
        if r <= 0. {
            if !bounds.is_empty() {
                window.paint_quad(fill(bounds, self.fill));
            }
            return;
        }
        if self.elevation > 0. {
            let shadow = |dy, blur, spread, alpha: f32| {
                BoxShadow::new(
                    px(0.),
                    px(dy),
                    rgb(INK).alpha(alpha * self.elevation).into(),
                )
                .blur_radius(px(blur))
                .spread_radius(px(spread))
            };
            window.paint_drop_shadows(
                bounds,
                Corners::all(px(r)),
                &[shadow(6., 12., -3., 0.09), shadow(1.5, 3., -0.5, 0.065)],
            );
        }
        let mut path = PathBuilder::fill();
        trace(&mut path, bounds, r, false);
        let Ok(outline) = path.build() else {
            window.paint_quad(fill(bounds, self.fill));
            return;
        };
        window.paint_path(outline, self.fill);
        let hair = 1. / window.scale_factor();
        for (inset, color, top_only) in [
            (0.5 * hair, self.edge, false),
            (1.5 * hair, rgb(WHITE).alpha(self.light), true),
        ] {
            if color.a <= 0. || r <= inset {
                continue;
            }
            let mut stroke = PathBuilder::stroke(px(hair));
            trace(&mut stroke, bounds.inset(px(inset)), r - inset, top_only);
            if let Ok(path) = stroke.build() {
                window.paint_path(path, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    fn curvature(prev: Knot, left: Knot, join: Knot) -> f32 {
        let (x, y) = (left.0 - prev.0, left.1 - prev.1);
        2. * (x * (join.1 - left.1) - y * (join.0 - left.0)) / (3. * x.hypot(y).powi(3))
    }

    #[test]
    fn g2_at_lines_and_both_internal_joins() {
        let p = *CORNER;
        assert!(curvature(p[0], p[1], p[2]).abs() < 1e-6);
        assert!(curvature(p[9], p[8], p[7]).abs() < 1e-6);
        for i in [3, 6] {
            let [prev, left, join, right, next] = [p[i - 2], p[i - 1], p[i], p[i + 1], p[i + 2]];
            assert!(curvature(join, left, right).abs() < 1e-5);
            let incoming = -curvature(join, left, prev);
            assert!((incoming - curvature(join, right, next)).abs() < 1e-5);
            assert!((incoming - 1.).abs() < 0.002);
        }
        for pair in p.windows(2) {
            assert!(pair[0].0 <= pair[1].0 && pair[0].1 <= pair[1].1);
        }
    }

    #[test]
    fn symmetric_and_no_overlap_even_on_tiny_badges() {
        for (&(x, y), &(u, v)) in CORNER.iter().zip(CORNER.iter().rev()) {
            assert!((x + v).abs() + (y + u).abs() < 1e-6);
        }
        for (w, h) in [(0., 0.), (1., 3.), (80., 19.), (28., 28.), (600., 180.)] {
            let bounds = Bounds::new(point(px(2.), px(3.)), size(px(w), px(h)));
            let r = radius(bounds, 22.);
            assert!(2. * REACH * r <= w.min(h) + 1e-5);
            if r > 0. {
                let mut path = PathBuilder::fill();
                trace(&mut path, bounds, r, false);
                assert!(path.build().is_ok());
            }
        }
    }
}
