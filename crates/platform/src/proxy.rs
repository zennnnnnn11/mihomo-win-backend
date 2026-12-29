//! Per-connection proxy ownership. Serialize managers under the session mutex.
//! Use a different private journal file per connection, including the default LAN connection.

mod bypass;
mod wininet;
pub use bypass::{bypass_for_write, normalize_bypass};
pub use wininet::WinInet;

use std::{
    fs,
    io::{self, Write},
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

// Only new, as-yet unverified writes may need a selective rollback. Absence
// means ordinary exact ownership, including every legacy journal (W-024).
#[derive(Clone, Serialize, Deserialize)]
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
    fn matches_endpoint(&self, live: &ProxySettings) -> bool {
        live == &self.intended || self.replacing.as_ref() == Some(live)
    }

    fn rollback_target(&self, observed: &ProxySettings) -> Result<ProxySettings> {
        // WinINet supplies no provenance for a differing field. Preserve it
        // literally even if it looks like an OS rewrite of the intended value.
        let mut target = bypass::for_write(self.previous.clone())?;
        if observed.flags != self.intended.flags {
            target.flags = observed.flags;
        }
        if observed.bypass != self.intended.bypass {
            target.bypass.clone_from(&observed.bypass);
        }
        if observed.auto_config_url != self.intended.auto_config_url {
            target.auto_config_url.clone_from(&observed.auto_config_url);
        }
        Ok(target)
    }

    // Even after removing our endpoint, an ambiguous field may belong to
    // another writer. Automatic retries must not overwrite it on the next tick.
    fn preserved_edit(&self) -> bool {
        matches!(&self.unverified, Some(Unverified::Mismatch(first))
            if first.server.is_some() && first.server == self.intended.server
                && !self.matches_endpoint(first) && first != &self.previous)
    }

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
    entry: Option<ProxyJournal>,
    state: ProxyOwnership,
    restore_on_drop: bool,
    preserved_edit: bool,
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
        let entry = match fs::File::open(&path) {
            Ok(file) => {
                let record: ProxyJournal = serde_json::from_reader(file)?;
                if record.connection != connection
                    || (record.state == ProxyOwnership::Owned && record.unverified.is_some())
                    || !matches!(
                        record.state,
                        ProxyOwnership::Pending
                            | ProxyOwnership::Owned
                            | ProxyOwnership::RestorePending
                    )
                {
                    return Err(Error::Invalid("proxy journal state or connection"));
                }
                Some(record)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let state = entry
            .as_ref()
            .map_or(ProxyOwnership::Unowned, |record| record.state);
        Ok(Self {
            backend,
            path,
            connection,
            entry,
            state,
            restore_on_drop: false,
            preserved_edit: false,
        })
    }

    #[must_use]
    pub fn ownership(&self) -> ProxyOwnership {
        self.state
    }

    /// A failed commit encountered a different writer or rolled back around
    /// ambiguous fields. Require explicit user consent before taking over again.
    #[must_use]
    pub fn requires_confirmation(&self) -> bool {
        self.state == ProxyOwnership::ExternallyChanged || self.preserved_edit
    }

    fn current(&self) -> Result<ProxySettings> {
        self.backend.query(self.connection.as_deref())
    }

    /// # Errors
    /// Propagates failures to query the live snapshot.
    pub fn status(&self) -> Result<SystemProxyStatus> {
        let current = self.current()?;
        let ownership = match &self.entry {
            Some(entry) if self.state == ProxyOwnership::Owned && current != entry.intended => {
                ProxyOwnership::ExternallyChanged
            }
            _ => self.state,
        };
        Ok(SystemProxyStatus {
            connection: self.connection.clone(),
            current,
            ownership,
        })
    }

    /// Commit intent before touching the OS. An uncertain failure immediately starts recovery.
    ///
    /// # Errors
    /// Refuses to overwrite an outstanding transaction. Propagates I/O and verification errors.
    pub fn enable(&mut self, intended: ProxySettings) -> Result<()> {
        let intended = bypass::for_write(intended)?;
        if let Some(record) = &self.entry {
            if self.state == ProxyOwnership::Owned
                && intended == record.intended
                && self.current()? == intended
            {
                return Ok(());
            }
            return Err(Error::Conflict(
                "recover or disable current proxy transaction first",
            ));
        }
        self.commit(ProxyJournal {
            connection: self.connection.clone(),
            previous: self.current()?,
            intended,
            replacing: None,
            unverified: Some(Unverified::AwaitingReadback),
            state: ProxyOwnership::Pending,
        })
    }

    /// Change an owned endpoint in one OS write, retaining the original snapshot.
    ///
    /// # Errors
    /// Refuses lost ownership. An uncertain write recovers either owned endpoint.
    pub fn replace_owned(&mut self, intended: ProxySettings) -> Result<()> {
        let intended = bypass::for_write(intended)?;
        let entry = self
            .entry
            .as_ref()
            .filter(|_| self.state == ProxyOwnership::Owned)
            .ok_or(Error::Conflict("proxy is not owned"))?;
        if entry.intended == intended {
            return self.enable(intended);
        }
        self.commit(ProxyJournal {
            connection: self.connection.clone(),
            previous: entry.previous.clone(),
            replacing: Some(entry.intended.clone()),
            unverified: Some(Unverified::AwaitingReadback),
            intended,
            state: ProxyOwnership::Pending,
        })
    }

    /// Transfer recovery responsibility to the next journal reader (e.g. a CLI
    /// command or a supervisor). Only committed transactions can be handed off.
    pub fn handoff(mut self) {
        if self.state == ProxyOwnership::Owned {
            self.restore_on_drop = false;
        }
    }

    fn commit(&mut self, mut entry: ProxyJournal) -> Result<()> {
        // Don't take ownership if we can't prepare a bounded restore write.
        if let Some(previous) = &entry.previous.bypass {
            normalize_bypass(previous)?;
        }
        entry.save(&self.path)?;
        self.preserved_edit = false;
        self.state = entry.state;
        // We haven't written anything yet. Even an exact match with our intended
        // settings at this point belongs to another writer.
        match self.current() {
            Ok(current) if &current == entry.replacing.as_ref().unwrap_or(&entry.previous) => {}
            Ok(_) => {
                self.relinquish(ProxyOwnership::ExternallyChanged)?;
                return Err(Error::Conflict("proxy changed before apply"));
            }
            Err(error) => {
                if entry.replacing.is_none() {
                    self.relinquish(ProxyOwnership::Unowned)?;
                } else if let Some(original) = &self.entry {
                    // No native call was made. Reinstate exact ownership of the
                    // old transaction instead of authorizing a selective undo.
                    original.save(&self.path)?;
                    self.state = original.state;
                }
                return Err(error);
            }
        }
        let result = (|| {
            self.backend
                .apply(self.connection.as_deref(), &entry.intended)?;
            let actual = self.current()?;
            if actual != entry.intended {
                entry.unverified = Some(Unverified::Mismatch(actual));
                return Err(Error::Verification("proxy apply"));
            }
            entry.unverified = None;
            entry.state = ProxyOwnership::Owned;
            entry.replacing = None;
            entry.save(&self.path)
        })();
        if let Err(error) = result {
            self.entry = Some(entry);
            self.recover()?;
            return Err(error);
        }
        self.state = entry.state;
        self.entry = Some(entry);
        self.restore_on_drop = true;
        Ok(())
    }

    fn relinquish(&mut self, state: ProxyOwnership) -> Result<ProxyOwnership> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        self.entry = None;
        self.state = state;
        Ok(state)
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
        self.restore_on_drop = false;
        let Some(entry) = &mut self.entry else {
            return Ok(self.state);
        };
        let retry = entry.state == ProxyOwnership::RestorePending;
        self.state = ProxyOwnership::RestorePending;
        entry.state = self.state;
        entry.save(&self.path)?;
        let outcome = Self::restore_snapshot(&mut self.backend, entry, retry, &self.path)?;
        self.preserved_edit = entry.preserved_edit();
        if outcome == ProxyOwnership::ExternallyChanged || self.preserved_edit {
            record()?;
        }
        Ok(self.relinquish(outcome)?)
    }

    fn restore_snapshot(
        backend: &mut B,
        entry: &mut ProxyJournal,
        retry: bool,
        path: &Path,
    ) -> Result<ProxyOwnership> {
        let connection = entry.connection.as_deref();
        let current = backend.query(connection)?;
        if current == entry.previous {
            return Ok(ProxyOwnership::Unowned);
        }
        // A crash or notification failure can leave the replayed value live.
        // An invalid legacy restore target must never block relinquishing an outside edit.
        let restore = bypass::for_write(entry.previous.clone());
        if retry && restore.as_ref().is_ok_and(|target| target == &current) {
            return Ok(ProxyOwnership::Unowned);
        }
        if let Some(Unverified::Mismatch(first)) = &entry.unverified
            && first != &current
        {
            // A later, different snapshot is evidence of a subsequent writer,
            // unless our selective restore succeeded before a crash or error.
            if retry
                && entry
                    .rollback_target(first)
                    .is_ok_and(|target| target == current)
            {
                return Ok(ProxyOwnership::Unowned);
            }
            return Ok(ProxyOwnership::ExternallyChanged);
        }
        if !entry.matches_endpoint(&current) {
            if entry.unverified.is_some()
                && entry.intended.server.is_some()
                && current.server == entry.intended.server
            {
                return Self::rollback_unverified(backend, entry, &current, path);
            }
            return Ok(ProxyOwnership::ExternallyChanged);
        }
        if entry.unverified.is_some() {
            // Recovery itself may be the first successful read after apply.
            // From this exact observation onward, a later edit is external.
            entry.unverified = None;
            entry.save(path)?;
        }
        let restore = restore?;
        backend.apply(connection, &restore)?;
        let actual = backend.query(connection)?;
        if actual == restore || actual == entry.previous {
            Ok(ProxyOwnership::Unowned)
        } else if entry.matches_endpoint(&actual)
            || (actual.server == current.server && actual.server != restore.server)
        {
            Err(Error::Verification("proxy restore"))
        } else {
            Ok(ProxyOwnership::ExternallyChanged)
        }
    }

    fn rollback_unverified(
        backend: &mut B,
        entry: &mut ProxyJournal,
        current: &ProxySettings,
        path: &Path,
    ) -> Result<ProxyOwnership> {
        if matches!(entry.unverified, Some(Unverified::AwaitingReadback)) {
            // A crash, failed notification or failed first query can leave the
            // first observation to recovery. Pin it before attempting any undo.
            entry.unverified = Some(Unverified::Mismatch(current.clone()));
            entry.save(path)?;
        }
        let target = entry.rollback_target(current)?;
        let connection = entry.connection.as_deref();
        if backend.query(connection)? != *current {
            return Err(Error::Conflict("proxy changed during rollback"));
        }
        if *current != target {
            backend.apply_changes(connection, current, &target)?;
            if backend.query(connection)? != target {
                return Err(Error::Verification("proxy rollback"));
            }
        }
        Ok(ProxyOwnership::Unowned)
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
        if self.restore_on_drop && self.recover().is_err() {
            tracing::warn!("proxy restoration incomplete, retry recovery on next start");
        }
    }
}

#[cfg(test)]
mod tests;
