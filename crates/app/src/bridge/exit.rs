//! Exit admission lives on the foreground side of the FIFO. Only one stop
//! marker can be outstanding, so its typed reply needs no request number.

#[cfg(test)]
mod model;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(super) enum Phase {
    #[default]
    Open,
    WaitingForStop,
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Input {
    AppOnly,
    StopAndExit,
    StopReply(Result<(), &'static str>),
    /// The foreground loop has ended and can no longer process replies.
    Teardown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Effect {
    Ignore,
    DrainAndExit,
    RequestStop,
    ExitConfirmed,
    Report(&'static str),
}

impl Phase {
    pub(super) fn accepts_commands(self) -> bool {
        self == Self::Open
    }

    pub(super) fn step(self, input: Input) -> (Self, Effect) {
        use Input::{AppOnly, StopAndExit, StopReply, Teardown};
        match (self, input) {
            (Self::Open, AppOnly | Teardown) | (Self::WaitingForStop, Teardown) => {
                (Self::Closed, Effect::DrainAndExit)
            }
            (Self::Open, StopAndExit) => (Self::WaitingForStop, Effect::RequestStop),
            (Self::WaitingForStop, StopReply(Ok(()))) => (Self::Closed, Effect::ExitConfirmed),
            (Self::WaitingForStop, StopReply(Err(reason))) => (Self::Open, Effect::Report(reason)),
            (Self::Open, StopReply(_))
            | (Self::WaitingForStop, AppOnly | StopAndExit)
            | (Self::Closed, _) => (self, Effect::Ignore),
        }
    }
}
