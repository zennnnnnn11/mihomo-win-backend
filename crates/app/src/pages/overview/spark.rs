//! Uniformly spaced telemetry samples. No clock or animation subscription.
use crate::{bridge::Metrics, model::index, theme::Palette};
use gpui::{
    Bounds, PathBuilder, Pixels, Window, canvas, fill, linear_color_stop, linear_gradient, point,
    prelude::*, px, size,
};

fn normalized(value: u64, peak: u64) -> f32 {
    // Map the entire u64 range to subpixel precision without overflowing a product.
    let units = u128::from(value) * u128::from(u16::MAX) / u128::from(peak.max(1));
    u16::try_from(units).map_or(1., |v| f32::from(v) / f32::from(u16::MAX))
}

fn slope(before: f32, after: f32) -> f32 {
    if before.signum() != after.signum() {
        return 0.;
    }
    let limit = 1.5 * before.abs().min(after.abs());
    before.midpoint(after).clamp(-limit, limit)
}

// Each control lies in its endpoint's half of the interval: |m| / 3 <= |d| / 2.
// Ordered control ordinates make the derivative sign-preserving, including at zero.
fn segments(values: &[f32]) -> impl Iterator<Item = [f32; 4]> + '_ {
    values.windows(2).enumerate().map(|(i, pair)| {
        let (a, b) = (pair[0], pair[1]);
        let delta = b - a;
        let left = if i == 0 {
            delta
        } else {
            slope(a - values[i - 1], delta)
        };
        let right = values.get(i + 2).map_or(delta, |v| slope(delta, *v - b));
        [a, a + left / 3., b - right / 3., b]
    })
}

fn trace(w: &mut Window, p: &Palette, bounds: Bounds<Pixels>, values: &[f32], download: bool) {
    if values.len() < 2 {
        return;
    }
    let step = bounds.size.width / index(values.len() - 1);
    let at = |x: Pixels, v: f32| point(x, bounds.bottom() - bounds.size.height * v);
    let start = at(bounds.left(), values[0]);
    let mut stroke = PathBuilder::stroke(px(if download { 1.75 } else { 1.25 }));
    stroke.move_to(start);
    let mut area = download.then(|| {
        let mut path = PathBuilder::fill();
        path.move_to(bounds.bottom_left());
        path.line_to(start);
        path
    });
    for (i, [_, c1, c2, b]) in segments(values).enumerate() {
        let x = bounds.left() + step * index(i);
        let end = at(x + step, b);
        let first = at(x + step / 3., c1);
        let second = at(x + step * (2. / 3.), c2);
        stroke.cubic_bezier_to(end, first, second);
        if let Some(path) = &mut area {
            path.cubic_bezier_to(end, first, second);
        }
    }
    if let Some(mut path) = area {
        path.line_to(bounds.bottom_right());
        path.close();
        if let Ok(path) = path.build() {
            w.paint_path(
                path,
                linear_gradient(
                    180.,
                    linear_color_stop(p.accent.alpha(0.12), 0.),
                    linear_color_stop(p.accent.alpha(0.), 1.),
                ),
            );
        }
    }
    if let Ok(path) = stroke.build() {
        w.paint_path(path, if download { p.accent } else { p.secondary });
    }
}

pub(super) fn chart(p: &'static Palette, data: &Metrics) -> impl IntoElement {
    let peak = data
        .rates
        .iter()
        .fold(1, |max, r| max.max(r.down).max(r.up));
    let (down, up): (Vec<_>, Vec<_>) = data
        .rates
        .iter()
        .map(|r| (normalized(r.down, peak), normalized(r.up, peak)))
        .unzip();
    canvas(
        |_, _, _| (),
        move |bounds, (), w, _| {
            let plot = bounds.inset(px(4.));
            if plot.size.width <= px(0.) || plot.size.height <= px(0.) {
                return;
            }
            for (fraction, color) in [
                (1. / 3., p.divider.opacity(0.55)),
                (2. / 3., p.divider.opacity(0.55)),
                (1., p.divider),
            ] {
                let y = w.pixel_snap(plot.top() + plot.size.height * fraction);
                w.paint_quad(fill(
                    Bounds::new(point(plot.left(), y), size(plot.size.width, px(1.))),
                    color,
                ));
            }
            trace(w, p, plot, &down, true);
            trace(w, p, plot, &up, false);
            if let Some(last) = down.last() {
                let center = point(plot.right(), plot.bottom() - plot.size.height * *last);
                for (radius, color) in [
                    (px(4.), p.base.blend(p.layer).blend(p.card)),
                    (px(3.), p.accent),
                ] {
                    let bounds = Bounds::new(
                        center - point(radius, radius),
                        size(radius * 2., radius * 2.),
                    );
                    w.paint_quad(fill(bounds, color).corner_radii(radius));
                }
            }
        },
    )
    .w_full()
    .flex_1()
    .min_h_0()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_segments_stay_inside_each_sample_interval() {
        for raw in [
            &[][..],
            &[0],
            &[u64::MAX],
            &[0, 0, 0],
            &[7, 7, 7, 7],
            &[0, 1, 0, 1, 0],
            &[0, u64::MAX, 0, 0, 1],
            &[0, 1, 2, 60_000, 60_001, 60_001, 3, 2, 0],
            &[u64::MAX, u64::MAX - 1, 0, u64::MAX / 2, u64::MAX],
        ] {
            let peak = raw.iter().copied().fold(1, u64::max);
            let values: Vec<_> = raw.iter().map(|&v| normalized(v, peak)).collect();
            assert_eq!(segments(&values).count(), raw.len().saturating_sub(1));
            let mut previous = None;
            for [a, c1, c2, b] in segments(&values) {
                assert!((0. ..=1.).contains(&a) && (0. ..=1.).contains(&b));
                let controls = [a, c1, c2, b];
                assert!(controls.is_sorted() || controls.iter().rev().is_sorted());
                if let Some(slope) = previous {
                    assert!(f32::abs((c1 - a) - slope) <= f32::EPSILON);
                }
                previous = Some(b - c2);
                for frame in 0..=128_u8 {
                    let t = f32::from(frame) / 128.;
                    let mix = |x, y| x + (y - x) * t;
                    let v = mix(mix(mix(a, c1), mix(c1, c2)), mix(mix(c1, c2), mix(c2, b)));
                    assert!(
                        v >= 0. && v >= a.min(b) - f32::EPSILON && v <= a.max(b) + f32::EPSILON
                    );
                }
            }
        }
    }
}
