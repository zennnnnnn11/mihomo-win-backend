//! Live anonymous pipes are synchronous. Each has its own reader, independent
//! of Tokio, the other pipe and the speed of the tracing sink.
use std::{
    collections::VecDeque,
    io::{self, Read},
    sync::Mutex,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use super::{Failure, Result};
use crate::diagnostics::{failure, report};

const PREFIX: usize = 1024;
const HISTORY: usize = 8;

#[derive(Debug, PartialEq, Eq)]
enum Signal {
    Panic,
    Fatal,
    Bind,
    Access,
    Configuration,
    Error,
    Warning,
}

// The text can include entire profiles, URLs, access tokens and arbitrary
// attacker-controlled strings. Only emit allowlisted, fixed-size observations.
fn classify(text: &str) -> Option<Signal> {
    if text.starts_with("panic:") {
        return Some(Signal::Panic);
    }
    if text.contains("address already in use")
        || text.contains("Only one usage of each socket address")
    {
        Some(Signal::Bind)
    } else if text.contains("permission denied") || text.contains("Access is denied") {
        Some(Signal::Access)
    } else if text.contains("Parse config error") || text.contains("yaml:") {
        Some(Signal::Configuration)
    } else if text.starts_with("fatal error:") || text.contains("level=fatal") {
        Some(Signal::Fatal)
    } else if text.contains("level=error") {
        Some(Signal::Error)
    } else if text.contains("level=warning") {
        Some(Signal::Warning)
    } else {
        None
    }
}

#[derive(Debug, Default)]
struct Summary {
    bytes: u64,
    lines: u64,
    truncated: u64,
    invalid_prefixes: u64,
    recent: VecDeque<Signal>,
}

impl Summary {
    fn record(&mut self, prefix: &[u8], truncated: bool) {
        self.lines = self.lines.saturating_add(1);
        self.truncated = self.truncated.saturating_add(u64::from(truncated));
        let text = std::str::from_utf8(prefix).unwrap_or_else(|e| {
            self.invalid_prefixes = self.invalid_prefixes.saturating_add(1);
            std::str::from_utf8(&prefix[..e.valid_up_to()]).unwrap_or_default()
        });
        if let Some(signal) = classify(text) {
            if self.recent.len() == HISTORY {
                self.recent.pop_front();
            }
            self.recent.push_back(signal);
        }
    }
}

fn drain(mut reader: impl Read) -> (Summary, io::Result<()>) {
    let mut summary = Summary::default();
    let mut buf = [0; 8192];
    let mut prefix = Vec::with_capacity(PREFIX);
    let mut truncated = false;
    let result = loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => break Ok(()),
            Err(e) => break Err(e),
        };
        summary.bytes = summary.bytes.saturating_add(n as u64);
        for piece in buf[..n].split_inclusive(|b| *b == b'\n') {
            let line = piece.strip_suffix(b"\n").unwrap_or(piece);
            let keep = line.len().min(PREFIX - prefix.len());
            prefix.extend_from_slice(&line[..keep]);
            truncated |= keep != line.len();
            if piece.len() != line.len() {
                summary.record(&prefix, truncated);
                prefix.clear();
                truncated = false;
            }
        }
    };
    if !prefix.is_empty() {
        summary.record(&prefix, truncated);
    }
    (summary, result)
}

struct Reader {
    stream: &'static str,
    task: JoinHandle<(Summary, io::Result<()>)>,
}

#[derive(Default)]
pub(super) struct Readers(Mutex<Vec<Reader>>);

impl Readers {
    pub(super) fn start<R: Read + Send + 'static>(
        &mut self,
        stdout: Option<R>,
        stderr: Option<R>,
    ) -> Result<()> {
        let readers = self
            .0
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (stream, file) in [("stdout", stdout), ("stderr", stderr)] {
            let file = file.ok_or_else(|| {
                tracing::warn!(stream, "live core pipe missing");
                Failure::Spawn
            })?;
            let task = thread::Builder::new()
                .name(format!("core-{stream}"))
                .spawn(move || drain(file))
                .map_err(failure("start output reader", Failure::Spawn))?;
            readers.push(Reader { stream, task });
        }
        Ok(())
    }

    // Only after job drain. Never block a restart indefinitely on a stray writer.
    // Failed stops retain the handles so the next stop can retry the barrier.
    pub(super) fn finish(&self, pid: u32, deadline: Instant) -> Result<()> {
        let mut readers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while readers.iter().any(|r| !r.task.is_finished()) {
            if Instant::now() >= deadline {
                tracing::warn!(pid, "core output drain timed out");
                return Err(Failure::StopTimeout);
            }
            thread::sleep(Duration::from_millis(1));
        }
        for Reader { stream, task } in readers.drain(..) {
            if let Ok((summary, result)) = task.join() {
                if let Err(e) = result {
                    report(stream, &e);
                }
                tracing::info!(pid, stream, ?summary, "core output summary");
            } else {
                tracing::warn!(pid, stream, "core output reader failed");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn split_lines_invalid_bytes_and_eof_never_emit_child_text() {
        let first = b"\xff\xfe\nlevel=er";
        let second = b"ror password=private\r\npanic: token=private";
        let (summary, result) = drain(first.as_slice().chain(second.as_slice()));
        assert!(result.is_ok());
        assert_eq!(summary.bytes, (first.len() + second.len()) as u64);
        assert_eq!(summary.lines, 3);
        assert_eq!(summary.truncated, 0);
        assert_eq!(summary.invalid_prefixes, 1);
        assert_eq!(summary.recent, [Signal::Error, Signal::Panic]);
        assert!(!format!("{summary:?}").contains("private"));
    }

    #[test]
    fn discards_oversized_line_suffix_and_keeps_draining_after_history_fills() {
        let flood = io::repeat(b'x').take(8 << 20);
        let warnings = b"level=warning\n".repeat(10_000);
        let next = b"panic: hidden\nlevel=fatal\n";
        let (summary, result) = drain(warnings.as_slice().chain(flood).chain(next.as_slice()));
        assert!(result.is_ok());
        assert_eq!(summary.lines, 10_002);
        assert_eq!(summary.truncated, 1);
        assert_eq!(summary.recent.len(), HISTORY);
        assert_eq!(summary.recent.back(), Some(&Signal::Fatal));
        assert!(!summary.recent.contains(&Signal::Panic));
        assert!(format!("{summary:?}").len() < 256);
        let (last, _) = drain(io::repeat(0xff).take(PREFIX as u64 + 1));
        assert_eq!((last.lines, last.truncated), (1, 1));
    }

    #[test]
    fn both_pipes_drain_independently_and_stop_can_retry() -> io::Result<()> {
        let (out, mut write_out) = io::pipe()?;
        let (err, mut write_err) = io::pipe()?;
        let mut readers = Readers::default();
        readers.start(Some(out), Some(err)).unwrap();
        assert_eq!(readers.finish(1, Instant::now()), Err(Failure::StopTimeout));
        // Keep stdout open and idle until a full stderr flood has drained.
        let writer = thread::spawn(move || -> io::Result<()> {
            io::copy(&mut io::repeat(0xff).take(1 << 20), &mut write_err)?;
            io::copy(&mut io::repeat(b'z').take(1 << 20), &mut write_out)?;
            write_out.write_all(b"\nlevel=error\n")
        });
        readers
            .finish(1, Instant::now() + Duration::from_secs(5))
            .unwrap();
        writer.join().unwrap()?;
        assert!(readers.0.lock().unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn partial_reader_setup_can_be_drained() {
        let mut readers = Readers::default();
        assert_eq!(readers.start(Some(io::empty()), None), Err(Failure::Spawn));
        assert!(
            readers
                .finish(1, Instant::now() + Duration::from_secs(2))
                .is_ok()
        );
        assert!(readers.0.lock().unwrap().is_empty());
    }

    #[test]
    fn interrupted_reads_retry_and_errors_retain_only_the_summary() {
        struct Fault(bool);
        impl Read for Fault {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                if std::mem::take(&mut self.0) {
                    Err(io::ErrorKind::Interrupted.into())
                } else {
                    Err(io::Error::other("private"))
                }
            }
        }
        let (summary, result) = drain(b"yaml: private".as_slice().chain(Fault(true)));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Other);
        assert_eq!(summary.recent, [Signal::Configuration]);
        assert!(!format!("{summary:?}").contains("private"));
    }
}
