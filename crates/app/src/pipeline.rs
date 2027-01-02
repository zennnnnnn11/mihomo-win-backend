//! The editor owns one named draft at a time. No text or I/O enters this core.
//! Tickets distinguish even A -> B -> A. A save can acknowledge only the
//! submitted draft, never edits typed while the worker was applying it.
use mihomo_backend::ConfigName;
pub(crate) use mihomo_config::diagnostics::Layer;

#[cfg(test)]
mod model;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    Toggle(Layer),
    Open(usize),
    Picker,
    Select(usize),
    Save(Layer),
    Clear(Layer),
    ConfirmClear(Layer),
    SaveAndSwitch,
    Cancel,
    Discard,
    Retry,
    View,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum Load {
    #[default]
    Empty,
    Loading,
    Ready,
    Failed,
    Stale,
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ticket {
    pub(crate) name: ConfigName,
    generation: u64,
}

#[derive(Clone, Debug)]
pub(crate) enum Input {
    Select(ConfigName),
    Loaded(Ticket, bool),
    Edit,
    Save,
    SaveAndSwitch,
    Saved(Ticket, bool),
    Discard,
    Cancel,
    Changed,
    Deleted,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    Keep,
    Reset,
    Read(Ticket),
    Bind,
    Write(Ticket),
    Accept,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Flight {
    Submitted,
    Edited,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct Editor {
    pub(crate) target: Option<ConfigName>,
    pub(crate) switch: Option<ConfigName>,
    pub(crate) load: Load,
    pub(crate) dirty: bool,
    flight: Option<Flight>,
    generation: u64,
}

impl Editor {
    fn issue(&mut self, name: ConfigName) -> Ticket {
        self.generation = self.generation.wrapping_add(1);
        Ticket {
            name,
            generation: self.generation,
        }
    }

    fn matches(&self, ticket: &Ticket) -> bool {
        self.generation == ticket.generation && self.target.as_ref() == Some(&ticket.name)
    }

    fn bind(&mut self, target: Option<ConfigName>) -> Effect {
        self.target.clone_from(&target);
        self.switch = None;
        self.dirty = false;
        self.flight = None;
        if let Some(name) = target {
            self.load = Load::Loading;
            Effect::Read(self.issue(name))
        } else {
            self.load = Load::Empty;
            Effect::Reset
        }
    }

    pub(crate) fn saving(&self) -> bool {
        self.flight.is_some()
    }

    pub(crate) fn step(&mut self, input: Input) -> Effect {
        match input {
            Input::Edit => {
                if matches!(self.load, Load::Ready | Load::Missing | Load::Stale) {
                    self.dirty = true;
                    if self.saving() {
                        self.flight = Some(Flight::Edited);
                    }
                }
            }
            Input::Select(name) => {
                if !self.saving() {
                    if self.dirty {
                        self.switch = (self.target.as_ref() != Some(&name)).then_some(name);
                    } else if self.target.as_ref() != Some(&name) || self.load == Load::Failed {
                        return self.bind(Some(name));
                    }
                }
            }
            Input::Loaded(ticket, ok) => {
                if self.load == Load::Loading && self.matches(&ticket) {
                    if ok {
                        self.load = Load::Ready;
                        return Effect::Bind;
                    }
                    self.load = Load::Failed;
                }
            }
            Input::Save | Input::SaveAndSwitch => {
                if self.load == Load::Ready
                    && !self.saving()
                    && (self.switch.is_some() == matches!(input, Input::SaveAndSwitch))
                    && let Some(name) = self.target.clone()
                {
                    self.flight = Some(Flight::Submitted);
                    return Effect::Write(self.issue(name));
                }
            }
            Input::Saved(ticket, ok) => {
                if !self.matches(&ticket) {
                    return Effect::Keep;
                }
                // Failure completes this flight too, without accepting the draft.
                let completed = self.flight.take();
                if ok && completed == Some(Flight::Submitted) {
                    self.dirty = false;
                    if let Some(next) = self.switch.take() {
                        return self.bind(Some(next));
                    }
                    return Effect::Accept;
                }
            }
            Input::Discard => {
                if !self.saving() {
                    if let Some(next) = self.switch.take() {
                        return self.bind(Some(next));
                    }
                    if self.load == Load::Missing {
                        return self.bind(None);
                    }
                    if self.load == Load::Stale {
                        return self.bind(self.target.clone());
                    }
                }
            }
            Input::Cancel => {
                if !self.saving() {
                    self.switch = None;
                }
            }
            Input::Changed => {
                if !self.saving() && self.target.is_some() {
                    if self.dirty {
                        self.load = Load::Stale;
                    } else {
                        return self.bind(self.target.clone());
                    }
                }
            }
            Input::Deleted => {
                if !self.dirty {
                    return self.bind(None);
                }
                self.load = Load::Missing;
                self.flight = None;
            }
        }
        Effect::Keep
    }
}
