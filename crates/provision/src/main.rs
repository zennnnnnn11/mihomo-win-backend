//! Non-impersonating MSI actions. MSI owns service registration and payload files.
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod layout;
mod transaction;

use layout::Layout;
use mihomo_platform::pipe;
use std::{env, process::ExitCode};
use transaction::Journal;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action<'a> {
    Install(&'a str),
    Maintain,
    Handoff,
    UndoHandoff,
    FinishHandoff,
    Provision,
    VerifyReady,
    Uninstall { purge: bool },
    Rollback,
    Commit,
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn parse<'a>(args: &'a [&str]) -> Result<(&'a str, Action<'a>)> {
    let [verb, id, rest @ ..] = args else {
        return Err("expected action and transaction ID".into());
    };
    if !valid_id(id) {
        return Err("invalid transaction ID".into());
    }
    let action = match (*verb, rest) {
        ("prepare-stop", ["install", sid]) => {
            // An empty quoted argument selects the physical console. A supplied
            // SID is only an additional expectation, never an identity source.
            if !sid.is_empty() {
                pipe::validate_user_sid(sid)?;
            }
            Action::Install(sid)
        }
        ("prepare-stop", ["maintain"]) => Action::Maintain,
        ("prepare-stop", ["handoff"]) => Action::Handoff,
        ("rollback", ["handoff"]) => Action::UndoHandoff,
        ("commit", ["handoff"]) => Action::FinishHandoff,
        ("provision", []) => Action::Provision,
        ("verify-ready", []) => Action::VerifyReady,
        ("uninstall", []) => Action::Uninstall { purge: false },
        ("uninstall", ["--purge"]) => Action::Uninstall { purge: true },
        ("rollback", []) => Action::Rollback,
        ("commit", []) => Action::Commit,
        _ => return Err("invalid provisioning arguments".into()),
    };
    Ok((id, action))
}

fn run(phase: &mut &str) -> Result<()> {
    let args: Vec<_> = env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| "invalid Unicode"))
        .collect::<std::result::Result<_, _>>()?;
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let (id, action) = parse(&words)?;
    if pipe::current_user_sid()? != "S-1-5-18" {
        return Err("deferred LocalSystem action required".into());
    }
    *phase = match action {
        Action::Install(_) => "install",
        Action::Maintain => "maintenance",
        Action::Handoff => "handoff",
        Action::Provision => "publication",
        Action::VerifyReady => "readiness",
        Action::Uninstall { .. } => "uninstall",
        Action::Rollback | Action::UndoHandoff => "rollback",
        Action::Commit | Action::FinishHandoff => "commit",
    };
    let layout = Layout::resolve()?;
    match action {
        Action::Install(_) | Action::Handoff | Action::Maintain | Action::Uninstall { .. } => {
            Journal::prepare(&layout, id, action)
        }
        _ => Journal::resume(&layout, id, action),
    }
}

fn main() -> ExitCode {
    let mut phase = "initialization";
    match run(&mut phase) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Serde errors can quote arbitrary keys or values from private state.
            let reason = if error.is::<serde_json::Error>() {
                "invalid installation metadata".to_owned()
            } else {
                error.to_string()
            };
            let message = format!("Meridian {phase} failed: {reason}");
            mihomo_platform::report_provisioning_failure(&message);
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
