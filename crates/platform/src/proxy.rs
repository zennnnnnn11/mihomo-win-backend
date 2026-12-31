//! Per-connection proxy ownership. Serialize managers under the session mutex.
//! Use a different private journal file per connection, including the default LAN connection.

mod bypass;
mod machine;
#[cfg(test)]
mod model;
mod wininet;
pub use bypass::{bypass_for_write, normalize_bypass};
use machine::{Machine, Operation, Step, Write};
pub use wininet::WinInet;

use std::{
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    status::{ProxyOwnership, ProxySettings, SystemProxyStatus},
};

pub trait WinInetBackend {
    /// # Errors
    /// Fails if any snapshot field cannot be queried losslessly.
    fn query(&self, connection: Option<&str>) -> Result<ProxySettings>;
    /// Apply all four fields and broadcast the change. Errors can follow partial application.
    ///
    /// # Errors
    /// Propagates setting or notification failures.
    fn apply(&mut self, connection: Option<&str>, settings: &ProxySettings) -> Result<()>;

    /// Undo only the fields that differ between the rechecked snapshot and
    /// the rollback target. In-memory backends can apply the merged snapshot.
    /// Native adapters must omit unchanged fields that would be reinterpreted.
    ///
    /// # Errors
    /// Propagates setting or notification failures.
    fn apply_changes(
        &mut self,
        connection: Option<&str>,
        _current: &ProxySettings,
        target: &ProxySettings,
    ) -> Result<()> {
        self.apply(connection, target)
    }
}

// Wire only. Absent markers require exact ownership (W-024). Mismatch
// pins the raw observation before an undo, including interrupted restores.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Unverified {
    AwaitingReadback,
    Mismatch(ProxySettings),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProxyJournal {
    connection: Option<String>,
    // Exact snapshot for the pre-write race check, even if replay needs W-024.
    previous: ProxySettings,
    // The actual write target. Never reinterpret old journals or live queries
    // through the input normalizer: a different spelling can be an outside edit.
    intended: ProxySettings,
    // Both endpoints are ours across a live port change, including a crash
    // between writing the pending journal and calling InternetSetOption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replacing: Option<ProxySettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unverified: Option<Unverified>,
    state: ProxyOwnership,
}

impl ProxyJournal {
    fn save(&self, path: &Path) -> Result<()> {
        let parent = path.parent().ok_or(Error::Invalid("journal path"))?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut tmp, self)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

pub struct SystemProxyManager<B: WinInetBackend> {
    backend: B,
    path: PathBuf,
    connection: Option<String>,
    machine: Machine,
}

impl<B: WinInetBackend> SystemProxyManager<B> {
    /// Load an existing transaction without modifying the system. Call recover at startup.
    ///
    /// # Errors
    /// Rejects invalid or mismatched journals, including an empty named connection.
    pub fn new(backend: B, path: PathBuf, connection: Option<String>) -> Result<Self> {
        if connection
            .as_ref()
            .is_some_and(|c| c.is_empty() || c.contains('\0'))
            || !path.is_absolute()
        {
            return Err(Error::Invalid("proxy connection or journal path"));
        }
        let record = match fs::File::open(&path) {
            Ok(file) => Some(serde_json::from_reader(file)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let machine = Machine::load(record, connection.as_deref())?;
        Ok(Self {
            backend,
            path,
            connection,
            machine,
        })
    }

    #[must_use]
    pub fn ownership(&self) -> ProxyOwnership {
        self.machine.ownership()
    }

    /// An outside or ambiguous edit requires explicit consent before takeover.
    #[must_use]
    pub fn requires_confirmation(&self) -> bool {
        self.machine.requires_confirmation()
    }

    /// # Errors
    /// Propagates failures to query the live snapshot.
    pub fn status(&self) -> Result<SystemProxyStatus> {
        let (current, ownership) = self
            .machine
            .status(self.backend.query(self.connection.as_deref()))?;
        Ok(SystemProxyStatus {
            connection: self.connection.clone(),
            ownership,
            current,
        })
    }

    /// Commit intent before touching the OS. An uncertain failure immediately starts recovery.
    ///
    /// # Errors
    /// Refuses to overwrite an outstanding transaction. Propagates I/O and verification errors.
    pub fn enable(&mut self, intended: ProxySettings) -> Result<()> {
        self.drive(
            self.machine.clone().begin(Operation::Enable, intended),
            || Ok::<(), Error>(()),
        )
    }

    /// Change an owned endpoint in one OS write, retaining the original snapshot.
    ///
    /// # Errors
    /// Refuses lost ownership. An uncertain write recovers either owned endpoint.
    pub fn replace_owned(&mut self, intended: ProxySettings) -> Result<()> {
        self.drive(
            self.machine.clone().begin(Operation::Replace, intended),
            || Ok::<(), Error>(()),
        )
    }

    /// Transfer recovery responsibility to the next journal reader (e.g. a CLI
    /// command or a supervisor). Only committed transactions can be handed off.
    pub fn handoff(mut self) {
        self.machine.handoff();
    }

    /// Compare all fields before restoring. Failed recovery remains retryable, including
    /// when the previous process died between writing Pending and writing Owned.
    ///
    /// # Errors
    /// Leaves the transaction intact on query, write, verification or journal failure.
    pub fn recover(&mut self) -> Result<ProxyOwnership> {
        self.recover_with_external_change(|| Ok(()))
    }

    /// Recover as in [`Self::recover`], persisting the caller's decision to stop
    /// automatic takeover before discarding evidence of a possible outside edit.
    ///
    /// # Errors
    /// Also leaves `RestorePending` if recording the outside edit fails.
    pub fn recover_with_external_change<E: From<Error>>(
        &mut self,
        record: impl FnOnce() -> std::result::Result<(), E>,
    ) -> std::result::Result<ProxyOwnership, E> {
        self.drive(self.machine.clone().recover(), record)?;
        Ok(self.ownership())
    }

    fn drive<E: From<Error>>(
        &mut self,
        mut step: Step,
        record: impl FnOnce() -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let connection = self.connection.as_deref();
        let mut aborted = None;
        loop {
            step = match step {
                Step::Done(machine) => {
                    self.machine = machine;
                    return aborted.map_or(Ok(()), Err);
                }
                Step::Failed(machine, error) => {
                    self.machine = machine;
                    return Err(error.into());
                }
                Step::Abort(error, cleanup) => {
                    aborted = Some(error.into());
                    *cleanup
                }
                Step::Save(journal, next) => {
                    let result = journal.record(self.connection.clone()).save(&self.path);
                    next.complete(journal, result)
                }
                Step::Query(query) => query.complete(self.backend.query(connection)),
                Step::Apply(write) => {
                    let result = match &write {
                        Write::Commit(_) => self.backend.apply(connection, write.target()),
                        Write::Restore(replay) => {
                            self.backend
                                .apply_changes(connection, &replay.current, &replay.target)
                        }
                    };
                    write.complete(result)
                }
                Step::Record(outcome) | Step::Remove(outcome) => {
                    self.machine = Machine::Releasing(outcome);
                    if matches!(step, Step::Record(_)) {
                        record()?;
                    }
                    let result = match fs::remove_file(&self.path) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                        result => result,
                    };
                    self.machine = outcome.removed(result.is_ok());
                    result.map_err(Error::from)?;
                    return aborted.map_or(Ok(()), Err);
                }
            };
        }
    }

    /// Call on shutdown or loss of core so errors can be reported and retried.
    ///
    /// # Errors
    /// Returns the same errors as recovery.
    pub fn disable(&mut self) -> Result<ProxyOwnership> {
        self.recover()
    }
}

impl<B: WinInetBackend> Drop for SystemProxyManager<B> {
    fn drop(&mut self) {
        if self.machine.local() && self.recover().is_err() {
            tracing::warn!("proxy restoration incomplete, retry recovery on next start");
        }
    }
}

#[cfg(test)]
mod tests;
