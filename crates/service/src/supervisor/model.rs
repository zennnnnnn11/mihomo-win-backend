//! Exhaustive at the actor boundary. A single input and its entire sequence
//! of effect outcomes form one labelled edge. No other input can interleave.
use super::{
    Error, Failure,
    machine::{
        AfterStop, Change, Child, Installation, Launch, Machine, Phase, Reply, Request, Running,
        Started, Step,
    },
    watchdog::{Budget, BudgetRegion, RecoveryOutcome, Region},
};
use mihomo_contract::config::{ConfigName, RoutingMode};
use mihomo_platform::monitor::Event;
use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    mem::{Discriminant, discriminant},
    time::Duration,
};
use tokio::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Snapshot {
    profile: char,
    mode: Discriminant<RoutingMode>,
}

impl Snapshot {
    fn inbox(name: &ConfigName) -> Self {
        Self {
            profile: name.as_str().chars().next().unwrap(),
            mode: discriminant(&RoutingMode::Rule),
        }
    }
}

impl Child for Snapshot {
    type Saved = Self;

    fn saved(&self) -> Self {
        *self
    }
}

type Core = Machine<Snapshot>;
type Edge = (Core, Reply);

// Visited-set keys discard absolute time, PID and the concrete YAML bytes.
// Only the production machine (including its real timers) goes in the queue.
#[derive(Debug, Eq, Hash, PartialEq)]
enum Key {
    Stopped,
    Failed(Discriminant<Failure>),
    Retained(Snapshot),
    Backoff(Snapshot, u32, BudgetRegion),
    Running(Snapshot, u32, Region),
}

fn key(core: &Core, now: Instant) -> (bool, Key) {
    let phase = match &core.phase {
        Phase::Stopped => Key::Stopped,
        Phase::Failed(reason) => Key::Failed(discriminant(reason)),
        Phase::Retained(child) => Key::Retained(*child),
        Phase::Backoff(saved, retry) => Key::Backoff(
            *saved,
            retry.attempt.number().get(),
            retry.budget.region(now),
        ),
        Phase::Running(active) => {
            let attempt = active.watch.attempt().map_or(0, |a| a.number().get());
            Key::Running(active.child, attempt, active.watch.region(now))
        }
    };
    (core.suspended(), phase)
}

fn child(core: &Core) -> Option<Snapshot> {
    match &core.phase {
        Phase::Running(active) => Some(active.child),
        Phase::Retained(child) => Some(*child),
        Phase::Stopped | Phase::Failed(_) | Phase::Backoff(..) => None,
    }
}

const PREFLIGHT: [Failure; 4] = [
    Failure::InvalidConfig,
    Failure::IntegrityCheck,
    Failure::Spawn,
    Failure::StopTimeout,
];

fn launches(snapshot: Snapshot) -> impl Iterator<Item = Started<Snapshot>> {
    let unready = Started::checked(snapshot, false).err().unwrap();
    let ready = Started::checked(snapshot, true).unwrap();
    let drained = Started::drained(unready, true);
    let timeout = Started::drained(unready, false);
    assert!(matches!(ready, Started::Ready(_)));
    assert!(matches!(drained, Started::Failed(Failure::HealthCheck)));
    assert!(matches!(timeout, Started::Retained(_)));
    PREFLIGHT
        .map(Started::Failed)
        .into_iter()
        .chain([ready, drained, timeout])
}

fn terminal(step: Step<Snapshot>) -> Edge {
    match step {
        Step::Done(core, reply) | Step::Publish(core, reply) => (core, reply),
        Step::Launch(_)
        | Step::Reload(..)
        | Step::Stop(..)
        | Step::Validate(..)
        | Step::CheckExit(_)
        | Step::Recover(_)
        | Step::Probe(_)
        | Step::Retry(..) => panic!("expected terminal step"),
    }
}

// The independent child token follows successful physical launches and drains.
// In particular, an exit notification alone does not release the job.
fn explore(step: Step<Snapshot>, held: Option<Snapshot>, now: Instant, edges: &mut Vec<Edge>) {
    match step {
        Step::Done(core, reply) | Step::Publish(core, reply) => {
            assert_eq!(child(&core), held);
            edges.push((core, reply));
        }
        Step::Validate(_, core) => {
            assert_eq!(child(&core), held);
            for result in PREFLIGHT.map(Err).into_iter().chain([Ok(())]) {
                let edge = terminal(core.clone().validated(result));
                assert_eq!(edge.0.phase, core.phase);
                assert_eq!(edge.1, result.map_err(super::rpc_error));
                edges.push(edge);
            }
        }
        Step::Stop(live, next) => {
            assert_eq!(held, Some(live));
            let timeout = terminal(next.clone().stopped(live, false));
            assert_eq!(timeout.0.phase, Phase::Retained(live));
            assert_eq!(timeout.1, Err(Error::Timeout));
            edges.push(timeout);
            explore(next.stopped(live, true), None, now, edges);
        }
        Step::Launch(launch) => {
            assert!(held.is_none());
            let snapshot = match &launch {
                Launch::Start(name) => Snapshot::inbox(name),
                Launch::Restart(plan) | Launch::Restore(plan) => plan.saved,
            };
            for outcome in launches(snapshot) {
                let retained = matches!(outcome, Started::Retained(_));
                let live = (!matches!(outcome, Started::Failed(_))).then_some(snapshot);
                let next = launch.clone().started(outcome, now);
                if retained {
                    let timeout = terminal(next);
                    assert_eq!(timeout.0.phase, Phase::Retained(snapshot));
                    assert_eq!(timeout.1, Err(Error::Timeout));
                    edges.push(timeout);
                } else {
                    explore(next, live, now, edges);
                }
            }
        }
        Step::Retry(plan, reply) => {
            assert!(held.is_none());
            let budget = plan.budget;
            let used = plan.attempt.map_or(0, |a| a.number().get());
            let saved = plan.saved;
            let core = plan.retry(now, 0);
            check_retry(&core, saved, used);
            if let Phase::Backoff(_, retry) = &core.phase {
                assert_eq!(retry.budget, budget);
            }
            edges.push((core, reply));
        }
        Step::Reload(active, change) => {
            assert_eq!(held, Some(active.child));
            reloads(&active, &change, now, edges);
        }
        Step::CheckExit(active) => {
            assert_eq!(held, Some(active.child));
            for exited in [false, true] {
                let next = active.clone().checked_exit(exited, now);
                if !exited {
                    check_reconstruction(&next, active.watch.budget, now);
                }
                explore(next, held, now, edges);
            }
        }
        Step::Recover(active) => {
            assert_eq!(held, Some(active.child));
            recoveries(&active, now, edges);
        }
        Step::Probe(active) => {
            assert_eq!(held, Some(active.child));
            for (elapsed, healthy) in [(0, false), (0, true), (60, true)] {
                if elapsed > 0 && !active.watch.region(now).healthy {
                    continue;
                }
                let next = active
                    .clone()
                    .probed(now + Duration::from_secs(elapsed), healthy);
                explore(next, held, now, edges);
            }
        }
    }
}

// Rank only self-scheduled inspections and supervised launch retries.
// An uninterrupted adversarial stream of Reload/Restart verdicts must
// strictly decrease this rank, including across rollback and failed launches.
fn remaining(core: &Core) -> u32 {
    match &core.phase {
        Phase::Running(active) => active.watch.remaining(),
        Phase::Backoff(_, retry) => 7 - retry.attempt.number().get(),
        Phase::Stopped | Phase::Failed(_) | Phase::Retained(_) => 0,
    }
}

fn check_reconstruction(step: &Step<Snapshot>, previous: Budget, now: Instant) {
    assert!(matches!(
        step,
        Step::Stop(_, AfterStop::Restart(_) | AfterStop::Restore(_))
    ));
    if let Step::Stop(_, AfterStop::Restart(plan) | AfterStop::Restore(plan)) = step {
        plan.budget.check_charge(previous, now);
    }
}

fn recoveries(active: &Running<Snapshot>, now: Instant, edges: &mut Vec<Edge>) {
    let rank = active.watch.remaining();
    for outcome in [
        RecoveryOutcome::Healthy,
        RecoveryOutcome::Suppressed,
        RecoveryOutcome::WaitOffline,
        RecoveryOutcome::Reload,
        RecoveryOutcome::Restart { fast_track: false },
        RecoveryOutcome::Restart { fast_track: true },
    ] {
        let start = edges.len();
        let next = active.clone().recovered(now, outcome);
        let region = active.watch.region(now);
        if active.watch.budget.blocked(now) || region.post_restart() {
            assert!(matches!(next, Step::Done(..)));
        }
        if matches!(outcome, RecoveryOutcome::Restart { fast_track: false }) && !region.confirming()
        {
            assert!(matches!(next, Step::Done(..)));
        }
        if outcome == RecoveryOutcome::Reload && region.reloaded() {
            assert!(matches!(next, Step::Done(..)));
        }
        if matches!(next, Step::Stop(..)) {
            check_reconstruction(&next, active.watch.budget, now);
        }
        explore(next, Some(active.child), now, edges);
        for (end, _) in &edges[start..] {
            match outcome {
                RecoveryOutcome::Reload | RecoveryOutcome::Restart { .. } => {
                    assert!(remaining(end) < rank);
                    if let Phase::Running(after) = &end.phase
                        && after.watch.region(now).post_restart()
                    {
                        assert!(after.watch.budget.blocked(now));
                    }
                }
                RecoveryOutcome::Healthy | RecoveryOutcome::Suppressed => {
                    assert_eq!(remaining(end), 0);
                    assert_eq!(end.running(), Some(&active.child));
                }
                RecoveryOutcome::WaitOffline => {
                    assert_eq!(end.running(), Some(&active.child));
                }
            }
        }
    }
}

fn reloads(
    active: &Running<Snapshot>,
    change: &Change<Snapshot>,
    now: Instant,
    edges: &mut Vec<Edge>,
) {
    let held = Some(active.child);
    let mut applied = active.clone();
    applied.child = match change {
        Change::Reload(name) => Snapshot::inbox(name),
        Change::Route(saved, mode) => {
            assert_eq!(*saved, active.child);
            Snapshot {
                mode: discriminant(mode),
                ..*saved
            }
        }
        Change::Recover(saved) => {
            assert_eq!(*saved, active.child);
            *saved
        }
    };
    let confirmed = applied.child;
    explore(
        applied.reloaded(change, Ok(()), now),
        Some(confirmed),
        now,
        edges,
    );
    for reason in PREFLIGHT.into_iter().chain([Failure::HealthCheck]) {
        let next = active.clone().reloaded(change, Err(reason), now);
        if matches!(change, Change::Recover(_)) && reason == Failure::HealthCheck {
            check_reconstruction(&next, active.watch.budget, now);
        }
        let first = edges.len();
        explore(next, held, now, edges);
        for (end, reply) in &edges[first..] {
            if let Phase::Running(running) = &end.phase {
                assert_eq!(running.child, active.child);
                if reason == Failure::HealthCheck {
                    assert_eq!(*reply, Err(Error::CoreFailure));
                }
            }
        }
    }
}

fn check_retry(core: &Core, saved: Snapshot, used: u32) {
    assert!(used <= 5);
    if used == 5 {
        assert_eq!(core.phase, Phase::Failed(Failure::CrashLoop));
    } else {
        let Phase::Backoff(candidate, retry) = &core.phase else {
            panic!("missing retry")
        };
        assert_eq!(*candidate, saved);
        assert_eq!(retry.attempt.number().get(), used + 1);
    }
}

// Enumerate the hook traces of StagedUpdate::install. File replacement, pin
// and backup errors with identical hook traces have the same supervisor edge.
fn installs(core: Core, exited: bool, now: Instant, edges: &mut Vec<Edge>) {
    let eligible = core.running().is_some() && !core.suspended() && !exited;
    let expected = child(&core);
    let mut install = match core.update_ready(exited) {
        super::machine::UpdateAdmission::Ready(install) => install,
        super::machine::UpdateAdmission::Deferred(core) => {
            assert!(!eligible);
            edges.push((core, Err(Error::InvalidState)));
            return;
        }
    };
    assert!(eligible);
    let live = expected.unwrap();
    assert_eq!(install.child(), Some(&live));
    assert!(install.start().is_none());
    let mut failed = install.clone();
    assert_eq!(failed.stopped(false), Err(Error::Timeout));
    let timeout = terminal(failed.finish());
    assert_eq!(timeout.0.phase, Phase::Retained(live));
    edges.push(timeout);
    install.stopped(true).unwrap();
    install_launch(&install, live, now, true, edges);
}

fn install_launch(
    install: &Installation<Snapshot>,
    saved: Snapshot,
    now: Instant,
    replacement: bool,
    edges: &mut Vec<Edge>,
) {
    assert!(install.child().is_none());
    let plan = install.start().unwrap();
    assert_eq!(plan.saved, saved);
    assert_eq!(plan.budget, Budget::default());
    for outcome in launches(saved) {
        let (mut next, result) = Installation::started(plan.clone(), outcome, now);
        // A failed swap goes directly to the original image. Its launch can
        // be the last hook even when it leaves an unready child behind.
        let edge = terminal(next.clone().finish());
        match (result, next.child()) {
            (Ok(()), _) => assert_eq!(edge.0.running(), Some(&saved)),
            (Err(_), Some(child)) => {
                assert!(next.start().is_none());
                assert_eq!(edge.0.phase, Phase::Retained(*child));
            }
            (Err(_), None) => assert_eq!(edge.0.phase, Phase::Failed(Failure::HealthCheck)),
        }
        edges.push(edge);
        if replacement && result.is_err() {
            // A second stop is required before rollback with a retained child.
            if next.child().is_some() {
                let mut failed = next.clone();
                assert_eq!(failed.stopped(false), Err(Error::Timeout));
                let timeout = terminal(failed.finish());
                assert_eq!(timeout.0.phase, Phase::Retained(saved));
                edges.push(timeout);
                next.stopped(true).unwrap();
            }
            let failed = terminal(next.clone().finish());
            assert_eq!(failed.0.phase, Phase::Failed(Failure::HealthCheck));
            edges.push(failed);
            install_launch(&next, saved, now, false, edges);
        }
    }
}

fn requests() -> Vec<Request> {
    let mut result = vec![Request::Stop, Request::Restart];
    for name in ["a.yaml", "b.yaml"] {
        let name: ConfigName = name.parse().unwrap();
        result.extend([
            Request::Start(name.clone()),
            Request::Reload(name.clone()),
            Request::Validate(name),
        ]);
    }
    result.extend(
        [RoutingMode::Rule, RoutingMode::Global, RoutingMode::Direct].map(Request::SetRoutingMode),
    );
    result
}

fn check_request(core: &Core, request: &Request, edges: &[Edge]) {
    assert!(!edges.is_empty());
    if !core.suspended()
        && matches!(
            (request, &core.phase),
            (Request::Restart, Phase::Running(_) | Phase::Backoff(..))
                | (Request::Reload(_), Phase::Running(_))
        )
    {
        assert!(
            edges
                .iter()
                .any(|(end, reply)| reply.is_ok() && end.running().is_some())
        );
    }
    if matches!(
        request,
        Request::Start(_) | Request::Restart | Request::Reload(_)
    ) {
        for (end, result) in edges {
            if result.is_ok()
                && let Phase::Running(active) = &end.phase
            {
                assert_eq!(active.watch.budget, Budget::default());
                assert_eq!(active.watch.remaining(), 0);
            }
        }
    }
    if *request == Request::Stop {
        // A direct witness from every vertex is stronger than graph reachability.
        assert!(
            edges
                .iter()
                .any(|(end, reply)| reply.is_ok() && end.phase == Phase::Stopped)
        );
        assert!(
            edges
                .iter()
                .all(|(end, _)| matches!(end.phase, Phase::Stopped | Phase::Retained(_)))
        );
    } else if core.suspended() {
        assert!(
            edges
                .iter()
                .all(|(end, result)| end.phase == core.phase && *result == Err(Error::Busy))
        );
    } else if matches!(core.phase, Phase::Retained(_)) && !matches!(request, Request::Validate(_)) {
        assert!(edges.iter().all(|(end, result)| end.phase == core.phase && *result == Err(Error::InvalidState)));
    } else if let Request::Start(name) = request {
        if child(core).is_some() {
            assert!(
                edges
                    .iter()
                    .all(|(end, reply)| end.phase == core.phase
                        && *reply == Err(Error::InvalidState))
            );
        } else {
            let target = Snapshot::inbox(name);
            assert!(
                edges
                    .iter()
                    .any(|(end, reply)| reply.is_ok() && end.running() == Some(&target))
            );
            for (end, result) in edges {
                match end.phase {
                    Phase::Running(ref active) => {
                        assert!(result.is_ok());
                        assert_eq!(active.child, target);
                        assert!(active.watch.attempt().is_none());
                    }
                    Phase::Retained(live) => assert_eq!(live, target),
                    Phase::Failed(_) => assert!(result.is_err()),
                    Phase::Backoff(..) | Phase::Stopped => panic!("start retained a retry"),
                }
            }
        }
    }
}

fn ticks(core: &Core, now: Instant, edges: &mut Vec<Edge>) {
    let held = child(core);
    let mut tick = |machine: Core, at: Instant, exited: bool| {
        let first = edges.len();
        explore(machine.tick(at, exited), held, now, edges);
        check_tick(core, exited, &edges[first..]);
        if !core.suspended() && matches!(core.phase, Phase::Backoff(..)) {
            assert!(
                edges[first..]
                    .iter()
                    .all(|(end, _)| remaining(end) < remaining(core))
            );
        }
    };
    let later = now + Duration::from_secs(60);
    // Supplying a late tick represents expiry of any jittered retry or burst.
    // Outcomes use the common origin again, since only relative deadlines matter.
    match &core.phase {
        Phase::Running(active) if !core.suspended() => {
            tick(core.clone(), later, true);
            let burst = active.watch.region(now).due;
            if burst.is_some() {
                tick(core.clone(), later, false);
            }
            if burst != Some(true) && active.watch.attempt().is_some() {
                let mut due = core.clone();
                if let Phase::Running(active) = &mut due.phase {
                    active.watch.probe_now(now);
                }
                tick(due, now, false);
            }
        }
        Phase::Backoff(..) | Phase::Running(_) => tick(core.clone(), later, false),
        Phase::Stopped | Phase::Failed(_) | Phase::Retained(_) => {}
    }
    // Include quiescent ticks before the deadline, except for a burst
    // whose deadline has already been advanced by the platform.
    if !matches!(&core.phase, Phase::Running(active) if active.watch.inspection_due(now)) {
        let idle = terminal(core.clone().tick(now, false));
        assert_eq!(idle.0.phase, core.phase);
        edges.push(idle);
    }
}

fn check_tick(core: &Core, exited: bool, edges: &[Edge]) {
    if core.suspended()
        || matches!(
            core.phase,
            Phase::Stopped | Phase::Failed(_) | Phase::Retained(_)
        )
    {
        assert!(edges.iter().all(|(end, _)| end.phase == core.phase));
        return;
    }
    let (saved, used) = match &core.phase {
        Phase::Running(active) => (
            active.child,
            active.watch.attempt().map_or(0, |n| n.number().get()),
        ),
        Phase::Backoff(saved, retry) => (*saved, retry.attempt.number().get()),
        Phase::Stopped | Phase::Failed(_) | Phase::Retained(_) => unreachable!(),
    };
    for (end, _) in edges {
        match &end.phase {
            Phase::Running(active) => {
                assert!(!exited);
                assert_eq!(active.child, saved);
                if let Phase::Backoff(_, retry) = &core.phase {
                    assert_eq!(active.watch.budget, retry.budget);
                    assert_eq!(active.watch.attempt().unwrap().number().get(), used);
                }
            }
            Phase::Retained(child) => assert_eq!(*child, saved),
            Phase::Backoff(..) | Phase::Failed(_) => check_retry(end, saved, used),
            Phase::Stopped => panic!("automatic recovery lost its candidate"),
        }
    }
}

// Only explicit Stop edges enter this reverse graph. Both suspended and
// awake Stopped states are roots. A failed drain may instead lead to Retained.
#[derive(Default)]
struct Graph {
    ids: HashMap<(bool, Key), usize>,
    queue: VecDeque<(usize, Core)>,
    parents: Vec<Vec<usize>>,
    stopped: VecDeque<usize>,
    transitions: usize,
}

impl Graph {
    fn visit(&mut self, core: Core, now: Instant) -> usize {
        let next = self.ids.len();
        let entry = self.ids.entry(key(&core, now));
        match entry {
            Entry::Occupied(slot) => *slot.get(),
            Entry::Vacant(slot) => {
                let id = *slot.insert(next);
                if matches!(core.phase, Phase::Stopped) {
                    self.stopped.push_back(id);
                }
                self.parents.push(Vec::new());
                self.queue.push_back((id, core));
                id
            }
        }
    }

    fn prove_stop(mut self) {
        let mut reached = vec![false; self.ids.len()];
        while let Some(id) = self.stopped.pop_front() {
            if !reached[id] {
                reached[id] = true;
                self.stopped.extend(self.parents[id].iter().copied());
            }
        }
        assert!(reached.into_iter().all(|reached| reached));
        println!(
            "{} reachable states, {} transitions",
            self.ids.len(),
            self.transitions
        );
    }
}

fn signals(core: &Core, now: Instant, edges: &mut Vec<Edge>) {
    for event in [
        Event::Suspended,
        Event::Resumed,
        Event::NetworkChanged,
        Event::RecoveryDue,
    ] {
        let mut next = core.clone();
        next.signal(event, now);
        assert_eq!(child(&next), child(core));
        if let (Phase::Running(from), Phase::Running(to)) = (&core.phase, &next.phase) {
            assert_eq!(from.watch.budget, to.watch.budget);
            if event == Event::Suspended {
                assert_eq!(to.watch.remaining(), 0);
            }
        }
        if event == Event::Resumed {
            assert!(!next.suspended());
        }
        if event == Event::Suspended {
            assert!(next.suspended());
            let frozen = next.clone().tick(now + Duration::from_mins(15), true);
            assert!(matches!(frozen, Step::Done(..)));
            assert_eq!(terminal(frozen).0.phase, next.phase);
        }
        edges.push((next, Ok(())));
    }
    // Clock passage can unblock an episode or age the most recent launch
    // out of the window, even in backoff or while suspended.
    let mut later = core.clone();
    let changed = match &mut later.phase {
        Phase::Running(active) => active.watch.budget.advance(now),
        Phase::Backoff(_, retry) => retry.budget.advance(now),
        Phase::Stopped | Phase::Failed(_) | Phase::Retained(_) => false,
    };
    if changed {
        assert_eq!(child(&later), child(core));
        edges.push((later, Ok(())));
    }
}

#[test]
fn reachable_graph() {
    let now = Instant::now() + Duration::from_mins(20);
    let mut graph = Graph::default();
    graph.visit(Core::awake(Phase::Stopped), now);
    let requests = requests();
    let mut edges = Vec::new();
    while let Some((id, core)) = graph.queue.pop_front() {
        let held = child(&core);
        for request in &requests {
            let step = core.clone().request(request.clone(), false);
            if let Request::Start(name) = request
                && held.is_none()
                && !core.suspended()
            {
                assert!(matches!(&step, Step::Launch(Launch::Start(target)) if target == name));
            }
            explore(step, held, now, &mut edges);
            check_request(&core, request, &edges);
            if core.running().is_some()
                && matches!(request, Request::Reload(_) | Request::SetRoutingMode(_))
            {
                let step = core.clone().request(request.clone(), true);
                let edge = terminal(step);
                assert_eq!(edge.0.phase, core.phase);
                assert!(edge.1.is_err());
                edges.push(edge);
            }
            graph.transitions += edges.len();
            for (end, _) in edges.drain(..) {
                let target = graph.visit(end, now);
                if *request == Request::Stop {
                    graph.parents[target].push(id);
                }
            }
        }
        signals(&core, now, &mut edges);
        ticks(&core, now, &mut edges);
        installs(core.clone(), false, now, &mut edges);
        if core.running().is_some() {
            installs(core, true, now, &mut edges);
        }
        graph.transitions += edges.len();
        for (end, _) in edges.drain(..) {
            graph.visit(end, now);
        }
    }
    graph.prove_stop();
}

#[test]
fn suspend_freezes_remaining_retry_and_stop_cancels_it() {
    use super::machine::Plan;
    let now = Instant::now();
    let saved = Snapshot::inbox(&"a.yaml".parse().unwrap());
    let mut core: Core = Plan {
        saved,
        attempt: None,
        budget: Budget::default(),
    }
    .retry(now, 0);
    let Phase::Backoff(_, retry) = core.phase else {
        panic!("missing retry")
    };
    core.signal(Event::Suspended, now + Duration::from_millis(400));
    let pause = Duration::from_secs(100);
    core.signal(Event::Suspended, now + pause);
    assert!(matches!(
        core.clone().tick(now + pause, false),
        Step::Done(..)
    ));
    core.signal(Event::Resumed, now + pause + Duration::from_millis(400));
    let due = retry.due + pause;
    assert!(matches!(
        core.clone().tick(due - Duration::from_millis(1), false),
        Step::Done(..)
    ));
    assert!(matches!(
        core.clone().tick(due, false),
        Step::Launch(Launch::Restart(_))
    ));
    let (stopped, _) = terminal(core.request(Request::Stop, false));
    assert_eq!(terminal(stopped.tick(due, false)).0.phase, Phase::Stopped);
}
