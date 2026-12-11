use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::allowlist::Allowlist;
use crate::args::{self, Unit};
use crate::error::{Context, Result};
use crate::hit;
use crate::key::{self, Inputs, Prepared};
use crate::log::Log;
use crate::publish::{self, Miss, Published};
use crate::roots::{Roots, absolute};
use crate::run;
use crate::services::Services;
use crate::session::Session;
use crate::snapshot::{Snapshot, now_ns};
use crate::toolchain::Toolchain;

enum Outcome {
    Exit(i32),
    Passthrough(String),
}

/// True when Cargo invoked us as `RUSTC_WRAPPER`: the first argument is a rustc path,
/// or a workspace wrapper followed by a rustc path.
#[must_use]
pub fn is_wrapper_invocation(args: &[OsString]) -> bool {
    let rustc_like = |a: Option<&OsString>| {
        a.and_then(|a| Path::new(a).file_name())
            .and_then(OsStr::to_str)
            .is_some_and(|n| n.starts_with("rustc"))
    };
    rustc_like(args.first()) || (args.len() > 1 && rustc_like(args.get(1)))
}

/// Entry point as `RUSTC_WRAPPER`. `args[0]` is the rustc path.
/// Any internal error before rustc starts leads to plain rustc, never to a failed build.
pub fn main(args: &[OsString]) -> ExitCode {
    let rustc = &args[0];
    let rest = &args[1..];
    let attempt = panic::catch_unwind(AssertUnwindSafe(|| attempt(rustc, rest)));
    let log = Services::open().map_or_else(|_| Log::new(None), |s| s.log());
    match attempt {
        Ok(Ok(Outcome::Exit(code))) => exit_code(code),
        Ok(Ok(Outcome::Passthrough(reason))) => {
            log.event("passthrough", &crate_name(rest), &reason);
            exec_plain(rustc, rest)
        }
        Ok(Err(e)) => {
            log.event("fallback", &crate_name(rest), &format!("error: {e}"));
            exec_plain(rustc, rest)
        }
        Err(_) => {
            log.event("fallback", &crate_name(rest), "error: panic");
            exec_plain(rustc, rest)
        }
    }
}

fn exit_code(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code & 0xff).unwrap_or(1))
}

fn exec_plain(rustc: &OsString, rest: &[OsString]) -> ExitCode {
    let err = Command::new(rustc).args(rest).exec();
    eprintln!("kiln: cannot run {}: {err}", Path::new(rustc).display());
    ExitCode::from(1)
}

fn crate_name(rest: &[OsString]) -> String {
    rest.windows(2)
        .find(|w| w[0] == "--crate-name")
        .map_or_else(|| "-".into(), |w| w[1].to_string_lossy().into_owned())
}

fn attempt(rustc: &OsString, rest: &[OsString]) -> Result<Outcome> {
    if let Some(passthrough) = nested_wrapper(rustc) {
        return Ok(passthrough);
    }
    let unit = match args::classify(rest) {
        Ok(unit) => unit,
        Err(reason) => return Ok(Outcome::Passthrough(reason)),
    };
    let services = Services::open()?;
    let toolchain = Toolchain::probe(rustc, &services.probe_dir())?;
    let cwd = std::env::current_dir().context("current directory")?;
    let cargo_home = cargo_home();
    let out_dir = absolute(&cwd, &unit.out_dir);
    let roots = Roots::new(
        &cwd,
        pwd_alias(&cwd),
        Some(&out_dir),
        cargo_home.clone(),
        &toolchain.sysroot,
    );
    let allowlist = Allowlist::load(&cwd, cargo_home.clone())?;
    let depinfo_flag = toolchain.unstable_flags
        && std::env::var_os("KILN_BINARY_DEP_DEPINFO").is_some_and(|v| v == "1");
    let inputs = Inputs {
        unit: &unit,
        toolchain: &toolchain,
        roots: &roots,
        cache: &services.digests,
        env_hasher: &services.env_hasher,
        allowlist: &allowlist,
        cwd: &cwd,
        binary_dep_depinfo: depinfo_flag,
    };
    let prepared = match key::derive(&inputs) {
        Ok(p) => p,
        Err(reason) => return Ok(Outcome::Passthrough(reason)),
    };
    let session = Session {
        services: &services,
        unit: &unit,
        roots: &roots,
        toolchain: &toolchain,
        cwd: &cwd,
        cargo_home: cargo_home.as_deref(),
        out_dir,
    };
    if let Some(code) = hit::try_hit(&session, &prepared.k1)? {
        services
            .log()
            .event("hit", &unit.crate_name, &prepared.k1.to_hex());
        return Ok(Outcome::Exit(code));
    }
    run_and_publish(&session, rustc, rest, &prepared, depinfo_flag)
}

fn nested_wrapper(rustc: &OsString) -> Option<Outcome> {
    let name = Path::new(rustc).file_name()?.to_str()?;
    (!name.starts_with("rustc")).then(|| Outcome::Passthrough("nested wrapper".into()))
}

fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cargo")))
}

fn pwd_alias(cwd: &Path) -> Option<PathBuf> {
    let pwd = PathBuf::from(std::env::var_os("PWD")?);
    (pwd != cwd && pwd.canonicalize().ok().as_deref() == Some(cwd)).then_some(pwd)
}

fn run_and_publish(
    s: &Session<'_>,
    rustc: &OsString,
    rest: &[OsString],
    prepared: &Prepared,
    depinfo_flag: bool,
) -> Result<Outcome> {
    let mut snapshot = Snapshot::default();
    for file in &prepared.known_files {
        snapshot.record(file);
    }
    let mut run_args = rest.to_vec();
    if depinfo_flag {
        run_args.push("-Zbinary-dep-depinfo".into());
    }
    let run_start_ns = now_ns();
    let run = run::tee(rustc, &run_args).context("start rustc")?;
    let Some(code) = run.code else {
        return Ok(Outcome::Exit(1));
    };
    let log = s.services.log();
    if code == 0 {
        let miss = Miss {
            prepared,
            snapshot: &snapshot,
            run: &run,
            run_start_ns,
            depinfo_flag,
        };
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            publish::publish(s, &prepared.k1, &miss)
        }));
        log_publish(&log, s.unit, result);
    } else {
        log.event("miss-failed", &s.unit.crate_name, &format!("exit={code}"));
    }
    Ok(Outcome::Exit(code))
}

fn log_publish(log: &Log, unit: &Unit, result: std::thread::Result<Result<Published>>) {
    let name = &unit.crate_name;
    match result {
        Ok(Ok(Published::Yes)) => log.event("miss-published", name, ""),
        Ok(Ok(Published::Skipped(reason))) => log.event("miss-unpublished", name, &reason),
        Ok(Err(e)) => log.event("miss-error", name, &e.to_string()),
        Err(_) => log.event("miss-error", name, "panic while publishing"),
    }
}
