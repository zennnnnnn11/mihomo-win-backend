//! Pure vector construction in the mark's 48 × 48 view box.
use super::{
    Pose,
    Symbol::{
        self, Direct, Error, Global, Offline, Probing, Retrying, Rule, Stopped, Syncing, Working,
    },
    bump, smooth,
};
use crate::theme::Palette;
use gpui::{Rgba, rgb};
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Point(pub(super) f32, pub(super) f32);
use Point as P;
impl P {
    fn rot(self, a: f32) -> P {
        let (s, c) = a.sin_cos();
        P(self.0 * c - self.1 * s, self.0 * s + self.1 * c)
    }

    fn add(self, b: P) -> P {
        P(self.0 + b.0, self.1 + b.1)
    }

    fn scale(self, k: f32) -> P {
        P(self.0 * k, self.1 * k)
    }

    fn to(self, b: P, k: f32) -> P {
        self.scale(1. - k).add(b.scale(k))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Op {
    Move(P),
    Line(P),
    Quad(P, P),
    Cubic(P, P, P),
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ink {
    pub(super) color: Rgba,
    pub(super) opacity: f32,
    /// Zero means fill. Strokes use round caps and joins.
    pub(super) stroke: f32,
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn tint(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let channel = |x, y| mix(x * 255., y * 255., t).round() / 255.;
    Rgba {
        r: channel(a.r, b.r),
        g: channel(a.g, b.g),
        b: channel(a.b, b.b),
        a: 1.,
    }
}

fn cubic(start: f32, b: f32, c: f32, end: f32, t: f32) -> f32 {
    let r = 1. - t;
    start * r * r * r + 3. * b * t * r * r + 3. * c * t * t * r + end * t * t * t
}

fn flower(v: f32) -> P {
    let j = (v * 8.).round();
    let q = v * 8. - j;
    let t = 2. * q.abs();
    P(
        q.signum() * cubic(0., 0.22, 0.323, 0.282, t),
        -cubic(1., 1., 0.85, 0.681, t),
    )
    .rot(j * PI / 4.)
}

// Every part emits a bounded number of Bézier segments. No frame buffers or heap paths here.
struct Pen<'a, F: FnMut(&[Op], Ink)> {
    buffer: [Op; 100],
    len: usize,
    scale: P,
    angle: f32,
    offset: P,
    send: &'a mut F,
}

impl<F: FnMut(&[Op], Ink)> Pen<'_, F> {
    fn push(&mut self, op: Op) {
        let transform = |v: P| {
            P(v.0 * self.scale.0, v.1 * self.scale.1)
                .rot(self.angle)
                .add(self.offset)
        };
        self.buffer[self.len] = match op {
            Op::Move(a) => Op::Move(transform(a)),
            Op::Line(a) => Op::Line(transform(a)),
            Op::Quad(a, b) => Op::Quad(transform(a), transform(b)),
            Op::Cubic(a, b, c) => Op::Cubic(transform(a), transform(b), transform(c)),
            Op::Close => Op::Close,
        };
        self.len += 1;
    }

    fn finish(&mut self, color: Rgba, stroke: f32, opacity: f32) {
        if opacity >= 0.001 {
            (self.send)(
                &self.buffer[..self.len],
                Ink {
                    color,
                    opacity,
                    stroke,
                },
            );
        }
        self.len = 0;
    }

    fn arc(&mut self, center: P, r: P, start: f32, end: f32, theta: f32) {
        // Each arc spans at most one turn. Split into quarter-turns or less.
        let quarters = (end - start).abs() / (PI * 0.5) - 0.000_01;
        let n = (1_u8..4).find(|&i| f32::from(i) >= quarters).unwrap_or(4);
        let step = (end - start) / f32::from(n);
        let off = 4. / 3. * (step / 4.).tan();
        let pos = |a: f32| center.add(P(r.0 * a.cos(), r.1 * a.sin()).rot(theta));
        let control = |a: f32| P(-r.0 * a.sin() * off, r.1 * a.cos() * off).rot(theta);
        self.push(Op::Move(pos(start)));
        for i in 0..n {
            let a = start + step * f32::from(i);
            let b = a + step;
            self.push(Op::Cubic(
                pos(a).add(control(a)),
                pos(b).add(control(b).scale(-1.)),
                pos(b),
            ));
        }
    }

    fn body(&mut self, points: &[P; 96]) {
        self.push(Op::Move(points[0]));
        for j in 0..96 {
            let (prev, a, b, next) = (
                points[(j + 95) % 96],
                points[j],
                points[(j + 1) % 96],
                points[(j + 2) % 96],
            );
            let c1 = a.add(b.add(prev.scale(-1.)).scale(1. / 6.));
            let c2 = b.add(next.add(a.scale(-1.)).scale(-1. / 6.));
            self.push(Op::Cubic(c1, c2, b));
        }
        self.push(Op::Close);
    }
}

#[derive(Default)]
struct Face {
    radius: P,
    offset: P,
    gaze: P,
    spark: Option<(P, f32, f32)>,
    spacing: f32,
    width: f32,
    height: f32,
    orbit: f32,
    open: f32,
    wink: f32,
    petals: f32,
    square: f32,
    spin: f32,
    tilt: f32,
    sleep: f32,
    slant: f32,
}

impl Face {
    fn working(&mut self, t: f32, a: f32) -> P {
        let press = bump(t, 0., 0.24) + bump(t, 0.5, 0.74);
        let hop = bump(t, 0.12, 0.51) + bump(t, 0.62, 1.);
        self.offset.0 = -1.26 * a.cos();
        self.offset.1 = 1. + 2.75 * press - 2.65 * hop;
        self.petals = 0.75 + 0.2 * hop;
        self.spin = a / 4. - 0.14 * press;
        self.tilt = -0.08 * a.cos();
        self.gaze.0 = 2. * a.cos();
        self.gaze.1 = 1.6 * a.sin();
        self.width = 3.92;
        self.height = 8.3 * (1. - 0.88 * bump(t, 0.055, 0.181));
        self.spacing = 3.75;
        self.orbit = a - 0.687;
        self.spark = Some((
            P(18.35 * self.orbit.cos(), 17.7 * self.orbit.sin()),
            4.55 + 0.55 * a.sin(),
            a / 2.,
        ));
        P(
            15.6 + 1.45 * press - 0.75 * hop,
            15.6 - 2.1 * press + 1.24 * hop,
        )
    }

    fn at(state: Symbol, t: f32, a: f32) -> Self {
        let mut face = Self {
            spacing: 4.25,
            width: 4.45,
            height: 10.6,
            ..Self::default()
        };
        face.radius = match state {
            Rule => {
                face.petals = 1.;
                face.offset.0 = -2.45;
                face.offset.1 = 2.4;
                face.gaze.0 = 0.44;
                face.gaze.1 = -0.36;
                face.spark = Some((P(16., -16.), 6.85, 0.));
                P(19.5, 19.5)
            }
            Global => {
                face.gaze.0 = -0.4;
                face.gaze.1 = -2.9;
                face.width = 4.1;
                face.height = 9.45;
                face.spacing = 4.04;
                P(16.75, 16.75)
            }
            Direct => {
                face.square = 0.95;
                face.offset.0 = 5.;
                face.slant = 0.21;
                face.gaze.0 = 2.9;
                P(16.1, 15.9)
            }
            Stopped => {
                face.petals = 0.33;
                face.square = 0.56;
                face.offset.1 = 5.75;
                face.sleep = 1.;
                face.gaze.1 = 1.5;
                face.spacing = 5.8;
                P(19.55, 13.8)
            }
            Offline => {
                face.width = 4.2;
                face.height = 8.8;
                face.spacing = 4.4;
                P(16., 16.)
            }
            Error => {
                face.gaze.1 = 5.8;
                face.spacing = 5.65;
                P(19.8, 19.)
            }
            Working => face.working(t, a),
            Probing => {
                let sweep = -a.cos();
                face.open = 0.5 + 0.5 * (2. * a).cos();
                face.square = 0.75;
                face.offset.0 = 0.8 * sweep;
                face.gaze.0 = 2.98 * sweep;
                face.width = 3.25;
                face.height = 8.7 * (1. - 0.8 * bump(t, 0.67, 0.79));
                face.spacing = 3.4;
                face.tilt = 0.062 * sweep;
                P(
                    12.65 + 0.85 * a.sin().powi(2),
                    13.05 - 0.72 * a.sin().powi(2),
                )
            }
            Syncing => {
                face.square = 0.48 + 0.26 * (2. * a).cos();
                face.tilt = -0.13 * (2. * a).sin();
                face.gaze.0 = 1.1 * a.sin();
                face.gaze.1 = -0.9 * a.cos();
                face.width = 3.22;
                face.height = 7.66;
                face.spacing = 3.32;
                face.wink = bump(t, 0.322, 0.46);
                P(11.25, 11.25)
            }
            Retrying => {
                let wait = bump(t, 0.008, 0.32) + 0.35 * bump(t, 0.69, 0.94);
                face.square = 1.;
                face.tilt = PI * smooth((t - 0.34) / 0.31);
                if face.tilt > PI / 2. {
                    face.tilt -= PI;
                }
                face.height = 8.6 * (1. - 0.855 * bump(t, 0.31, 0.635));
                face.width = 3.45;
                face.spacing = 3.45;
                P(16. + wait, 17.3 - 2.3 * wait)
            }
        };

        face
    }
}

fn outline(state: Symbol, face: &Face, g: f32) -> [P; 96] {
    let mut points = [P::default(); 96];
    for (i, point) in (0_u8..).zip(&mut points) {
        let f = f32::from(i) / 96.;
        let angle = TAU * f;
        let (dx, dy) = (angle.sin(), -angle.cos());
        let sq = (dx.powi(4) + dy.powi(4)).sqrt().sqrt().recip();
        let mut p = P(dx, dy).scale(mix(1., sq, face.square));
        if face.petals > 0. {
            p = p.to(flower(f - face.spin / TAU).rot(face.spin), face.petals);
        }
        if state == Error {
            p = P(
                dx - 0.213 * (2. * angle).sin(),
                dy - 0.213 * (2. * angle).cos() + 0.213,
            );
        }
        if state == Retrying {
            p.0 *= 0.56 + 0.44 * smooth(p.1.abs());
        }
        let body = P(
            face.radius.0 * p.0 - face.radius.1 * p.1 * face.slant,
            face.radius.1 * p.1,
        )
        .rot(face.tilt)
        .add(face.offset);
        *point = P(dx * sq * 10.5, dy * sq * 6.35).to(body, g);
    }
    points
}

fn foreground<F: FnMut(&[Op], Ink)>(
    pen: &mut Pen<'_, F>,
    state: Symbol,
    face: &Face,
    g: f32,
    a: f32,
    paint: Rgba,
    eye: Rgba,
) {
    let origin = P::default();
    pen.body(&outline(state, face, g));
    pen.finish(paint, 0., if state == Offline { 1. - g } else { 1. });
    match state {
        Global => {
            pen.arc(
                P(0., g),
                P(21.9, 6.7).scale(g),
                PI / 2. - 0.791,
                PI / 2. + 0.791,
                -0.312,
            );
            pen.finish(eye, 2.72, g * g);
        }
        Offline => {
            let r = mix(8., 17.65, g);
            for start in [-0.736, PI - 0.736] {
                pen.arc(origin, P(r, r), start + 0.335, start + PI - 0.335, 0.);
            }
            pen.finish(paint, 5.3, g);
        }
        Probing => {
            for start in [0., PI] {
                pen.arc(
                    origin,
                    P(18.55 + 2.65 * face.open, 19.5).scale(g),
                    start - 0.686,
                    start + 0.686,
                    0.,
                );
                pen.finish(paint, 3.75, g * (0.61 + 0.39 * face.open));
            }
        }
        Syncing => {
            for start in [a + 0.06, a + PI + 0.06] {
                let end = start + 2.24;
                pen.arc(origin, P(19.38, 19.38).scale(g), start, end, 0.);
                pen.push(Op::Move(P(15.03, -4.44).scale(g).rot(end)));
                pen.push(Op::Line(P(19.38, 0.).scale(g).rot(end)));
                pen.push(Op::Line(P(20.95, -5.25).scale(g).rot(end)));
                pen.finish(paint, 3.49, g);
            }
        }
        Stopped => {
            pen.arc(
                P(10.65, -12.25).scale(g),
                P(3.38, 3.38).scale(g),
                0.,
                TAU,
                0.,
            );
            pen.push(Op::Close);
            pen.finish(paint, 2.65, g);
        }
        _ => {}
    }
}

fn eyes<F: FnMut(&[Op], Ink)>(
    pen: &mut Pen<'_, F>,
    state: Symbol,
    face: &Face,
    g: f32,
    lift: f32,
    eye: Rgba,
    gray: Rgba,
) {
    for side in [-1., 1.] {
        let act = g * (1. - face.sleep);
        let blink = if side > 0. { 1. - face.wink * 0.91 } else { 1. };
        let eye_pos = P(side * 3.4, 0.)
            .to(
                P(face.gaze.0 + side * face.spacing, face.gaze.1)
                    .rot(face.tilt)
                    .add(face.offset),
                g,
            )
            .add(P(0.68, -0.75).scale(lift));
        let wt = mix(1.85, (face.height * blink).min(face.width), act) + 0.65 * face.sleep * g;
        let half = 0.5 * (face.height * blink - face.width).max(0.) * act;
        let breadth = mix(1.4, 0., act)
            + 1.64 * face.sleep * g
            + (face.width - face.height * blink).max(0.) * 0.55 * act;
        let line = P(breadth, half).rot((face.tilt + face.slant) * g);
        let color = if state == Offline {
            tint(eye, gray, g)
        } else {
            eye
        };
        let z = if state == Error { 2.72 * g * side } else { 0. };
        let pivot = eye_pos.add(P(z, 0.));
        pen.push(Op::Move(pivot.add(line.scale(-1.))));
        if state == Error {
            pen.push(Op::Line(eye_pos.add(P(-z * 0.7, 0.))));
            pen.push(Op::Line(pivot.add(line)));
            pen.finish(color, mix(1.85, 3.35, g), 1.);
        } else {
            pen.push(Op::Quad(
                eye_pos.add(P(0., 2.85 * face.sleep * g)),
                pivot.add(line),
            ));
            pen.finish(color, wt, 1.);
        }
    }
}

pub(super) fn draw(frame: Pose, palette: &Palette, mut send: impl FnMut(&[Op], Ink)) {
    let state = frame.state;
    let (gray, eye, shine) = if palette.dark {
        (rgb(0xb7_b7b7), rgb(0x09_2433), rgb(0x99_e3ff))
    } else {
        (rgb(0x68_6868), rgb(0xff_ffff), rgb(0x10_82d5))
    };
    let tone = state.tone(palette, gray);
    let g = frame.openness.clamp(0., 1.);
    let paint = tint(palette.accent, tone, g);
    let beats = f32::from(state.rhythm().1);
    let q = frame.t.rem_euclid(1.) * beats;
    let t = (q.floor() + smooth(q.fract())) / beats.max(1.);
    let a = t * TAU;
    let face = Face::at(state, t, a);
    let lift = g * frame.hover.clamp(0., 1.);
    let zoom = 1. - 0.018 * lift;
    let mut pen = Pen {
        buffer: [Op::Close; 100],
        len: 0,
        scale: P(1. - 0.46 * frame.stretch, 1. + frame.stretch).scale(zoom),
        angle: -3.8 * lift * PI / 180.,
        offset: P(24., 24. - 0.42 * lift),
        send: &mut send,
    };
    let origin = P(0., 0.);
    match state {
        Global => {
            pen.arc(P(0., g), P(21.9, 6.7).scale(g), 0., TAU, -0.312);
            pen.push(Op::Close);
            pen.finish(paint, 3.62, g);
        }
        Direct => {
            for (dx, dy) in [(-20., -5.), (-15., 5.)] {
                pen.push(Op::Move(P(dx, dy).scale(g)));
                pen.push(Op::Line(P(0., dy * g)));
            }
            pen.finish(paint, 4.5, g);
        }
        Working => {
            pen.arc(
                origin,
                P(18.35, 17.7).scale(g),
                face.orbit - 1.522,
                face.orbit - 0.16,
                0.,
            );
            pen.finish(shine, 2.35, g);
        }
        _ => {}
    }

    foreground(&mut pen, state, &face, g, a, paint, eye);
    eyes(&mut pen, state, &face, g, lift, eye, gray);
    if let Some((center, r, b)) = face.spark.filter(|_| g > 0.01) {
        let center = if state == Rule {
            center.add(P(-0.5, 1.65).scale(lift))
        } else {
            center
        };
        for j in 0_u8..4 {
            let pt = |x, y| {
                P(x, y)
                    .scale(r * g * (1. + 0.035 * lift))
                    .rot(b + f32::from(j) * PI / 2. + 0.13 * frame.hover)
                    .add(center.scale(g))
            };
            if j == 0 {
                pen.push(Op::Move(pt(0., -1.)));
            }
            pen.push(Op::Cubic(pt(0.1, -1.), pt(0.114, -0.942), pt(0.15, -0.8)));
            pen.push(Op::Cubic(
                pt(0.267, -0.353),
                pt(0.353, -0.267),
                pt(0.8, -0.15),
            ));
            pen.push(Op::Cubic(pt(0.942, -0.114), pt(1., -0.1), pt(1., 0.)));
        }
        pen.push(Op::Close);
        pen.finish(shine, 0., 1.);
    }
}
