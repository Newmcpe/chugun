//! Speculative pre-runs of the Cargo command that an agent is likely to run next. A pre-run is
//! an ordinary Cargo call under the kiln wrapper, with a private target directory, at background
//! priority, in the compile slots that the wrapper already counts.

mod cancel;
mod load;
mod plan;
#[cfg(test)]
mod proofs;
mod run;
mod state;

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};

use kiln_action::services::store_root;

pub(crate) use plan::Kind;

/// Starts the pre-runs that follow `command`, detached from the caller. A failure to start
/// one is not an error: the pre-run is only an optimization.
pub fn launch(command: &str, user: &[OsString]) {
    let kinds = Kind::after(command);
    if kinds.is_empty() || !run::enabled() {
        return;
    }
    // Best effort: without a path to itself, kiln starts no pre-run.
    let Ok(kiln) = std::env::current_exe() else {
        return;
    };
    let names: Vec<&str> = kinds.iter().map(|k| k.name()).collect();
    // korsai-ignore[silent-error]: a pre-run is optional, so a failed start changes nothing
    let _ = Command::new(kiln)
        .args(["spec", "run", "--kinds", &names.join(","), "--"])
        .args(user)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
}

/// Stops the live pre-runs of the current worktree. A real command calls it before it runs, so
/// a pre-run never holds a flight lock or a slot that the real command needs.
pub fn cancel_here() {
    let here = store_root()
        .ok()
        .zip(std::env::current_dir().and_then(|c| c.canonicalize()).ok());
    if let Some((store, cwd)) = here
        && let Ok(dir) = state::Dir::open(&store, &cwd)
    {
        cancel::cancel(&store, Some(&dir));
    }
}

/// `kiln spec run|cancel`.
pub fn main(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("run") => run_command(&args[1..]),
        Some("cancel") => cancel_command(&args[1..]),
        _ => {
            eprintln!("usage: kiln spec cancel [--all]");
            ExitCode::from(2)
        }
    }
}

fn run_command(args: &[String]) -> ExitCode {
    let (Some("--kinds"), Some(list)) = (
        args.first().map(String::as_str),
        args.get(1).map(String::as_str),
    ) else {
        return ExitCode::from(2);
    };
    let kinds: Option<Vec<Kind>> = list.split(',').map(Kind::parse).collect();
    let Some(kinds) = kinds else {
        return ExitCode::from(2);
    };
    let user: Vec<OsString> = args.iter().skip(3).map(OsString::from).collect();
    run::run(&kinds, &user)
}

fn cancel_command(args: &[String]) -> ExitCode {
    let Ok(store) = store_root() else {
        return ExitCode::FAILURE;
    };
    let all = args.iter().any(|a| a == "--all");
    let here = std::env::current_dir()
        .and_then(|c| c.canonicalize())
        .ok()
        .and_then(|cwd| state::Dir::open(&store, &cwd).ok());
    let only = if all { None } else { here.as_ref() };
    if !all && only.is_none() {
        return ExitCode::FAILURE;
    }
    let stopped = cancel::cancel(&store, only);
    println!("stopped {stopped} pre-run(s)");
    ExitCode::SUCCESS
}
