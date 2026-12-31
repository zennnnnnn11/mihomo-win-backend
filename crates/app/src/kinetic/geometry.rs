use super::Symbol;
use crate::theme::Palette;
use gpui::{Canvas, PathBuilder, canvas, point, prelude::*, px};
use std::{
    f32::consts::{PI, TAU},
    time::Duration,
};

// Logical coordinates in a 32-unit square. Zero-radius slots let the hub
// absorb any number of dots without changing identities during a transition.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Dot {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) radius: f32,
    pub(super) hole: f32,
    pub(super) alpha: f32,
}

impl Dot {
    const fn new(x: f32, y: f32, radius: f32) -> Self {
        Self {
            x,
            y,
            radius,
            hole: 0.,
            alpha: 1.,
        }
    }

    fn toward(self, other: Self, t: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Self {
            x: mix(self.x, other.x),
            y: mix(self.y, other.y),
            radius: mix(self.radius, other.radius),
            hole: mix(self.hole, other.hole),
            alpha: mix(self.alpha, other.alpha),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Pose(pub(super) [Dot; 4]);

impl Pose {
    const HIDDEN: Dot = Dot::new(0., 0., 0.);
    pub(super) const HUB: Self = Self([
        Dot::new(0., 0., 3.3),
        Self::HIDDEN,
        Self::HIDDEN,
        Self::HIDDEN,
    ]);

    pub(super) fn sample(symbol: Symbol, beat: f32) -> Self {
        use Dot as D;
        let mut dots = [Self::HIDDEN; 4];
        // The derivative vanishes at both ends of each beat.
        let t = beat - (beat * TAU).sin() / TAU;
        match symbol {
            Symbol::Rule => {
                dots[0] = D::new(-8., 0., 4.1);
                dots[1] = D::new(6.5, -7., 3.7);
                dots[2] = D::new(6.5, 7., 3.7);
            }
            Symbol::Global => dots[0] = D::new(0., 0., 7.),
            Symbol::Direct => {
                dots[0] = D::new(0., 0., 3.3);
                dots[1] = D::new(-10., 0., 3.3);
                dots[2] = D::new(10., 0., 3.3);
            }
            Symbol::Stopped => {
                dots[0] = D {
                    alpha: 0.46,
                    ..D::new(0., 0., 4.8)
                }
            }
            Symbol::Offline => {
                dots[0] = D {
                    alpha: 0.58,
                    hole: 4.2,
                    ..D::new(0., 0., 6.6)
                }
            }
            Symbol::Breath => {
                let depth = (1. - (t * PI).cos()) * 0.5;
                dots[0] = D::new(0., 0., 2.8 + 2.6 * depth);
                let offset = 11. - 2.5 * depth;
                dots[1] = D::new(-offset, 0., 3.5 - 1.7 * depth);
                dots[2] = D::new(offset, 0., 3.5 - 1.7 * depth);
            }
            Symbol::Sweep | Symbol::Orbit => {
                let orbit = symbol == Symbol::Orbit;
                let pitch = if orbit {
                    0.58 + 0.42 * (t * PI / 2.).sin()
                } else {
                    0.14
                };
                let (sin, cos) = pitch.sin_cos();
                for (dot, offset) in dots.iter_mut().zip([0., 1., 2.]) {
                    // Keep all three points legible at the reduced-motion seam.
                    let angle = (t + offset) * TAU / 3.;
                    let (y, x) = if orbit { angle } else { angle - PI / 6. }.sin_cos();
                    let scale = 1. / (1. - 0.32 * y * cos);
                    *dot = D {
                        alpha: 0.84 + 0.16 * y * cos,
                        ..D::new(x * 9.6 * scale, y * sin * 9.6 * scale, 3.1 * scale)
                    };
                }
            }
            Symbol::Star => {
                for (dot, (axis, sign)) in dots.iter_mut().zip([(0., 1.), (1., -1.), (2., 1.)]) {
                    let angle = axis * PI / 3.;
                    let distance = sign * (t * PI / 2. + angle + PI / 6.).sin();
                    *dot = D::new(
                        10. * distance * angle.cos(),
                        10. * distance * angle.sin(),
                        2. + 1.6 * distance.abs(),
                    );
                }
            }
            Symbol::Swap => {
                // Opposite corners exchange places, one diagonal per beat.
                for (dot, index) in dots.iter_mut().zip([0., 1., 2., 3.]) {
                    let phase = (t % 2. - index % 2.).clamp(0., 1.);
                    let angle = (index + 0.5) * PI / 2. + phase * PI;
                    let sign = if (t % 4.) >= 2. { -1. } else { 1. };
                    let radius = sign * (10. - 5. * (phase * PI).sin());
                    *dot = D::new(radius * angle.cos(), radius * angle.sin(), 2.85);
                }
            }
        }
        Self(dots)
    }

    pub(super) fn toward(self, next: Self, elapsed: Duration, duration: Duration) -> Self {
        let t = elapsed.as_secs_f32() / duration.as_secs_f32();
        let eased = t * t * (3. - 2. * t);
        Self(std::array::from_fn(|i| self.0[i].toward(next.0[i], eased)))
    }

    pub(super) fn ordered(mut self) -> [Dot; 4] {
        self.0.sort_by(|a, b| a.radius.total_cmp(&b.radius));
        self.0
    }

    pub(super) fn draw(self, size: f32, hover: f32, symbol: Symbol) -> Canvas<()> {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let p = Palette::for_window(window, cx);
                let color = match symbol {
                    Symbol::Stopped | Symbol::Offline => p.secondary,
                    _ => p.accent,
                };
                let center = bounds.center();
                let scale = size / 32.;
                let (sin, cos) = (0.1 * hover).sin_cos();
                let spread = scale * (1. + 0.14 * hover);
                for dot in self.ordered() {
                    let r = dot.radius * scale * (1. + 0.06 * hover);
                    if r < 0.08 {
                        continue;
                    }
                    let origin = center
                        + point(
                            px((dot.x * cos - dot.y * sin) * spread),
                            px((dot.x * sin + dot.y * cos) * spread),
                        );
                    let mut path = PathBuilder::fill();
                    // Opposite winding cuts the offline ring out of the actual backdrop.
                    for radius in [r, -dot.hole * scale] {
                        if radius.abs() < 0.08 {
                            continue;
                        }
                        let at =
                            |x: f32, y: f32| origin + point(px(x * radius), px(y * radius.abs()));
                        path.move_to(at(1., 0.));
                        for (x, y) in [(1., 0.), (0., 1.), (-1., 0.), (0., -1.)] {
                            const K: f32 = 0.552_284_8;
                            path.cubic_bezier_to(
                                at(-y, x),
                                at(x - y * K, y + x * K),
                                at(-y + x * K, x + y * K),
                            );
                        }
                        path.close();
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color.opacity(dot.alpha));
                    }
                }
            },
        )
        .size(px(size))
        .flex_none()
    }
}
