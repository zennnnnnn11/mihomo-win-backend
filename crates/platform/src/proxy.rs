//! Per-connection proxy ownership. Serialize managers under the session mutex.
//! Use a different private journal file per connection, including the default LAN connection.

mod bypass;
mod wininet;
pub use bypass::normalize_bypass;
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
    state: ProxyOwnership,
}

impl ProxyJournal {
    fn matches_endpoint(&self, live: &ProxySettings) -> bool {
        live == &self.intended || self.replacing.as_ref() == Some(live)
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
        })
    }

    #[must_use]
    pub fn ownership(&self) -> ProxyOwnership {
        self.state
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
        self.state = entry.state;
        self.entry = Some(entry.clone());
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
                }
                return Err(error);
            }
        }
        let result = (|| {
            self.backend
                .apply(self.connection.as_deref(), &entry.intended)?;
            if self.current()? != entry.intended {
                return Err(Error::Verification("proxy apply"));
            }
            entry.state = ProxyOwnership::Owned;
            entry.replacing = None;
            entry.save(&self.path)
        })();
        if let Err(error) = result {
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
    /// automatic takeover before discarding evidence of an outside edit.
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
        let outcome = Self::restore_snapshot(&mut self.backend, entry, retry)?;
        if outcome == ProxyOwnership::ExternallyChanged {
            record()?;
        }
        Ok(self.relinquish(outcome)?)
    }

    fn restore_snapshot(
        backend: &mut B,
        entry: &ProxyJournal,
        retry: bool,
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
        if !entry.matches_endpoint(&current) {
            return Ok(ProxyOwnership::ExternallyChanged);
        }
        let restore = restore?;
        backend.apply(connection, &restore)?;
        let actual = backend.query(connection)?;
        if actual == restore || actual == entry.previous {
            Ok(ProxyOwnership::Unowned)
        } else if !entry.matches_endpoint(&actual) {
            Ok(ProxyOwnership::ExternallyChanged)
        } else {
            Err(Error::Verification("proxy restore"))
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
        if self.restore_on_drop && self.recover().is_err() {
            tracing::warn!("proxy restoration incomplete, retry recovery on next start");
        }
    }
}

#[cfg(test)]
mod tests;
