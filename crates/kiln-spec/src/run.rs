use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::Duration;

use kiln_action::coord::slot_count;
use kiln_action::log::{Event, Log};
use kiln_action::services::store_root;

use crate::load;
use crate::plan::{Kind, cargo_args};
use crate::state::{Dir, claim_runner_slot, disk_cap_bytes, evict};

const POLL: Duration = Duration::from_millis(200);
const WATCH_EVERY: u32 = 10;

pub fn enabled() -> bool {
    std::env::var("KILN_SPECULATE").map_or(true, |v| v != "off")
}

/// Runs the kinds one after another in a private target directory, at background priority.
/// A skip is not an error: the agent's own call does the work then.
pub fn run(kinds: &[Kind], user: &[OsString]) -> ExitCode {
    let Ok(store) = store_root() else {
        return ExitCode::SUCCESS;
    };
    let log = Log::new(Some(&store));
    let skip = |why: &str| {
        log.event(Event::SpecSkip, "-", &why);
        ExitCode::SUCCESS
    };
    if !enabled() {
        return skip("off");
    }
    let Ok(cwd) = std::env::current_dir().and_then(|c| c.canonicalize()) else {
        return skip("no-cwd");
    };
    let Ok(dir) = Dir::open(&store, &cwd) else {
        return skip("no-state");
    };
    let Ok(Some(lock)) = dir.claim() else {
        return skip("run-live");
    };
    if slot_count() < 2 {
        return skip("one-slot");
    }
    let Ok(Some(_runner)) = claim_runner_slot(&store, 2) else {
        return skip("runners-busy");
    };
    let limit = load::limit();
    if !load::may_start(limit) {
        return skip("load");
    }
    // Best effort: the time only orders the eviction of private directories.
    let _ = lock.set_modified(std::time::SystemTime::now());
    evict(&store, &dir.path, disk_cap_bytes());
    lower_priority();
    // korsai-ignore[silent-error]: a pre-run is optional, and the file only lets a cancel stop it early
    let _ = dir.write_pids(std::process::id(), None);
    for kind in kinds {
        let verdict = run_kind(&dir, *kind, user, limit);
        log.event(Event::SpecRun, kind.name(), &format_args!("{verdict}"));
        if verdict != "exit=0" {
            break;
        }
    }
    let _ = std::fs::remove_file(dir.path.join("pids"));
    ExitCode::SUCCESS
}

fn run_kind(dir: &Dir, kind: Kind, user: &[OsString], limit: f64) -> String {
    let Ok(kiln) = std::env::current_exe() else {
        return "no-exe".to_owned();
    };
    let mut cmd = Command::new("cargo");
    cmd.args(cargo_args(kind, user))
        .env("RUSTC_WRAPPER", kiln)
        .env("CARGO_TARGET_DIR", dir.target(kind.name()))
        .env("CARGO_INCREMENTAL", "0")
        .env("KILN_SPECULATIVE", "1")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let Ok(mut child) = cmd.spawn() else {
        return "no-cargo".to_owned();
    };
    // Best effort: without the file a cancel cannot stop the child early.
    let _ = dir.write_pids(std::process::id(), Some(child.id()));
    let verdict = wait(&mut child, limit);
    // korsai-ignore[silent-error]: a pre-run is optional, and the file only lets a cancel stop it early
    let _ = dir.write_pids(std::process::id(), None);
    verdict
}

/// The runner lowers its own priority, and Cargo with the compilers inherits it. A wrapper
/// binary such as `taskpolicy -b cargo` would strip the `DYLD_*` variables from the environment of
/// Cargo, so the key of its compiles would differ from the key of the agent's own calls.
fn lower_priority() {
    // Best effort: a runner with normal priority is only less polite.
    let _ = rustix::process::nice(19);
    let pid = std::process::id().to_string();
    // korsai-ignore[silent-error]: a runner with normal priority is only less polite
    let _ = Command::new("/usr/bin/taskpolicy")
        .args(["-b", "-p", &pid])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn wait(child: &mut Child, limit: f64) -> String {
    let mut ticks = 0u32;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return status
                    .code()
                    .map_or_else(|| "signal".to_owned(), |c| format!("exit={c}"));
            }
            Ok(None) => {}
            Err(_) => return "wait-error".to_owned(),
        }
        ticks += 1;
        if ticks.is_multiple_of(WATCH_EVERY) && load::overloaded(limit) {
            crate::cancel::kill_group(i32::try_from(child.id()).unwrap_or(0));
            // Harmless: the child has ended, and the call only reaps it.
            let _ = child.wait();
            return "overloaded".to_owned();
        }
        thread::sleep(POLL);
    }
}
