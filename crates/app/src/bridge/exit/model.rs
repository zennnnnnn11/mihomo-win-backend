//! Reachability of the foreground exit machine across FIFO and service delays.
//! A nonempty prefix stands for any positive number of accepted commands.
//! Finishing one either leaves another or exposes the exit marker. Only the
//! latter can issue a stop. No finite queue length or retry bound is assumed.

use super::{Effect, Input, Phase};
use crate::bridge::{Client, Command, Metrics, Request, TelemetryScope};
use std::collections::{HashMap, HashSet, VecDeque};
use tokio::sync::{mpsc, watch};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
enum Stop {
    #[default]
    None,
    Queued,
    InFlight,
    Reply(Result<(), &'static str>),
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
struct Node {
    phase: Phase,
    prefix: bool,
    stop: Stop,
}

impl Node {
    // Replay each foreground edge through the real client and inspect its FIFO.
    // One representative write suffices to catch a marker passing the prefix.
    fn check_queue(self, input: Input, phase: Phase, effect: Effect) {
        let (requests, mut queue) = mpsc::unbounded_channel();
        let client = Client {
            phase: watch::channel(Phase::Open).0,
            requests,
            scope: watch::channel(TelemetryScope::default()).0,
            inspect: watch::channel(false).0,
            samples: watch::channel(Metrics::default()).0,
        };
        if self.prefix {
            assert!(client.send(Command::Refresh));
        }
        client.phase.send_replace(self.phase);
        let retained = client.clone();
        assert_eq!(client.exit(input), effect);
        assert_eq!(*retained.phase.borrow(), phase);
        assert_eq!(retained.send(Command::StartCore), phase == Phase::Open);
        if self.prefix {
            assert!(matches!(
                queue.try_recv(),
                Ok(Request::Run(Command::Refresh))
            ));
        }
        match effect {
            Effect::RequestStop => assert!(matches!(queue.try_recv(), Ok(Request::StopAndExit))),
            Effect::DrainAndExit => assert!(matches!(queue.try_recv(), Ok(Request::Exit))),
            Effect::Ignore | Effect::ExitConfirmed | Effect::Report(_) => {}
        }
        if phase == Phase::Open {
            assert!(matches!(
                queue.try_recv(),
                Ok(Request::Run(Command::StartCore))
            ));
        }
        assert!(matches!(
            queue.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    fn input(self, input: Input) -> Self {
        let (phase, effect) = self.phase.step(input);
        self.check_queue(input, phase, effect);
        let mut next = Self { phase, ..self };
        match effect {
            Effect::RequestStop => {
                assert_eq!(input, Input::StopAndExit);
                assert_eq!(self.stop, Stop::None);
                assert_eq!(self.phase, Phase::Open);
                assert_eq!(phase, Phase::WaitingForStop);
                next.stop = Stop::Queued;
            }
            Effect::DrainAndExit => {
                assert_ne!(self.phase, Phase::Closed);
                assert!(
                    input == Input::Teardown
                        || (input == Input::AppOnly && self.phase == Phase::Open)
                );
                assert_eq!(phase, Phase::Closed);
            }
            Effect::ExitConfirmed => {
                assert_eq!(self.stop, Stop::Reply(Ok(())));
                assert_eq!(input, Input::StopReply(Ok(())));
                assert_eq!(phase, Phase::Closed);
                next.stop = Stop::None;
            }
            Effect::Report(reason) => {
                assert_eq!(self.stop, Stop::Reply(Err(reason)));
                assert_eq!(input, Input::StopReply(Err(reason)));
                assert_eq!(phase, Phase::Open);
                next.stop = Stop::None;
            }
            Effect::Ignore => {
                assert_eq!(self, next);
                assert!(
                    self.phase == Phase::Closed
                        || (self.phase == Phase::WaitingForStop
                            && matches!(input, Input::AppOnly | Input::StopAndExit))
                );
            }
        }
        next
    }

    fn successors(self) -> Vec<Self> {
        let open = self.phase.accepts_commands();
        assert_eq!(open, self.phase == Phase::Open);
        assert!(!open || self.stop == Stop::None);
        assert!(self.phase != Phase::WaitingForStop || self.stop != Stop::None);
        let mut edges = vec![
            self.input(Input::AppOnly),
            self.input(Input::StopAndExit),
            Self {
                prefix: self.prefix || open,
                ..self
            },
        ];
        if self.prefix {
            assert!(matches!(self.stop, Stop::None | Stop::Queued));
            edges.push(self);
            edges.push(Self {
                prefix: false,
                ..self
            });
            return edges;
        }
        match self.stop {
            Stop::None => {}
            Stop::Queued => edges.push(Self {
                stop: Stop::InFlight,
                ..self
            }),
            Stop::InFlight => {
                // Busy, timeout, offline and proxy restore errors all use the
                // same unconfirmed path. The reason must survive unchanged.
                for result in [Ok(()), Err("unconfirmed")] {
                    edges.push(Self {
                        stop: Stop::Reply(result),
                        ..self
                    });
                }
            }
            Stop::Reply(_) if self.phase == Phase::Closed => {
                // GPUI went away during the stop. Its teardown marker drains
                // the worker even if nobody is left to handle a failure.
                edges.push(Self {
                    stop: Stop::None,
                    ..self
                });
            }
            Stop::Reply(result) => edges.push(self.input(Input::StopReply(result))),
        }
        edges
    }
}

#[test]
fn exhaustive_exit_safety_and_recovery() {
    let start = Node::default();
    let mut queue = VecDeque::from([start]);
    let mut seen = HashSet::from([start]);
    let mut reverse = HashMap::<Node, Vec<Node>>::new();
    let mut transitions = 0;
    while let Some(node) = queue.pop_front() {
        // Explore loss of the foreground task too, but never count forced
        // teardown as a recovery path in the reverse graph.
        let teardown = node.input(Input::Teardown);
        transitions += 1;
        if seen.insert(teardown) {
            queue.push_back(teardown);
        }
        for next in node.successors() {
            transitions += 1;
            if seen.insert(next) {
                queue.push_back(next);
            }
            reverse.entry(next).or_default().push(node);
        }
    }
    let end = Node {
        phase: Phase::Closed,
        ..start
    };
    let mut recoverable = HashSet::from([end]);
    queue.push_back(end);
    while let Some(node) = queue.pop_front() {
        for &prior in reverse.get(&node).into_iter().flatten() {
            if recoverable.insert(prior) {
                queue.push_back(prior);
            }
        }
    }
    assert_eq!(recoverable, seen);
    assert_eq!((seen.len(), transitions), (14, 74));
    println!("{} exit states, {transitions} transitions", seen.len());
}
