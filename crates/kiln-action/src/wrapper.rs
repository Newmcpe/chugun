use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::allowlist::Allowlist;
use crate::args;
use crate::depinfo::expand_template;
use crate::error::{AtStage, Context, Error, Result, Stage};
use crate::fallback::{Fallback, Policy};
use crate::hit::{self, Lookup, Probe};
use crate::key::gather::{self, Gather};
use crate::key::{self, Closure, DepInfoFlag};
use crate::log::{Event, Log};
use crate::manifest;
use crate::publish::{self, Miss, Published};
use crate::record::SpecId;
use crate::roots::{RootName, Roots, absolute};
use crate::run;
use crate::services::{Services, store_root};
use crate::session::{self, Session};
use crate::snapshot::{Nanos, Snapshot};
use crate::toolchain::{Channel, Toolchain};

/// Exit status of the rustc process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status(u8);

impl Status {
    fn from_code(code: i32) -> Self {
        Self(u8::try_from(code & 0xff).unwrap_or(1))
    }
}

enum Outcome {
    Done(Status),
    /// rustc ran and exited, then a kiln step failed.
    DoneWithError(Status, Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    FailOpen,
    Strict,
}

impl Mode {
    fn from_env() -> Self {
        if std::env::var_os("KILN_STRICT").is_some_and(|v| v == "1") {
            Self::Strict
        } else {
            Self::FailOpen
        }
    }
}

const STRICT_FAILURE: u8 = 70;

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
/// A fallback to plain rustc always has a typed reason, which is logged and counted.
/// With `KILN_STRICT=1` an internal error fails the call instead.
pub fn main(args: &[OsString]) -> ExitCode {
    let mode = Mode::from_env();
    let rustc = &args[0];
    let rest = &args[1..];
    let label = crate_label(rest);
    let log = Log::new(store_root().ok().as_deref());
    let attempt = panic::catch_unwind(AssertUnwindSafe(|| attempt(rustc, rest)));
    let fallback = match attempt {
        Ok(Ok(Outcome::Done(status))) => return ExitCode::from(status.0),
        Ok(Ok(Outcome::DoneWithError(status, e))) => {
            log.event(Event::MissError, &label, &e);
            if mode == Mode::Strict {
                return strict_failure(&Fallback::Internal(e));
            }
            return ExitCode::from(status.0);
        }
        Ok(Err(f)) => f,
        Err(_) => Fallback::Internal(Error::new("panic")),
    };
    log.fallback(&label, &fallback);
    if mode == Mode::Strict && fallback.is_internal() {
        return strict_failure(&fallback);
    }
    exec_plain(rustc, rest)
}

fn strict_failure(why: &Fallback) -> ExitCode {
    eprintln!("kiln: internal error with KILN_STRICT=1: {why}");
    ExitCode::from(STRICT_FAILURE)
}

fn exec_plain(rustc: &OsString, rest: &[OsString]) -> ExitCode {
    let err = Command::new(rustc).args(rest).exec();
    eprintln!("kiln: cannot run {}: {err}", Path::new(rustc).display());
    ExitCode::from(1)
}

fn crate_label(rest: &[OsString]) -> String {
    rest.windows(2)
        .find(|w| w[0] == "--crate-name")
        .map_or_else(|| "-".into(), |w| w[1].to_string_lossy().into_owned())
}

fn internal(stage: Stage) -> impl Fn(Error) -> Fallback {
    move |e| Fallback::Internal(e.at(stage))
}

fn attempt(rustc: &OsString, rest: &[OsString]) -> std::result::Result<Outcome, Fallback> {
    let name = Path::new(rustc)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("");
    if !name.starts_with("rustc") {
        return Err(Fallback::CacheDisabled(Policy::NestedWrapper));
    }
    let unit = args::classify(rest).map_err(|u| Fallback::CacheDisabled(Policy::Unsupported(u)))?;
    let services = Services::open().map_err(internal(Stage::Setup))?;
    let toolchain =
        Toolchain::probe(rustc, &services.probe_dir()).map_err(internal(Stage::Setup))?;
    let cwd = std::env::current_dir()
        .context("current directory")
        .map_err(internal(Stage::Setup))?;
    let cargo_home = cargo_home();
    let out_dir = absolute(&cwd, &unit.out_dir);
    let roots = build_roots(&cwd, &out_dir, cargo_home.as_deref(), &toolchain.sysroot);
    let allowlist = Allowlist::load(&cwd, cargo_home.clone()).map_err(internal(Stage::Setup))?;
    let depinfo_flag = depinfo_flag(&toolchain);
    let gathered = gather::gather(&Gather {
        unit: &unit,
        toolchain: &toolchain,
        roots: &roots,
        cache: &services.digests,
        env_hasher: &services.env_hasher,
        allowlist: &allowlist,
        cwd: &cwd,
        depinfo_flag,
    })
    .map_err(internal(Stage::Key))?;
    let closure = key::check_policy(&gathered.input).map_err(Fallback::CacheDisabled)?;
    let k1 = key::derive(&gathered.input);
    let session = Session {
        services: &services,
        unit: &unit,
        roots: &roots,
        toolchain: &toolchain,
        cwd: &cwd,
        cargo_home: cargo_home.as_deref(),
        out_dir,
    };
    if lookup(&session, &k1).map_err(Fallback::Internal)? == Probe::Hit {
        services
            .log()
            .event(Event::Hit, &unit.crate_name.to_string(), &k1);
        return Ok(Outcome::Done(Status(0)));
    }
    let prepared = Prepared {
        k1,
        closure,
        known_files: gathered.known_files,
        depinfo_flag,
    };
    run_and_publish(&session, rustc, rest, &prepared).map_err(internal(Stage::Setup))
}

struct Prepared {
    k1: crate::digest::K1,
    closure: Closure,
    known_files: Vec<PathBuf>,
    depinfo_flag: DepInfoFlag,
}

fn depinfo_flag(toolchain: &Toolchain) -> DepInfoFlag {
    let wanted = std::env::var_os("KILN_BINARY_DEP_DEPINFO").is_some_and(|v| v == "1");
    if wanted && toolchain.channel == Channel::Unstable {
        DepInfoFlag::On
    } else {
        DepInfoFlag::Off
    }
}

fn lookup(s: &Session<'_>, k1: &crate::digest::K1) -> Result<Probe> {
    let expected: BTreeSet<String> = s.unit.output_names().into_iter().map(|(_, n)| n).collect();
    let derived = |spec: &SpecId| {
        let dir = std::env::var_os("CARGO_MANIFEST_DIR")?;
        manifest::input_digest(&spec.0, Path::new(&dir), s.cargo_home)
    };
    let env = |name: &str| std::env::var_os(name);
    let finish = |template: &[u8]| expand_template(template, s.roots, &env);
    hit::try_hit(
        &Lookup {
            services: s.services,
            roots: s.roots,
            out_dir: &s.out_dir,
            expected: &expected,
            derived: &derived,
            finish_template: &finish,
        },
        k1,
    )
    .at(Stage::Lookup)
}

fn build_roots(cwd: &Path, out_dir: &Path, cargo_home: Option<&Path>, sysroot: &Path) -> Roots {
    let name = RootName::new;
    let mut entries = vec![(name(session::CWD), cwd.to_path_buf())];
    if let Some(alias) = pwd_alias(cwd) {
        entries.push((name(session::CWD), alias));
    }
    if let Some(target) = target_root(out_dir) {
        entries.push((name(session::TARGET), target));
    }
    entries.push((name(session::OUT), out_dir.to_path_buf()));
    entries.extend(cargo_home.map(|c| (name(session::CARGO_HOME), c.to_path_buf())));
    entries.push((name(session::SYSROOT), sysroot.to_path_buf()));
    Roots::new(cwd, entries)
}

fn target_root(out_dir: &Path) -> Option<PathBuf> {
    out_dir
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "build" || n == "deps"))
        .and_then(Path::parent)
        .map(Path::to_path_buf)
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
    p: &Prepared,
) -> Result<Outcome> {
    let mut snapshot = Snapshot::default();
    for file in &p.known_files {
        snapshot.record(file);
    }
    let mut run_args = rest.to_vec();
    if p.depinfo_flag == DepInfoFlag::On {
        run_args.push("-Zbinary-dep-depinfo".into());
    }
    let run_start = Nanos::now();
    let run = run::tee(rustc, &run_args).context("start rustc")?;
    let Some(code) = run.code else {
        return Ok(Outcome::Done(Status(1)));
    };
    let status = Status::from_code(code);
    let log = s.services.log();
    let label = s.unit.crate_name.to_string();
    if code != 0 {
        log.event(Event::MissFailed, &label, &format_args!("exit={code}"));
        return Ok(Outcome::Done(status));
    }
    let miss = Miss {
        closure: &p.closure,
        snapshot: &snapshot,
        run: &run,
        run_start,
        depinfo_flag: p.depinfo_flag,
    };
    let result = panic::catch_unwind(AssertUnwindSafe(|| publish::publish(s, &p.k1, &miss)));
    Ok(match result {
        Ok(Ok(Published::Yes)) => {
            log.event(Event::MissPublished, &label, &"");
            Outcome::Done(status)
        }
        Ok(Ok(Published::Skipped(why))) => {
            log.event(Event::MissUnpublished, &label, &why);
            Outcome::Done(status)
        }
        Ok(Err(e)) => Outcome::DoneWithError(status, e.at(Stage::Publish)),
        Err(_) => Outcome::DoneWithError(
            status,
            Error::new("panic while publishing").at(Stage::Publish),
        ),
    })
}
