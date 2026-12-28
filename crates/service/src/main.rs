//! `LocalSystem` SCM entry point and sole owner of the elevated core.

#![forbid(unsafe_code)]

use std::process::ExitCode;

// Keep the service's full dependency graph build-checked until SCM dispatch lands.
use {mihomo_config as _, mihomo_controller as _, mihomo_platform as _, mihomo_updater as _};

fn main() -> ExitCode {
    eprintln!(
        "mihomo-service (IPC v{}) has no SCM dispatcher yet",
        mihomo_contract::ipc::VERSION
    );
    ExitCode::FAILURE
}
