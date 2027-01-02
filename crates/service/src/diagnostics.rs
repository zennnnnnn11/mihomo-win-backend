//! Only static operation names, closed categories and numeric status codes
//! cross this boundary. Even an `io::Error` may wrap a path or credentials.
use std::{error::Error, io};

use mihomo_config::ConfigError;
use mihomo_controller::ControllerError;
use mihomo_platform::Error as PlatformError;

pub(crate) fn failure<E: Error + 'static, T>(
    operation: &'static str,
    public: T,
) -> impl FnOnce(E) -> T {
    move |error| {
        report(operation, &error);
        public
    }
}

pub(crate) fn report(operation: &'static str, error: &(dyn Error + 'static)) {
    let mut cause = Some(error);
    let mut category = "operation";
    let mut kind = None;
    let mut os_code = None;
    let mut hresult = None;
    let mut http_status = None;
    // Bounded even for custom error sources. io::Error::source can skip
    // the first wrapped error, including our controller's platform error.
    for _ in 0..8 {
        let Some(err) = cause else { break };
        if let Some(e) = err.downcast_ref::<io::Error>() {
            kind = Some(e.kind());
            os_code = e.raw_os_error();
            cause = e.get_ref().map(|inner| inner as &dyn Error);
            continue;
        }
        if let Some(e) = err.downcast_ref::<PlatformError>() {
            category = match e {
                PlatformError::Windows(win) => {
                    hresult = Some(win.code().0.cast_unsigned());
                    "windows"
                }
                // Transparent wrappers delegate source() past the I/O error.
                PlatformError::Io(inner) => {
                    category = "io";
                    cause = Some(inner);
                    continue;
                }
                PlatformError::InactiveSession | PlatformError::Denied(_) => "denied",
                PlatformError::Verification(_) => "verification",
                PlatformError::Timeout(_) => "timeout",
                PlatformError::Conflict(_) => "conflict",
                PlatformError::Invalid(_) => "invalid",
                PlatformError::Journal(_) => "journal",
                PlatformError::TooLarge(_) => "size",
            };
        } else if let Some(e) = err.downcast_ref::<ConfigError>() {
            category = match e {
                ConfigError::InvalidYaml => "yaml",
                ConfigError::InvalidRegex { .. } => "regex",
                ConfigError::Policy(_) => "policy",
                ConfigError::TooLarge => "size",
                ConfigError::Encoding => "encoding",
                _ => "config",
            };
        } else if let Some(e) = err.downcast_ref::<ControllerError>() {
            category = match e {
                ControllerError::Status(code) => {
                    http_status = Some(code.as_u16());
                    "http status"
                }
                ControllerError::Connect(_) => "connect",
                ControllerError::Timeout => "timeout",
                ControllerError::Http(_) => "http",
                ControllerError::TooLarge => "size",
                ControllerError::InvalidResponse => "response",
                ControllerError::InvalidRequest => "request",
                ControllerError::DelayUnavailable => "delay",
            };
        } else if let Some(join) = err.downcast_ref::<tokio::task::JoinError>() {
            category = if join.is_cancelled() {
                "cancelled"
            } else {
                "task panic"
            };
        } else if err.is::<tokio::time::error::Elapsed>() {
            category = "timeout";
        }
        cause = err.source();
    }
    tracing::warn!(
        operation,
        category,
        ?kind,
        os_code,
        hresult,
        http_status,
        "service operation failed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn reports_context_and_codes_without_formatting_error_payloads() {
        let output = Log::default();
        let writer = output.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        // Keep both dispatchers registered. With a single scoped dispatcher,
        // tracing-core can cache "never" when a parallel test first logs this
        // callsite on a thread without our capture subscriber.
        let _other = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
        tracing::subscriber::with_default(subscriber, || {
            let nested = ControllerError::Connect(io::Error::other(PlatformError::Io(
                io::Error::from_raw_os_error(12345),
            )));
            report("controller connect", &nested);
            report(
                "compile",
                &ConfigError::InvalidRegex {
                    location: "private-regex".into(),
                },
            );
            report("open", &io::Error::other(r"C:\private\password: secret"));
        });
        let bytes = output.0.lock().unwrap();
        let logs = String::from_utf8_lossy(&bytes);
        assert!(logs.contains("controller connect") && logs.contains("12345"));
        assert!(logs.contains("regex"));
        assert!(!logs.contains("private") && !logs.contains("secret"));
    }
}
