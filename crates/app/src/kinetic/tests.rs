use super::*;

const ACTIVE: [Symbol; 5] = [
    Symbol::Breath,
    Symbol::Sweep,
    Symbol::Orbit,
    Symbol::Star,
    Symbol::Swap,
];
const REST: [Symbol; 5] = [
    Symbol::Rule,
    Symbol::Global,
    Symbol::Direct,
    Symbol::Stopped,
    Symbol::Offline,
];

fn close(a: Pose, b: Pose) {
    for (a, b) in a.0.into_iter().zip(b.0) {
        assert!(
            (a.x - b.x).abs() < 0.002
                && (a.y - b.y).abs() < 0.002
                && (a.radius - b.radius).abs() < 0.002
                && (a.hole - b.hole).abs() < 0.002
                && (a.alpha - b.alpha).abs() < 0.002,
            "{a:?} vs {b:?}"
        );
    }
}

fn step(mark: &mut Mark, at: Instant, symbol: Symbol) -> bool {
    let mut frame = Frame::at(at, false);
    mark.advance(symbol, &mut frame);
    frame.is_active()
}

#[test]
fn all_rest_transitions_pass_through_one_hub_and_stop() {
    let now = Instant::now();
    for start in REST {
        for target in REST {
            let mut mark = Mark::still(start);
            if target == start {
                assert!(!step(&mut mark, now, start));
                mark.pulse();
            }
            assert!(step(&mut mark, now, target));
            close(mark.pose, start.sample(Duration::ZERO));
            assert!(step(&mut mark, now + OUT, target));
            close(mark.pose, Pose::HUB);
            assert!(step(&mut mark, now + OUT + HUB, target));
            close(mark.pose, Pose::HUB);
            assert!(!step(&mut mark, now + OUT + HUB + IN, target));
            close(mark.pose, target.sample(Duration::ZERO));
            assert!(!step(&mut mark, now + Duration::from_secs(3600), target));
        }
    }
}

#[test]
fn finish_at_next_seam_then_bloom_into_latest_request() {
    let now = Instant::now();
    for active in ACTIVE {
        let mut mark = Mark::still(active);
        assert!(step(&mut mark, now, active));
        assert!(step(&mut mark, now + BEAT / 3, Symbol::Global));
        assert!(matches!(mark.phase,Phase::Seam(end) if end==BEAT));
        close(mark.pose, active.sample(BEAT / 3));
        assert!(step(&mut mark, now + BEAT, Symbol::Rule));
        close(mark.pose, active.sample(BEAT));
        assert!(matches!(mark.phase, Phase::Out(_)));
        assert!(!step(
            &mut mark,
            now + BEAT + OUT + HUB + IN,
            Symbol::Direct
        ));
        close(mark.pose, Symbol::Direct.sample(Duration::ZERO));
    }
}

#[test]
fn loops_are_continuous_at_seams_and_draw_back_to_front() {
    for active in ACTIVE {
        for beat in 1..=12 {
            let at = BEAT * beat;
            for side in [
                at.saturating_sub(Duration::from_millis(1)),
                at + Duration::from_millis(1),
            ] {
                close(active.sample(side), active.sample(at));
            }
            let dots = active.sample(at + BEAT / 3).ordered();
            assert!(dots.windows(2).all(|p| p[0].radius <= p[1].radius));
            assert!(dots.iter().all(|d| d.x.hypot(d.y) + d.radius < 16.));
        }
        close(active.sample(BEAT * 12), active.sample(Duration::ZERO));
    }
}

#[test]
fn reduced_motion_cancels_even_an_active_loop_or_click() {
    let mut mark = Mark::default();
    let now = Instant::now();
    for target in ACTIVE.into_iter().chain(REST) {
        mark.pulse();
        let mut frame = Frame::at(now, true);
        mark.advance(target, &mut frame);
        assert!(!frame.is_active());
        assert!(matches!(mark.phase, Phase::Hold));
        close(mark.pose, target.sample(Duration::ZERO));
    }
}

#[test]
fn telemetry_is_quiet_and_only_live_work_changes_the_mark() {
    use crate::bridge::{
        Sniff,
        providers::{Job, Kind},
    };
    let mut model = AppModel::new(true, true);
    model.snapshot.state = State::Running;
    model.snapshot.settings.runtime.mode = RoutingMode::Rule;
    assert_eq!(Symbol::for_model(&model), Symbol::Rule);
    for (action, symbol) in [
        (Action::Start, Symbol::Breath),
        (Action::Collect, Symbol::Breath),
        (
            Action::Toggle(crate::model::Setting::Sniffer(Sniff::Mapping)),
            Symbol::Breath,
        ),
        (Action::Maintain(Job::Health(0)), Symbol::Sweep),
        (
            Action::Maintain(Job::Refresh(Kind::Rules, None)),
            Symbol::Orbit,
        ),
        (
            Action::Maintain(Job::Refresh(Kind::Proxies, Some(1))),
            Symbol::Orbit,
        ),
        (Action::Desk(Task::Single(2)), Symbol::Sweep),
        (Action::Desk(Task::Test), Symbol::Sweep),
        (Action::Desk(Task::RefreshAll), Symbol::Orbit),
        (Action::Desk(Task::Validate(1)), Symbol::Swap),
    ] {
        model.pending = Some(action);
        assert_eq!(Symbol::for_model(&model), symbol);
    }
    model.pending = None;
    model.overlay = Overlay::Dns(crate::diagnostics::Lookup {
        data: Load::Loading,
        ..Default::default()
    });
    assert_eq!(Symbol::for_model(&model), Symbol::Star);
    model.reset_overlay();
    assert_eq!(Symbol::for_model(&model), Symbol::Rule);
    model.background = Background::RefreshDue;
    assert_eq!(Symbol::for_model(&model), Symbol::Orbit);
    model.background = Background::Idle;
    model.snapshot.state = State::Stopped;
    assert_eq!(Symbol::for_model(&model), Symbol::Stopped);
}
#[test]
fn entering_a_loop_preserves_phase_across_dropped_frames() {
    let now = Instant::now();
    for symbol in ACTIVE {
        let mut mark = Mark::still(Symbol::Rule);
        assert!(step(&mut mark, now, symbol));
        let launch = now + OUT + HUB + IN;
        assert!(step(&mut mark, launch + BEAT * 5 + BEAT / 3, symbol));
        close(mark.pose, symbol.sample(BEAT * 5 + BEAT / 3));
        let mut frame = Frame::at(launch + BEAT * 6, true);
        mark.advance(Symbol::Stopped, &mut frame);
        assert!(!frame.is_active());
        close(mark.pose, Symbol::Stopped.sample(Duration::ZERO));
    }
}
