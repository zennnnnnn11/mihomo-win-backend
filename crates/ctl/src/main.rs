//! Headless backend client and VM test harness.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!(
        "mihomo-ctl (IPC v{}) has no commands yet",
        mihomo_backend::IPC_VERSION
    );
    ExitCode::FAILURE
}
