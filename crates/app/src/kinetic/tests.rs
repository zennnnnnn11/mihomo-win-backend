use super::*;
use crate::{model::Key, theme::Palette};
use geometry::{Ink, Op, Point, draw};
use gpui::WindowAppearance::{Dark, Light};

const ALL: [Symbol; 10] = [
    Symbol::Rule,
    Symbol::Global,
    Symbol::Direct,
    Symbol::Stopped,
    Symbol::Offline,
    Symbol::Error,
    Symbol::Working,
    Symbol::Probing,
    Symbol::Syncing,
    Symbol::Retrying,
];

const LOOPS: [(Symbol, u64, u8); 4] = [
    (Symbol::Working, 1760, 4),
    (Symbol::Probing, 1840, 4),
    (Symbol::Syncing, 1760, 4),
    (Symbol::Retrying, 2640, 6),
];

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn step(mark: &mut Mark, at: Instant, symbol: Symbol) -> bool {
    let mut frame = Frame::at(at, false);
    mark.advance(symbol, &mut frame);
    assert_eq!(frame.active, mark.needs_frame());
    assert_eq!(mark.last, frame.active.then_some(at));
    frame.is_active()
}

fn near(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 0.000_001,
        "{actual} != {expected}"
    );
}

#[test]
fn all_directed_transitions_hold_the_departing_seam() {
    let start = Instant::now();
    let mut count = 0;
    for from in ALL {
        for to in ALL.into_iter().filter(|&s| s != from) {
            count += 1;
            let mut mark = Mark::still(from);
            let looping = LOOPS.iter().find(|&&(s, ..)| s == from);
            assert_eq!(step(&mut mark, start, from), looping.is_some());
            let request = start + ms(120);
            assert!(step(&mut mark, request, to));
            let (out, frozen) = if let Some(&(_, period, beats)) = looping {
                let beat = period / u64::from(beats);
                let seam = start + ms(beat);
                assert!(step(&mut mark, start + ms(beat - 1), to));
                assert_eq!(mark.phase, Phase::Loop);
                (seam, 1. / f32::from(beats))
            } else {
                (request, 0.)
            };
            for elapsed in [0, 80, 164] {
                assert!(step(&mut mark, out + ms(elapsed), to));
                assert!(matches!(mark.phase, Phase::Out(_)));
                let pose = mark.pose(0., 48.);
                near(pose.t, frozen);
                assert_eq!(pose.state, from);
                if elapsed == 80 {
                    assert!(pose.stretch < -0.06);
                }
            }
            for elapsed in [165, 199] {
                assert!(step(&mut mark, out + ms(elapsed), to));
                assert_eq!(mark.phase, Phase::Hub);
                near(mark.pose(0., 48.).openness, 0.);
            }
            for elapsed in [200, 280, 414] {
                assert!(step(&mut mark, out + ms(elapsed), to));
                assert_eq!(mark.phase, Phase::In);
                let pose = mark.pose(0., 48.);
                assert_eq!(pose.state, to);
                if elapsed == 200 {
                    near(pose.openness, 0.);
                }
                if elapsed == 280 {
                    assert!(pose.stretch > 0.06);
                }
            }
            let active = LOOPS.iter().any(|&(state, ..)| state == to);
            assert_eq!(step(&mut mark, out + ms(415), to), active);
            assert_eq!(mark.phase, Phase::Loop);
            assert_eq!(mark.pose(0., 48.), Pose::still(to));
            assert_eq!(step(&mut mark, out + ms(86_400_000), to), active);
        }
    }
    assert_eq!(count, 90);
}

#[test]
fn interruptions_keep_the_latest_target_without_restarting_phases() {
    let now = Instant::now();
    let mut mark = Mark::still(Symbol::Rule);
    step(&mut mark, now, Symbol::Working);
    step(&mut mark, now + ms(77), Symbol::Error);
    let before = mark.pose(0., 48.);
    step(&mut mark, now + ms(77), Symbol::Direct);
    assert_eq!(before, mark.pose(0., 48.));
    step(&mut mark, now + ms(177), Symbol::Probing);
    step(&mut mark, now + ms(247), Symbol::Probing);
    assert_eq!(mark.symbol, Symbol::Probing);
    assert_eq!(mark.phase, Phase::In);
    step(&mut mark, now + ms(250), Symbol::Syncing);
    step(&mut mark, now + ms(415), Symbol::Offline);
    assert_eq!(mark.phase, Phase::Out(0.));
    assert!(!step(&mut mark, now + ms(830), Symbol::Offline));
    assert_eq!(mark.symbol, Symbol::Offline);
}

#[test]
fn pulses_resume_from_idle_or_wait_for_the_next_loop_beat() {
    let now = Instant::now();
    for state in ALL {
        let mut mark = Mark::still(state);
        let looping = step(&mut mark, now, state);
        let start = if looping {
            let (beat, beats) = state.rhythm();
            let last = u64::from(beat) * u64::from(beats);
            step(&mut mark, now + ms(last - 120), state);
            mark.pulse();
            step(&mut mark, now + ms(last - 1), state);
            assert_eq!(mark.phase, Phase::Loop);
            now + ms(last)
        } else {
            mark.pulse();
            now + Duration::from_hours(24)
        };
        assert!(step(&mut mark, start, state));
        assert_eq!(mark.phase, Phase::Out(0.));
        assert!(step(&mut mark, start + ms(165), state));
        assert_eq!(mark.phase, Phase::Hub);
        assert_eq!(step(&mut mark, start + ms(415), state), looping);
        assert_eq!(mark.pose(0., 48.), Pose::still(state));
    }
}

#[test]
fn late_frames_keep_the_fractional_loop_phase() {
    let now = Instant::now();
    for (state, period, _) in LOOPS {
        let mut mark = Mark::still(Symbol::Rule);
        step(&mut mark, now, state);
        let at = now + ms(415 + period * 100_000 + period / 4);
        assert!(step(&mut mark, at, state));
        near(mark.pose(0., 48.).t, 0.25);
        let mut reduced = Frame::at(at, true);
        mark.advance(state, &mut reduced);
        assert!(!reduced.active);
        assert!(step(&mut mark, at + ms(5000), state));
        near(mark.pose(0., 48.).t, 0.);
    }
}

#[test]
fn placement_hover_is_local_and_reduced_motion_settles_immediately() {
    let mut model = AppModel::new(true, true);
    model.snapshot.state = State::Running;
    model.snapshot.settings.runtime.mode = RoutingMode::Rule;
    model.mark = Mark::still(Symbol::Rule);
    let hero = Key::Hover("hero", usize::MAX);
    let brand = Key::Hover("brand", usize::MAX);
    for (on, off) in [(hero, brand), (brand, hero)] {
        model.feedback(on, true, Instant::now());
        model.feedback(off, false, Instant::now());
        let mut frame = Frame::at(Instant::now() + ms(200), false);
        model.advance(&mut frame);
        assert!(!frame.active);
        near(model.mark.pose(model.value(on), 28.).hover, 1.);
        near(model.mark.pose(model.value(off), 48.).hover, 0.);
        near(model.mark.pose(model.value(on), 16.).hover, 0.);
    }
    let now = Instant::now();
    model.mark.pulse();
    step(&mut model.mark, now, Symbol::Direct);
    step(&mut model.mark, now + ms(81), Symbol::Direct);
    for state in ALL {
        let mut frame = Frame::at(now + ms(82), true);
        model.mark.advance(state, &mut frame);
        model.mark.pulse();
        assert!(!frame.active && !model.mark.needs_frame());
        assert!(model.mark.last.is_none());
        assert_eq!(model.mark.pose(1., 48.), Pose::still(state));
    }
}

fn layers(pose: Pose, palette: &Palette) -> Vec<(Vec<Op>, Ink)> {
    let mut paths = Vec::new();
    draw(pose, palette, |ops, ink| paths.push((ops.to_vec(), ink)));
    paths
}

fn check_bounds(pose: Pose, palette: &Palette) {
    draw(pose, palette, |ops, ink| {
        assert!(ink.opacity > 0. && ink.opacity <= 1.);
        assert!(ink.stroke >= 0.);
        let pad = ink.stroke * 0.5;
        let check = |Point(x, y): Point| {
            for coord in [x, y] {
                assert!(
                    (pad..=48. - pad).contains(&coord),
                    "{pose:?} coordinate {coord} padding {pad}"
                );
            }
        };
        let mut prev = Point::default();
        for &op in ops {
            match op {
                Op::Move(end) | Op::Line(end) => {
                    check(end);
                    prev = end;
                }
                Op::Quad(control, end) => {
                    check(control);
                    check(end);
                    prev = end;
                }
                Op::Cubic(first, second, end) => {
                    // Tangent handles can be outside the canvas. Test the curve itself.
                    for i in 1_u8..=16 {
                        let t = f32::from(i) / 16.;
                        let u = 1. - t;
                        let at = |start: f32, c1: f32, c2: f32, finish: f32| {
                            start * u * u * u
                                + 3. * c1 * t * u * u
                                + 3. * c2 * t * t * u
                                + finish * t * t * t
                        };
                        check(Point(
                            at(prev.0, first.0, second.0, end.0),
                            at(prev.1, first.1, second.1, end.1),
                        ));
                    }
                    prev = end;
                }
                Op::Close => {}
            }
        }
    });
}

#[test]
fn all_layers_are_periodic_finite_and_inside_the_view_box() {
    for state in ALL {
        for appearance in [Light, Dark] {
            let palette = Palette::for_appearance(appearance);
            let start = Pose::still(state);
            let paths = layers(start, palette);
            assert!(paths.len() >= 3);
            assert_eq!(paths, layers(Pose { t: 1., ..start }, palette));
            for hover in [0., 1.] {
                for i in 0_u8..240 {
                    check_bounds(
                        Pose {
                            hover,
                            t: f32::from(i) / 240.,
                            ..start
                        },
                        palette,
                    );
                }
            }
        }
    }
}

#[test]
fn foreground_and_drawer_priority() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        bridge::{Sniff, providers::Kind},
        diagnostics::{Lookup, Viewer},
    };
    let mut model = AppModel::new(true, true);
    model.snapshot.state = State::Running;
    model.snapshot.settings.runtime.mode = RoutingMode::Rule;
    let sniff = Action::Toggle(Setting::Sniffer(Sniff::Mapping));
    for (symbol, actions) in [
        (
            Symbol::Working,
            &[
                Action::Start,
                Action::Restart,
                Action::Reload,
                Action::Stop,
                Action::Collect,
                sniff,
                Action::Desk(Task::Activate(1)),
            ][..],
        ),
        (
            Symbol::Probing,
            &[
                Action::Maintain(Job::Health(0)),
                Action::Desk(Task::Single(0)),
                Action::Desk(Task::Test),
            ],
        ),
        (
            Symbol::Syncing,
            &[
                Action::Maintain(Job::Refresh(Kind::Rules, None)),
                Action::Maintain(Job::Refresh(Kind::Proxies, Some(1))),
                Action::Desk(Task::RefreshAll),
                Action::Desk(Task::Refresh(0)),
                Action::Desk(Task::Validate(0)),
                Action::Pipeline(crate::pipeline::Control::Save(
                    crate::pipeline::Layer::Global,
                )),
                Action::Pipeline(crate::pipeline::Control::Save(
                    crate::pipeline::Layer::Profile,
                )),
                Action::Save(Form::Mrs),
                Action::UpdateCore,
                Action::UpdateGeoIp,
                Action::UpdateGeoSite,
                Action::UpdateCountry,
                Action::UpdateAsn,
            ],
        ),
    ] {
        for &action in actions {
            model.pending = Some(action);
            assert_eq!(Symbol::for_model(&model), symbol, "{action:?}");
        }
    }
    model.snapshot.state = State::Stopped;
    model.pending = Some(sniff);
    assert_eq!(Symbol::for_model(&model), Symbol::Stopped);
    model.background = Background::RefreshDue;
    assert_eq!(Symbol::for_model(&model), Symbol::Syncing);
    model.pending = Some(Action::Start);
    assert_eq!(Symbol::for_model(&model), Symbol::Working);
    model.overlay = Overlay::Dns(Lookup {
        data: Load::Loading,
        ..Default::default()
    });
    assert_eq!(Symbol::for_model(&model), Symbol::Probing);
    for (source, data, expected) in [
        (Source::Effective, Load::Loading, Symbol::Syncing),
        (Source::Raw, Load::Loading, Symbol::Working),
        (Source::Effective, Load::Idle, Symbol::Working),
    ] {
        model.overlay = Overlay::Viewer(Viewer {
            name: Some("profile.yaml".parse()?),
            display: String::new(),
            source,
            data,
        });
        assert_eq!(Symbol::for_model(&model), expected);
    }
    Ok(())
}

#[test]
fn lifecycle_and_visible_asset_progress() {
    use mihomo_backend::{
        Capabilities,
        lifecycle::CoreFailure,
        update::{Asset, UpdateProgress, UpdateStage},
    };
    let mut model = AppModel::new(true, true);
    for (state, symbol) in [
        (State::Offline, Symbol::Offline),
        (State::Stopped, Symbol::Stopped),
        (State::Connecting, Symbol::Working),
        (State::Starting, Symbol::Working),
        (State::Stopping, Symbol::Working),
        (State::Reloading, Symbol::Working),
        (State::Retrying, Symbol::Retrying),
        (State::Failed(CoreFailure::CrashLoop), Symbol::Error),
    ] {
        model.snapshot.state = state;
        assert_eq!(Symbol::for_model(&model), symbol);
    }
    model.snapshot.state = State::Running;
    for (mode, symbol) in [
        (RoutingMode::Global, Symbol::Global),
        (RoutingMode::Direct, Symbol::Direct),
        (RoutingMode::Rule, Symbol::Rule),
    ] {
        model.snapshot.settings.runtime.mode = mode;
        assert_eq!(Symbol::for_model(&model), symbol);
    }
    model.snapshot.capabilities = Some(
        Capabilities {
            assets: vec![Asset::Core],
            allow_firewall: false,
            allow_uwp_loopback: false,
        }
        .into(),
    );
    model.snapshot.update = Some(UpdateProgress {
        asset: Asset::Core,
        stage: UpdateStage::Installing,
    });
    assert_eq!(Symbol::for_model(&model), Symbol::Rule);
    model.page = Page::Preferences;
    assert_eq!(Symbol::for_model(&model), Symbol::Syncing);
    model.snapshot.update = Some(UpdateProgress {
        asset: Asset::Core,
        stage: UpdateStage::Complete,
    });
    assert_eq!(Symbol::for_model(&model), Symbol::Rule);
}

#[test]
fn tones_follow_the_visible_pose_through_the_hub() {
    let now = Instant::now();
    for appearance in [Light, Dark] {
        let palette = Palette::for_appearance(appearance);
        for (state, color) in [
            (Symbol::Rule, palette.accent),
            (Symbol::Stopped, palette.secondary),
            (Symbol::Offline, palette.secondary),
            (Symbol::Error, palette.critical),
            (Symbol::Retrying, palette.caution),
        ] {
            let mark = Mark::still(state);
            assert_eq!(mark.tile(palette), color);
        }
        let mut mark = Mark::still(Symbol::Error);
        mark.advance(Symbol::Error, &mut Frame::at(now, true));
        mark.pulse();
        assert!(step(&mut mark, now, Symbol::Error));
        assert_eq!(mark.phase, Phase::Out(0.));
        step(&mut mark, now + ms(165), Symbol::Retrying);
        assert_eq!(mark.tile(palette), palette.accent);
        step(&mut mark, now + ms(415), Symbol::Retrying);
        assert_eq!(mark.tile(palette), palette.caution);
    }
}
