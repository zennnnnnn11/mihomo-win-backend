//! Breadth first exploration at I/O boundaries. Control points are interned
//! production steps. Disk holds the control point returned by the real loader.
use super::{
    Error, Machine, Operation, ProxyJournal, ProxyOwnership, ProxySettings, Step, Write,
    machine::{Clear, Query},
};
use std::collections::{HashMap, VecDeque, hash_map::Entry};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Value([u8; 4]);

// [flags, server, bypass, PAC]. 3 identifies an outside value. Replacement
// changes the listener while retaining the other three options.
const INITIAL: Value = Value([0; 4]);
const A: Value = Value([1, 1, 1, 0]);
const B: Value = Value([1, 2, 1, 0]);
const EDITS: [Value; 2] = [Value([3; 4]), Value([3, 1, 3, 3])];

impl Value {
    fn settings(self) -> ProxySettings {
        let [flags, server, bypass, pac] = self.0;
        let field = |v: u8| (v != 0).then(|| v.to_string());
        ProxySettings {
            flags: flags.into(),
            server: field(server),
            bypass: field(bypass),
            auto_config_url: field(pac),
        }
    }

    fn of(s: &ProxySettings) -> Self {
        let field = |v: &Option<String>| v.as_ref().map_or(0, |v| v.parse().unwrap());
        Self([
            s.flags.try_into().unwrap(),
            field(&s.server),
            field(&s.bypass),
            field(&s.auto_config_url),
        ])
    }

    fn subset(self, target: Self, mask: u8) -> Self {
        Self(std::array::from_fn(|i| {
            if mask & (1 << i) == 0 {
                self.0[i]
            } else {
                target.0[i]
            }
        }))
    }

    fn changes(self, target: Self) -> u8 {
        (0..4).fold(0, |mask, i| {
            mask | (u8::from(self.0[i] != target.0[i]) << i)
        })
    }
}

type Id = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct World {
    pc: Id,
    disk: Id,
    live: Value,
    clean: bool,
    record_due: bool,
}

#[derive(Default)]
struct Graph {
    steps: Vec<Step>,
    ids: HashMap<String, Id>,
    previous: HashMap<Id, Value>,
    // Cache deterministic continuations independently of disk and provenance.
    branches: HashMap<(Id, Option<Value>), Vec<Id>>,
}

fn error() -> Error {
    Error::Invalid("injected failure")
}

impl Graph {
    fn intern(&mut self, step: Step) -> Id {
        // API errors have no bearing on subsequent operations.
        let step = match step {
            Step::Failed(machine, _) => Step::Done(machine),
            Step::Abort(_, cleanup) => return self.intern(*cleanup),
            step => step,
        };
        // Derived structural representations are unique on this alphabet
        // (single digits and enum tags). No OS error or pointer is interned.
        let key = format!("{step:?}");
        *self.ids.entry(key).or_insert_with(|| {
            self.steps.push(step);
            self.steps.len() - 1
        })
    }

    fn load(&mut self, record: Option<ProxyJournal>) -> Id {
        let previous = record.as_ref().map(|r| Value::of(&r.previous));
        let bytes = record.map(|r| serde_json::to_vec(&r).unwrap());
        let parsed = bytes.map(|b| serde_json::from_slice(&b).unwrap());
        let machine = Machine::load(parsed, None).unwrap();
        let id = self.intern(Step::Done(machine));
        if let Some(value) = previous {
            self.previous.insert(id, value);
        }
        id
    }

    fn compile(&mut self, pc: Id, live: Option<Value>) -> Vec<Id> {
        let steps = match &self.steps[pc] {
            Step::Done(m) => vec![
                m.clone().recover(),
                m.clone().begin(Operation::Enable, A.settings()),
                m.clone().begin(Operation::Replace, B.settings()),
            ],
            Step::Save(j, next) => {
                let disk = j.record(None);
                let yes = next.clone().complete(j.clone(), Ok(()));
                let no = next.clone().complete(j.clone(), Err(error()));
                return vec![self.intern(yes), self.intern(no), self.load(Some(disk))];
            }
            Step::Query(query) => vec![
                query.clone().complete(Ok(live.unwrap().settings())),
                query.clone().complete(Err(error())),
            ],
            Step::Apply(write) => vec![
                write.clone().complete(Ok(())),
                write.clone().complete(Err(error())),
            ],
            Step::Record(outcome) => vec![
                Step::Remove(*outcome),
                Step::Done(Machine::Releasing(*outcome)),
            ],
            Step::Remove(outcome) => vec![
                Step::Done(outcome.removed(true)),
                Step::Done(outcome.removed(false)),
            ],
            Step::Abort(..) | Step::Failed(..) => unreachable!(),
        };
        steps.into_iter().map(|s| self.intern(s)).collect()
    }

    fn edges(&mut self, world: World, out: &mut Vec<World>, races: &mut usize) {
        let World { pc, disk, live, .. } = world;
        let input = matches!(self.steps[pc], Step::Query(_)).then_some(live);
        if !self.branches.contains_key(&(pc, input)) {
            let ids = self.compile(pc, input);
            self.branches.insert((pc, input), ids);
        }
        let next = &self.branches[&(pc, input)];
        let good = World {
            pc: next[0],
            ..world
        };
        let bad = World {
            pc: next[1],
            ..world
        };
        match &self.steps[pc] {
            Step::Done(m) => {
                assert_eq!(matches!(m, Machine::Clear(_)), disk == 0);
                if disk == 0 && world.clean {
                    assert_eq!(live, INITIAL);
                    assert_eq!(m.ownership(), ProxyOwnership::Unowned);
                }
                let (_, status) = m.status(Ok(live.settings())).unwrap();
                assert!(m.status(Err(error())).is_err());
                if status == ProxyOwnership::Owned {
                    assert!(live == A || live == B);
                }
                out.push(good); // recover / disable
                out.push(bad); // enable(A)
                out.push(World {
                    pc: next[2],
                    ..world
                });
                out.extend([world; 2]); // status query succeeds or fails
            }
            Step::Save(..) => {
                out.push(World {
                    disk: next[2],
                    ..good
                });
                out.push(bad);
            }
            Step::Query(query) => {
                let observed = matches!(
                    query,
                    Query::Readback(_) | Query::Inspect(..) | Query::Verify(_)
                ) && live
                    .0
                    .into_iter()
                    .zip(self.previous[&disk].0)
                    .any(|(a, b)| a == 3 && b != 3);
                out.push(World {
                    record_due: world.record_due || observed,
                    ..good
                });
                out.push(bad);
            }
            Step::Apply(write) => {
                writes(write, good, bad, out, races);
            }
            Step::Record(outcome) => {
                assert_ne!(*outcome, Clear::Unowned);
                assert_ne!(disk, 0);
                out.push(World {
                    record_due: false,
                    ..good
                });
                out.push(bad);
            }
            Step::Remove(outcome) => {
                assert!(
                    !world.record_due,
                    "missing confirmation {world:?} {:?}",
                    self.steps[disk]
                );
                assert_eq!(
                    outcome.removed(true).requires_confirmation(),
                    *outcome != Clear::Unowned
                );
                out.push(World { disk: 0, ..good });
                out.push(bad);
            }
            Step::Failed(..) | Step::Abort(..) => unreachable!(),
        }
        // Crash before the effect. Reloading after it is the crash edge of
        // the successor, including before a readback or journal removal.
        out.push(World {
            pc: disk,
            record_due: false,
            ..world
        });
        for edit in EDITS {
            out.push(World {
                live: edit,
                clean: false,
                ..world
            });
        }
    }
}

fn writes(write: &Write, good: World, bad: World, out: &mut Vec<World>, races: &mut usize) {
    assert_ne!(good.disk, 0);
    let live = good.live;
    let target = Value::of(write.target());
    let mask = match write {
        Write::Commit(_) => 15,
        Write::Restore(replay) => {
            let checked = Value::of(&replay.current);
            for (observed, requested) in checked.0.into_iter().zip(target.0) {
                if observed == 3 {
                    assert_eq!(requested, observed);
                }
            }
            // WinINet has no atomic compare-and-set. Keep the counterexamples
            // where an unobserved edit lands between the last query and set.
            if (0..4).any(|i| live.0[i] == 3 && target.0[i] != 3 && checked.0[i] != target.0[i]) {
                *races += 1;
            }
            checked.changes(target)
        }
    };
    let full = live.subset(target, mask);
    out.push(World { live: full, ..good });
    // Every distinct subset, including none and post-set notification failure.
    let changed = live.changes(full);
    for bits in 0..16 {
        if bits & !changed == 0 {
            let value = live.subset(full, bits);
            out.push(World { live: value, ..bad });
            if value != full {
                out.push(World {
                    live: value,
                    ..good
                });
            }
        }
    }
}

#[test]
fn reachable_graph() {
    const STATES: usize = 124_410;
    const TRANSITIONS: usize = 742_199;
    let mut graph = Graph::default();
    let empty = graph.load(None);
    assert_eq!(empty, 0);
    let root = World {
        pc: empty,
        disk: empty,
        live: INITIAL,
        clean: true,
        record_due: false,
    };
    let mut queue = VecDeque::from([root]);
    let mut seen = HashMap::with_capacity(STATES);
    seen.insert(root, 0);
    let mut successor = Vec::new();
    let mut edges = Vec::new();
    let mut transitions = 0;
    let mut races = 0;
    while let Some(world) = queue.pop_front() {
        graph.edges(world, &mut edges, &mut races);
        transitions += edges.len();
        // The first branch finishes the outstanding effect successfully or
        // requests recovery at an API boundary. Every other outcome is also
        // a reachable starting point for this eventual-success check.
        let terminal = world.disk == empty && matches!(graph.steps[world.pc], Step::Done(_));
        for (i, next) in edges.drain(..).enumerate() {
            let id = seen.len();
            let next_id = match seen.entry(next) {
                Entry::Occupied(e) => *e.get(),
                Entry::Vacant(e) => {
                    queue.push_back(next);
                    *e.insert(id)
                }
            };
            if i == 0 {
                successor.push((!terminal).then_some(next_id));
            }
        }
    }
    assert_eq!(seen.len(), successor.len());
    let mut longest = 0;
    for mut index in 0..successor.len() {
        let mut count = 0;
        while let Some(next) = successor[index] {
            index = next;
            count += 1;
            assert!(count < successor.len(), "cycle in successful recovery");
        }
        longest = longest.max(count);
    }
    assert_eq!((seen.len(), transitions), (STATES, TRANSITIONS));
    assert_eq!((races, longest), (2_029, 14));
    println!(
        "{} states, {transitions} transitions, {races} races, longest {longest}, {} steps",
        seen.len(),
        graph.steps.len()
    );
}

#[test]
fn every_subset_of_a_four_option_replacement_can_be_undone() {
    use super::Unverified;
    let first = Value([1; 4]);
    let second = Value([2; 4]);
    let pending = ProxyJournal {
        connection: None,
        previous: INITIAL.settings(),
        intended: second.settings(),
        replacing: Some(first.settings()),
        unverified: Some(Unverified::AwaitingReadback),
        state: ProxyOwnership::Pending,
    };
    let mut graph = Graph::default();
    graph.load(None);
    let disk = graph.load(Some(pending));
    let mut edges = Vec::new();
    let mut races = 0;
    for mask in 0..16 {
        let mut world = World {
            pc: disk,
            disk,
            live: first.subset(second, mask),
            clean: true,
            record_due: false,
        };
        let mut visited = std::collections::HashSet::new();
        while world.disk != 0 {
            assert!(visited.insert(world));
            graph.edges(world, &mut edges, &mut races);
            world = edges[0];
            edges.clear();
        }
        assert_eq!(world.live, INITIAL);
    }
    assert_eq!(races, 0);
}

#[test]
fn loader_rejects_invalid_stage_and_evidence_combinations() {
    use super::Unverified;
    for state in [
        ProxyOwnership::Unowned,
        ProxyOwnership::ExternallyChanged,
        ProxyOwnership::Owned,
    ] {
        for unverified in [
            None,
            Some(Unverified::AwaitingReadback),
            Some(Unverified::Mismatch(A.settings())),
        ] {
            let valid = state == ProxyOwnership::Owned && unverified.is_none();
            let record = ProxyJournal {
                connection: None,
                previous: INITIAL.settings(),
                intended: A.settings(),
                replacing: None,
                unverified,
                state,
            };
            assert_eq!(Machine::load(Some(record), None).is_ok(), valid);
        }
    }
}

#[test]
fn query_guards_reject_external_drift_on_idempotent_enable_and_rollback_recheck() {
    use super::Unverified;

    // Owned transaction: an external edit must fail idempotent enable(A) with Conflict.
    let owned = Machine::load(
        Some(ProxyJournal {
            connection: None,
            previous: INITIAL.settings(),
            intended: A.settings(),
            replacing: None,
            unverified: None,
            state: ProxyOwnership::Owned,
        }),
        None,
    )
    .unwrap();
    let Step::Query(query) = owned.begin(Operation::Enable, A.settings()) else {
        panic!("expected idempotent check query");
    };
    assert!(matches!(
        query.clone().complete(Ok(A.settings())),
        Step::Done(_)
    ));
    assert!(matches!(
        query.complete(Ok(EDITS[0].settings())),
        Step::Failed(_, Error::Conflict(_))
    ));

    // Pinned rollback: an external edit between inspect and recheck must abort before apply.
    let pinned = EDITS[1].settings();
    let restoring = Machine::load(
        Some(ProxyJournal {
            connection: None,
            previous: INITIAL.settings(),
            intended: A.settings(),
            replacing: None,
            unverified: Some(Unverified::Mismatch(pinned.clone())),
            state: ProxyOwnership::RestorePending,
        }),
        None,
    )
    .unwrap();
    let Step::Save(journal, saved) = restoring.recover() else {
        panic!("expected restore save");
    };
    let Step::Query(inspect) = saved.complete(journal, Ok(())) else {
        panic!("expected inspect query");
    };
    let Step::Query(recheck) = inspect.complete(Ok(pinned.clone())) else {
        panic!("expected recheck query");
    };
    assert!(matches!(
        recheck.clone().complete(Ok(pinned)),
        Step::Apply(_)
    ));
    assert!(matches!(
        recheck.complete(Ok(EDITS[0].settings())),
        Step::Failed(_, Error::Conflict(_))
    ));
}
