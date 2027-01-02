//! Both lanes use the same arrival times, each with its own zero-to-peak scale.
use crate::{
    bridge::Metrics,
    components::{Ui, column, row},
    format::rate,
    theme::{EffectiveMaterial, Palette},
    typography::{caption, number, semibold},
};
use gpui::{
    Bounds, Div, PathBuilder, Pixels, Point, Rgba, Window, canvas, fill, linear_color_stop,
    linear_gradient, point, prelude::*, px, rgb, size,
};

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Download,
    Upload,
}

struct Trend {
    current: u64,
    peak: u64,
    // Seconds before the latest reading, and fraction of this direction's peak.
    points: Vec<Point<f32>>,
}

impl Trend {
    fn runs(&self) -> impl Iterator<Item = &[Point<f32>]> {
        // Match the Activity view's tolerance for a late or coalesced reading.
        self.points.chunk_by(|a, b| a.x - b.x <= 3.)
    }
}

impl Direction {
    fn trend(self, data: &Metrics) -> Option<Trend> {
        let latest = data.rates.back()?;
        let value = |down, up| match self {
            Self::Download => down,
            Self::Upload => up,
        };
        let peak = data.rates.iter().map(|r| value(r.down, r.up)).max()?;
        let points = data
            .rates
            .iter()
            .map(|r| {
                point(
                    latest.elapsed.saturating_sub(r.elapsed).as_secs_f32(),
                    normalized(value(r.down, r.up), peak),
                )
            })
            .collect();
        Some(Trend {
            current: value(latest.down, latest.up),
            peak,
            points,
        })
    }
}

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
fn segments(values: &[Point<f32>]) -> impl Iterator<Item = [f32; 4]> + '_ {
    values.windows(2).enumerate().map(|(i, pair)| {
        let (a, b) = (pair[0].y, pair[1].y);
        let delta = b - a;
        let left = if i == 0 {
            delta
        } else {
            slope(a - values[i - 1].y, delta)
        };
        let right = values.get(i + 2).map_or(delta, |v| slope(delta, v.y - b));
        [a, a + left / 3., b - right / 3., b]
    })
}

fn trace(w: &mut Window, bounds: Bounds<Pixels>, values: &[Point<f32>], color: Rgba, shade: bool) {
    let x = |v: &Point<f32>| {
        bounds.right() - bounds.size.width * (v.x / f32::from(Metrics::RATE_SECONDS))
    };
    let at = |x: Pixels, v: f32| point(x, bounds.bottom() - bounds.size.height * v);
    let start = at(x(&values[0]), values[0].y);
    if values.len() == 1 {
        w.paint_quad(
            fill(
                Bounds::new(start - point(px(1.5), px(1.5)), size(px(3.), px(3.))),
                color,
            )
            .corner_radii(px(1.5)),
        );
        return;
    }
    let mut stroke = PathBuilder::stroke(px(1.8));
    stroke.move_to(start);
    let mut area = shade.then(|| {
        let mut path = PathBuilder::fill();
        path.move_to(point(start.x, bounds.bottom()));
        path.line_to(start);
        path
    });
    for (pair, [_, c1, c2, b]) in values.windows(2).zip(segments(values)) {
        let left = x(&pair[0]);
        let right = x(&pair[1]);
        let third = (right - left) / 3.;
        let end = at(right, b);
        let first = at(left + third, c1);
        let second = at(right - third, c2);
        stroke.cubic_bezier_to(end, first, second);
        if let Some(path) = &mut area {
            path.cubic_bezier_to(end, first, second);
        }
    }
    if let Some(mut path) = area {
        path.line_to(point(x(&values[values.len() - 1]), bounds.bottom()));
        path.close();
        if let Ok(path) = path.build() {
            w.paint_path(
                path,
                linear_gradient(
                    180.,
                    linear_color_stop(color.alpha(0.21), 0.),
                    linear_color_stop(color.alpha(0.025), 1.),
                ),
            );
        }
    }
    if let Ok(path) = stroke.build() {
        w.paint_path(path, color);
    }
}

fn guides(w: &mut Window, plot: Bounds<Pixels>, p: &Palette) {
    if p.material == EffectiveMaterial::Contrast {
        return;
    }
    let color = if p.dark {
        rgb(0xff_ffff).alpha(0.08)
    } else {
        rgb(0x00_0000).alpha(0.085)
    };
    let thickness = px(1. / w.scale_factor());
    let width = w.pixel_snap(px(4.));
    let stride = w.pixel_snap(px(8.));
    for y in [plot.top(), plot.center().y] {
        let y = w.pixel_snap(y);
        let mut x = w.pixel_snap(plot.left());
        let right = w.pixel_snap(plot.right());
        while x < right {
            let dash = Bounds::new(point(x, y), size(width.min(right - x), thickness));
            w.paint_quad(fill(dash, color));
            x += stride;
        }
    }
}

fn chart(p: &'static Palette, color: Rgba, trend: Option<Trend>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), w, _| {
            let plot = bounds.inset(px(4.));
            if plot.size.width <= px(0.) || plot.size.height <= px(0.) {
                return;
            }
            guides(w, plot, p);
            let baseline = w.pixel_snap(plot.bottom());
            w.paint_quad(fill(
                Bounds::new(point(plot.left(), baseline), size(plot.size.width, px(1.))),
                p.divider,
            ));
            let Some(trend) = &trend else { return };
            for run in trend.runs() {
                trace(
                    w,
                    plot,
                    run,
                    color,
                    trend.peak > 0 && p.material != EffectiveMaterial::Contrast,
                );
            }
            if let Some(last) = trend.points.last() {
                let center = point(plot.right(), plot.bottom() - plot.size.height * last.y);
                for (radius, color) in [
                    (px(4.), p.base.blend(p.layer).blend(p.card)),
                    (px(3.), color),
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

pub(super) fn lane(ui: &Ui<'_, '_>, direction: Direction, small: bool) -> Div {
    let p = ui.colors;
    let (name, selector, color, alpha) = match direction {
        Direction::Download => ("↓ 下载", "download-plot", p.accent, 0.11),
        Direction::Upload => ("↑ 上传", "upload-plot", p.upload, 0.12),
    };
    let trend = direction.trend(&ui.model.metrics);
    let reading = trend
        .as_ref()
        .map_or_else(|| "—".into(), |t| rate(t.current));
    let (value, unit) = reading.split_once(' ').unwrap_or((&reading, ""));
    let peak = trend
        .as_ref()
        .map_or_else(|| "峰值 —".into(), |t| format!("峰值 {}", rate(t.peak)));
    row()
        .flex_1()
        .min_h_0()
        .gap(px(12.))
        .child(
            column()
                .w(px(if small { 108. } else { 120. }))
                .flex_none()
                .gap(px(2.))
                .child(number(name, 13.).font(semibold()).text_color(color).when(
                    p.material != EffectiveMaterial::Contrast,
                    |el| {
                        el.self_start()
                            .px(px(8.))
                            .rounded_full()
                            .bg(color.alpha(if p.dark { 0.15 } else { alpha }))
                    },
                ))
                .child(
                    row()
                        .items_baseline()
                        .gap(px(4.))
                        .child(
                            number(value.to_owned(), if small { 22. } else { 26. })
                                .font(semibold())
                                .flex_none(),
                        )
                        .child(
                            caption(unit)
                                .text_color(p.secondary)
                                .relative()
                                .bottom(px(2.)),
                        ),
                ),
        )
        .child(
            column()
                .flex_1()
                .min_w_0()
                .h_full()
                .py(px(if small { 5. } else { 10. }))
                .child(caption(&peak).text_color(p.secondary).self_end().mr(px(4.)))
                .child(
                    column()
                        .debug_selector(move || selector.into())
                        .flex_1()
                        .min_h_0()
                        .child(chart(p, color, trend)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_spikes_do_not_flatten_downloads_or_bridge_missing_seconds() {
        let mut data = Metrics::preview();
        data.rates.truncate(4);
        for (r, (second, down, up)) in data.rates.iter_mut().zip([
            (0, 0, 0),
            (1, 2_400, 960_000),
            (59, 600, 0),
            (60, 1_200, 65_500),
        ]) {
            r.elapsed = std::time::Duration::from_secs(second);
            r.down = down;
            r.up = up;
        }
        let download = Direction::Download.trend(&data).unwrap();
        let upload = Direction::Upload.trend(&data).unwrap();
        assert_eq!((download.current, download.peak), (1_200, 2_400));
        assert_eq!((upload.current, upload.peak), (65_500, 960_000));
        assert!((download.points[3].y - 0.5).abs() < 0.0001);
        for trend in [download, upload] {
            assert_eq!(trend.points[0], point(60., 0.));
            assert_eq!(trend.points[1], point(59., 1.));
            assert_eq!(trend.runs().map(<[_]>::len).collect::<Vec<_>>(), [2, 2]);
        }
        data.rates.truncate(1);
        let zero = Direction::Download.trend(&data).unwrap();
        assert_eq!(zero.peak, 0);
        assert_eq!(zero.points, [point(0., 0.)]);
        data.rates.clear();
        assert!(Direction::Download.trend(&data).is_none());
    }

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
            let values: Vec<_> = raw
                .iter()
                .map(|&v| point(0., normalized(v, peak)))
                .collect();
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
