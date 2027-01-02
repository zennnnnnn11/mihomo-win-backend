//! Exhaustive breadth-first verifier for `monitor/machine.rs`.
//!
//! Explores every reachable combination of watchdog flags, running-snapshot
//! tracking, published state, and proxy ownership across all lifecycle, RPC,
//! power/network, probe, and timer inputs, verifying all safety invariants
//! and reverse-BFS liveness back to `BackendState::Ready`.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem::{Discriminant, discriminant},
    num::{NonZeroU16, NonZeroU32},
};

use super::machine::{Effect, ProbeDecision, WatchdogMachine, offline_state};
use crate::{
    ConfigName, Event,
    config::RoutingMode,
    lifecycle::{AppliedConfig, BackendState as State, CoreFailure, CoreState, LiveRuntime},
    update::Sha256Digest,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum RunningTag {
    None,
    Gen1,
    Gen2,
}

fn core_running(generation: u64, tun_enabled: bool) -> CoreState {
    CoreState::Running {
        pid: NonZeroU32::new(100).unwrap(),
        config: "work.yaml".parse::<ConfigName>().unwrap(),
        generation,
        applied: AppliedConfig {
            digest: Sha256Digest([u8::try_from(generation).unwrap(); 32]),
            runtime: LiveRuntime {
                mixed_port: NonZeroU16::new(7890).unwrap(),
                mode: RoutingMode::Rule,
                tun_enabled,
            },
        },
    }
}

fn sample_cores() -> [CoreState; 6] {
    [
        CoreState::Stopped,
        CoreState::Starting {
            config: "work.yaml".parse().unwrap(),
        },
        // The session compares whole running snapshots. Both TUN modes must
        // reconcile the same way without another independent state dimension.
        core_running(1, false),
        core_running(2, true),
        CoreState::Backoff {
            attempt: NonZeroU32::new(1).unwrap(),
            retry_after_ms: 1000,
        },
        CoreState::Failed {
            reason: CoreFailure::CrashLoop,
        },
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    flags: (bool, bool, bool, bool, bool),
    last: RunningTag,
    published: Discriminant<State>,
    proxy_owned: bool,
}

#[derive(Clone)]
struct Node {
    machine: WatchdogMachine,
    last: RunningTag,
    published: State,
    proxy_owned: bool,
}

impl Node {
    fn key(&self) -> Key {
        Key {
            flags: self.machine.flags(),
            last: self.last,
            published: discriminant(&self.published),
            proxy_owned: self.proxy_owned,
        }
    }
}

fn apply_effect(node: &mut Node, effect: Effect) {
    match effect {
        Effect::None | Effect::NotifyRefresh => {}
        Effect::Publish(state) | Effect::ForcePublish(state) => {
            node.published = state;
        }
        Effect::Protect(state) => {
            // Proxy protection restores owned WinINet settings before publishing state.
            node.proxy_owned = false;
            node.published = state;
        }
    }
}

fn check_invariants(node: &Node) {
    let (online, suspended, debounce, due, _recovery) = node.machine.flags();
    // 1. Never probe while suspended, debouncing, or offline.
    assert_eq!(
        node.machine.should_probe(),
        due && online && !suspended && !debounce
    );
    // 2. Timer tick runs whenever a probe is not already due or the link is offline.
    assert_eq!(node.machine.needs_tick(), !due || !online);
    // 3. If offline and not suspended, proxy must never remain owned once protected.
    if node.published == State::Offline || node.published == State::Failed {
        assert!(!node.proxy_owned);
    }
}

fn step_probe(node: &Node, cores: &[CoreState; 6], out: &mut Vec<Node>) {
    let (online, suspended, debounce, due, _) = node.machine.flags();
    assert!(online && !suspended && !debounce && due);

    let mut busy = node.clone();
    let eff = busy.machine.on_probe_busy();
    apply_effect(&mut busy, eff);
    out.push(busy);

    let mut fail = node.clone();
    let eff = fail.machine.on_probe_failed();
    assert_eq!(eff, Effect::Protect(State::Offline));
    apply_effect(&mut fail, eff);
    assert!(!fail.proxy_owned);
    out.push(fail);

    for core in cores {
        let mut ok = node.clone();
        let decision = ok.machine.on_probe_ok(core);
        assert!(!ok.machine.recovery_pending());
        match decision {
            ProbeDecision::Ignore => out.push(ok),
            ProbeDecision::Protect(state) => {
                apply_effect(&mut ok, Effect::Protect(state));
                assert!(!ok.proxy_owned);
                out.push(ok);
            }
            ProbeDecision::ApplyRunning => {
                let mut applied = ok.clone();
                let tag = match core {
                    CoreState::Running { generation: 1, .. } => RunningTag::Gen1,
                    CoreState::Running { generation: 2, .. } => RunningTag::Gen2,
                    _ => unreachable!(),
                };
                let eff = applied.machine.on_apply_ok(core);
                if applied.last == tag {
                    assert_eq!(eff, Effect::Publish(State::Ready));
                } else {
                    assert_eq!(eff, Effect::ForcePublish(State::Ready));
                    applied.last = tag;
                }
                applied.proxy_owned = true;
                apply_effect(&mut applied, eff);
                out.push(applied);

                let mut err = ok;
                let eff = WatchdogMachine::on_apply_failed();
                assert_eq!(eff, Effect::Protect(State::Failed));
                apply_effect(&mut err, eff);
                assert!(!err.proxy_owned);
                out.push(err);
            }
        }
    }
}

fn step_all(node: &Node, cores: &[CoreState; 6], out: &mut Vec<Node>) {
    let mut n = node.clone();
    let eff = n.machine.on_lifecycle_connected();
    apply_effect(&mut n, eff);
    out.push(n);

    let mut n = node.clone();
    let eff = n.machine.on_lifecycle_lost();
    assert!(matches!(eff, Effect::Protect(_)));
    apply_effect(&mut n, eff);
    assert!(!n.proxy_owned);
    out.push(n);

    let mut n = node.clone();
    let eff = n.machine.on_rpc_lost();
    assert!(matches!(eff, Effect::Protect(_)));
    apply_effect(&mut n, eff);
    assert!(!n.proxy_owned);
    out.push(n);

    for core in cores {
        let mut n = node.clone();
        let eff = n.machine.on_lifecycle_sample(core);
        if offline_state(core).is_some() {
            assert!(matches!(eff, Effect::Protect(_)));
        }
        apply_effect(&mut n, eff);
        out.push(n);
    }

    for event in [
        Event::Suspended,
        Event::Resumed,
        Event::NetworkChanged,
        Event::RecoveryDue,
    ] {
        let mut n = node.clone();
        let was_suspended = node.machine.flags().1;
        let eff = n.machine.on_event(event);
        if was_suspended && event == Event::NetworkChanged {
            assert_eq!(eff, Effect::None);
            assert!(n.machine.flags().1);
        }
        if event == Event::Suspended {
            assert_eq!(eff, Effect::Publish(State::Suspended));
            assert!(!n.machine.should_probe());
        }
        apply_effect(&mut n, eff);
        out.push(n);
    }

    if node.machine.should_probe() {
        step_probe(node, cores, out);
    }

    if node.machine.needs_tick() {
        let mut ticked = node.clone();
        let eff = ticked.machine.on_tick();
        apply_effect(&mut ticked, eff);
        out.push(ticked);
    }
}

#[test]
fn exhaustive_watchdog_state_machine_model() {
    let cores = sample_cores();
    let seed = Node {
        machine: WatchdogMachine::new(),
        last: RunningTag::None,
        published: State::Connecting,
        proxy_owned: false,
    };

    let mut id_of: HashMap<Key, usize> = HashMap::new();
    let mut nodes: Vec<Node> = Vec::new();
    let mut reverse_edges: Vec<Vec<usize>> = Vec::new();
    let mut queue: VecDeque<usize> = VecDeque::new();

    id_of.insert(seed.key(), 0);
    nodes.push(seed);
    reverse_edges.push(Vec::new());
    queue.push_back(0);

    let mut transitions = 0usize;
    let mut scratch = Vec::new();
    while let Some(u) = queue.pop_front() {
        let node = nodes[u].clone();
        check_invariants(&node);
        scratch.clear();
        step_all(&node, &cores, &mut scratch);

        let mut seen_out: HashSet<usize> = HashSet::new();
        for next in scratch.drain(..) {
            let k = next.key();
            let v = if let Some(&existing) = id_of.get(&k) {
                existing
            } else {
                let idx = nodes.len();
                id_of.insert(k, idx);
                nodes.push(next);
                reverse_edges.push(Vec::new());
                queue.push_back(idx);
                idx
            };
            if seen_out.insert(v) {
                transitions += 1;
                reverse_edges[v].push(u);
            }
        }
    }

    // Reverse BFS proves EVERY reachable watchdog state can recover to Ready!
    let mut can_reach_ready = vec![false; nodes.len()];
    let mut rev_queue = VecDeque::new();
    for (idx, n) in nodes.iter().enumerate() {
        if n.published == State::Ready && n.proxy_owned {
            can_reach_ready[idx] = true;
            rev_queue.push_back(idx);
        }
    }
    while let Some(v) = rev_queue.pop_front() {
        for &u in &reverse_edges[v] {
            if !can_reach_ready[u] {
                can_reach_ready[u] = true;
                rev_queue.push_back(u);
            }
        }
    }
    for (idx, n) in nodes.iter().enumerate() {
        assert!(
            can_reach_ready[idx],
            "watchdog state cannot recover to Ready: {:?}",
            n.key()
        );
    }

    assert_eq!(nodes.len(), 276);
    assert_eq!(transitions, 2297);
    eprintln!(
        "watchdog BFS: {} states, {} transitions (100% live recovery to Ready verified)",
        nodes.len(),
        transitions
    );
}
