//! W-023 confines `AppContainer` enumeration to one-shot workers, including during a set.
use crate::diagnostics::failure;
use mihomo_contract::{
    ipc::{ErrorCode as Error, MAX_RESPONSE_FRAME_SIZE},
    windows::LoopbackStatus,
};
use mihomo_platform::{
    job::JobObject,
    loopback,
    process::{self, Child},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Mutex, OwnedMutexGuard},
    task::spawn_blocking,
    time::{self, Instant},
};

pub(crate) const COMMAND: &str = "--uwp-worker";
const INPUT: &str = "MIHOMO_UWP_REQUEST";
const TIMEOUT: Duration = Duration::from_secs(10);
const INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Operation {
    List,
    Set { sid: String, exempt: bool },
}

#[derive(Debug, Serialize, Deserialize)]
enum Reply {
    Entries(Vec<LoopbackStatus>),
    Applied,
    Denied,
    TooLarge,
}

fn parse_operation(input: &str) -> crate::Result<Operation> {
    if input.len() > 512 {
        return Err(crate::ServiceError::Usage);
    }
    let operation = serde_json::from_str(input).map_err(|_| crate::ServiceError::Usage)?;
    if let Operation::Set { sid, .. } = &operation
        && !sid.strip_prefix("S-1-15-2-").is_some_and(|tail| {
            tail.split('-')
                .all(|s| s.parse::<u32>().is_ok_and(|n| n.to_string() == s))
        })
    {
        return Err(crate::ServiceError::Usage);
    }
    Ok(operation)
}

// Serialize into bounded storage before writing even the first byte to stdout.
fn encode(reply: &Reply) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; MAX_RESPONSE_FRAME_SIZE];
    let mut remaining = bytes.as_mut_slice();
    if let Err(e) = serde_json::to_writer(&mut remaining, reply) {
        if e.io_error_kind() == Some(io::ErrorKind::WriteZero) {
            return Ok(serde_json::to_vec(&Reply::TooLarge)?);
        }
        return Err(e.into());
    }
    let len = MAX_RESPONSE_FRAME_SIZE - remaining.len();
    bytes.truncate(len);
    Ok(bytes)
}

// No policy loading, SCM dispatch, or client-supplied arguments. The parent
// resolves the connection's opaque ID. set_exempt rechecks the SID in this process.
pub(crate) fn worker() -> crate::Result<()> {
    let input = std::env::var(INPUT).map_err(|_| crate::ServiceError::Usage)?;
    let reply = match parse_operation(&input)? {
        Operation::List => Reply::Entries(loopback::list()?),
        Operation::Set { sid, exempt } => match loopback::set_exempt(&sid, exempt) {
            Ok(()) => Reply::Applied,
            Err(mihomo_platform::Error::Denied(_)) => Reply::Denied,
            Err(e) => return Err(e.into()),
        },
    };
    let bytes = encode(&reply)?;
    let mut out = io::stdout().lock();
    out.write_all(&bytes)?;
    Ok(out.flush()?)
}

fn read_output(reader: impl Read) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_RESPONSE_FRAME_SIZE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(failure("read worker output", Error::Internal))?;
    if bytes.len() > MAX_RESPONSE_FRAME_SIZE {
        return Err(Error::ResponseTooLarge);
    }
    Ok(bytes)
}

fn decode(bytes: &[u8], exit: Option<u32>) -> Result<Reply, Error> {
    match exit {
        None => return Err(Error::Timeout),
        Some(0) => {}
        Some(_) => return Err(Error::Internal),
    }
    match serde_json::from_slice(bytes).map_err(failure("decode worker output", Error::Internal))? {
        Reply::TooLarge => Err(Error::ResponseTooLarge),
        Reply::Denied => Err(Error::AccessDenied),
        reply => Ok(reply),
    }
}

fn collect(mut child: Child, deadline: Instant) -> Result<Reply, Error> {
    // Drain before waiting so a full pipe cannot deadlock a large enumeration.
    let bytes = read_output(child.stdout.take().ok_or(Error::Internal)?)?;
    let exit = child
        .wait(deadline.saturating_duration_since(Instant::now()))
        .map_err(failure("wait for worker", Error::Internal))?;
    decode(&bytes, exit)
}

// One gate for every connection, including reconnects. Pace sequential requests
// without making callers retry. Concurrent requests never queue more launches.
pub(super) struct Workers {
    next: Arc<Mutex<Instant>>,
}

impl Default for Workers {
    fn default() -> Self {
        Self {
            next: Arc::new(Mutex::new(Instant::now())),
        }
    }
}

impl Workers {
    async fn acquire(&self) -> Result<OwnedMutexGuard<Instant>, Error> {
        let mut slot = self
            .next
            .clone()
            .try_lock_owned()
            .map_err(|_| Error::Busy)?;
        if *slot > Instant::now() {
            time::sleep_until(*slot).await;
        }
        *slot = Instant::now() + INTERVAL;
        Ok(slot)
    }

    async fn call(&self, operation: Operation) -> Result<Reply, Error> {
        let slot = self.acquire().await?;
        let input = serde_json::to_string(&operation)
            .map_err(failure("encode worker request", Error::Internal))?;
        let deadline = Instant::now() + TIMEOUT;
        time::timeout_at(deadline, async move {
            // Keep the slot even if cancellation races a blocking CreateProcessW.
            let (_slot, job, child) = spawn_blocking(move || {
                if Instant::now() >= deadline {
                    return Err(Error::Timeout);
                }
                let job =
                    JobObject::new().map_err(failure("create worker job", Error::Internal))?;
                let env = BTreeMap::from([(INPUT.into(), input)]);
                let child = process::spawn_worker(&job, COMMAND, &env)
                    .map_err(failure("launch worker", Error::Internal))?;
                Ok::<_, Error>((slot, job, child))
            })
            .await
            .map_err(failure("join worker launch", Error::Internal))??;
            // The async owner retains the only job handle. Timeout or cancellation
            // kills the writer and unblocks a pending synchronous stdout read.
            let result = spawn_blocking(move || collect(child, deadline))
                .await
                .map_err(failure("join worker output", Error::Internal))?;
            drop(job);
            result
        })
        .await
        .map_err(failure("worker deadline", Error::Timeout))?
    }

    pub(super) async fn list(&self) -> Result<Vec<LoopbackStatus>, Error> {
        match self.call(Operation::List).await? {
            Reply::Entries(entries) => Ok(entries),
            _ => Err(Error::Internal),
        }
    }

    pub(super) async fn set(&self, sid: String, exempt: bool) -> Result<(), Error> {
        match self.call(Operation::Set { sid, exempt }).await? {
            Reply::Applied => Ok(()),
            _ => Err(Error::Internal),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_command_and_typed_input_only() {
        for args in [
            vec![COMMAND.into(), "list".into()],
            vec![COMMAND.into(), "--policy".into(), "file".into()],
        ] {
            assert!(matches!(
                crate::scm::execute(&args),
                Err(crate::ServiceError::Usage)
            ));
        }
        for op in [
            Operation::List,
            Operation::Set {
                sid: "S-1-15-2-1-4294967295".into(),
                exempt: false,
            },
        ] {
            let input = serde_json::to_string(&op).unwrap();
            assert_eq!(parse_operation(&input).unwrap(), op);
        }
        for input in [
            "",
            "null",
            r#""Other""#,
            r#"{"Set":{"sid":"S-1-15-2-42","exempt":true,"extra":1}}"#,
            r#"{"Set":{"sid":"S-1-5-18","exempt":true}}"#,
            r#"{"Set":{"sid":"S-1-15-2-","exempt":true}}"#,
            r#"{"Set":{"sid":"S-1-15-2-01","exempt":true}}"#,
            &format!(r#""List"{}"#, " ".repeat(512)),
        ] {
            assert!(parse_operation(input).is_err());
        }
    }

    #[test]
    fn reply_requires_one_complete_document_and_successful_exit() {
        let applied = encode(&Reply::Applied).unwrap();
        assert!(matches!(decode(&applied, Some(0)), Ok(Reply::Applied)));
        assert_eq!(decode(&applied, None).unwrap_err(), Error::Timeout);
        assert_eq!(decode(&applied, Some(1)).unwrap_err(), Error::Internal);
        assert_eq!(
            decode(&encode(&Reply::Denied).unwrap(), Some(0)).unwrap_err(),
            Error::AccessDenied
        );
        for invalid in [&[][..], b"{", b"null", br#""Applied""Applied""#, &[0xff]] {
            assert_eq!(decode(invalid, Some(0)).unwrap_err(), Error::Internal);
        }
    }

    #[test]
    fn both_ends_bound_json_in_bytes_before_dispatch() {
        let entries = |display_name| {
            Reply::Entries(vec![LoopbackStatus {
                app_container_sid: "S-1-15-2-42".into(),
                display_name,
                exempt: false,
            }])
        };
        let mut name = "应用".to_owned();
        let overhead = encode(&entries(name.clone())).unwrap().len();
        name.push_str(&"x".repeat(MAX_RESPONSE_FRAME_SIZE - overhead));
        let mut data = encode(&entries(name.clone())).unwrap();
        assert_eq!(data.len(), MAX_RESPONSE_FRAME_SIZE);
        let bytes = read_output(data.as_slice()).unwrap();
        let Reply::Entries(decoded) = decode(&bytes, Some(0)).unwrap() else {
            panic!("expected an enumeration");
        };
        assert_eq!(decoded[0].display_name, name);
        data.push(b' ');
        assert_eq!(
            read_output(data.as_slice()).unwrap_err(),
            Error::ResponseTooLarge
        );
        name.push('x');
        let overflow = encode(&entries(name)).unwrap();
        assert_eq!(
            decode(&overflow, Some(0)).unwrap_err(),
            Error::ResponseTooLarge
        );
    }

    #[tokio::test(start_paused = true)]
    async fn serialized_and_paced_even_after_early_failure() {
        let workers = Workers::default();
        let start = Instant::now();
        let slot = workers.acquire().await.unwrap();
        assert_eq!(workers.acquire().await.unwrap_err(), Error::Busy);
        drop(slot);
        for _ in 1..100 {
            drop(workers.acquire().await.unwrap());
        }
        assert_eq!(start.elapsed(), INTERVAL * 99);
    }
}
