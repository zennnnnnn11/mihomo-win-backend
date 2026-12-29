//! Non-impersonating MSI actions. MSI owns service registration and payload files.
#![forbid(unsafe_code)]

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
    Provision,
    VerifyReady,
    Uninstall { purge: bool },
    Rollback,
    Commit,
}

fn parse<'a>(args: &'a [&str]) -> Result<(&'a str, Action<'a>)> {
    let [verb, id, rest @ ..] = args else {
        return Err("expected action and transaction ID".into());
    };
    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("invalid transaction ID".into());
    }
    let action = match (*verb, rest) {
        ("prepare-stop", ["install", sid]) => {
            pipe::validate_user_sid(sid)?;
            Action::Install(sid)
        }
        ("prepare-stop", ["maintain"]) => Action::Maintain,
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

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| "invalid Unicode"))
        .collect::<std::result::Result<_, _>>()?;
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let (id, action) = parse(&words)?;
    if pipe::current_user_sid()? != "S-1-5-18" {
        return Err("deferred LocalSystem action required".into());
    }
    let layout = Layout::resolve()?;
    match action {
        Action::Install(_) | Action::Maintain | Action::Uninstall { .. } => {
            Journal::prepare(&layout, id, action)
        }
        _ => Journal::resume(&layout, id, action),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Meridian provisioning failed: {error}");
            ExitCode::FAILURE
        }
    }
}
