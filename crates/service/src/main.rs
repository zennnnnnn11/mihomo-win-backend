//! `LocalSystem` SCM dispatcher and foreground diagnostics.
#![forbid(unsafe_code)]

use std::process::ExitCode;
fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .try_init();
    match mihomo_service::scm::execute(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error=%e,"service command failed");
            ExitCode::FAILURE
        }
    }
}
