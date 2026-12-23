//! `kiln q`: navigation queries from the facts of the `kiln-rx` driver.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use kiln_action::services::Services;
use serde::Serialize;

use crate::index::IndexView;
use crate::query::{Answer, Context, Query, Site, Status};
use crate::session::{self, Workspace};

const HELP: &str = "\
kiln q: definitions, references, types and symbols from rustc facts

Usage: kiln q [--json] [--no-refresh] <query>

Queries:
  def <file>:<line>:<col>      Definition of the name at a position
  refs <file>:<line>:<col>     Every use of the definition at a position
  type <file>:<line>:<col>     Type of the expression or pattern at a position
  symbols <text>               Items by name, fuzzy

Columns count characters from 1. The first query of a worktree runs `cargo check`
in a private target directory with the kiln-rx driver; set KILN_RX to its path.
";

struct Options {
    json: bool,
    refresh: bool,
    words: Vec<String>,
}

fn parse(args: &[String]) -> Options {
    let mut options = Options {
        json: false,
        refresh: true,
        words: Vec::new(),
    };
    for arg in args {
        match arg.as_str() {
            "--json" => options.json = true,
            "--no-refresh" => options.refresh = false,
            _ => options.words.push(arg.clone()),
        }
    }
    options
}

fn print<T: Serialize>(options: &Options, answer: &Answer<T>, human: impl Fn(&T) -> String) {
    if options.json {
        println!(
            "{}",
            // korsai-ignore[silent-error]: the answer holds only strings, numbers and lists, which always serialize
            serde_json::to_string(answer).unwrap_or_else(|_| "{}".into())
        );
        return;
    }
    match &answer.status {
        Status::Exact => {}
        Status::Partial { reason } => println!("# Partial: {reason}"),
        Status::Stale { files } => println!("# Stale: {}", files.join(", ")),
    }
    for item in &answer.answers {
        println!("{}", human(item));
    }
}

fn counter(services: &Services) {
    let dir = services.root.join("stats");
    let _ = fs::create_dir_all(&dir);
    // Best effort: the query counter is a statistic.
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("queries"))
    {
        // korsai-ignore[silent-error]: the query counter is a statistic
        let _ = writeln!(f, "q:answered");
    }
}

pub fn main(args: &[String]) -> ExitCode {
    let options = parse(args);
    let Some(command) = options.words.first().cloned() else {
        print!("{HELP}");
        return ExitCode::from(2);
    };
    match run(&options, &command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("kiln q: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(options: &Options, command: &str) -> Result<(), String> {
    let argument = options
        .words
        .get(1)
        .ok_or_else(|| format!("`{command}` needs an argument\n\n{HELP}"))?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let services = Services::open().map_err(|e| e.to_string())?;
    let ws = Workspace::locate(&cwd, &services).map_err(|e| e.to_string())?;
    let mut refresh_failed = false;
    if options.refresh {
        match session::find_driver() {
            Some(driver) => {
                let refreshed =
                    session::refresh(&services, &ws, &driver, &[]).map_err(|e| e.to_string())?;
                refresh_failed = !refreshed.cargo_ok;
                if refresh_failed {
                    eprintln!(
                        "kiln q: cargo check failed; answers may be partial\n{}",
                        refreshed.stderr
                    );
                }
            }
            None => eprintln!(
                "kiln q: no kiln-rx driver (set KILN_RX); using the facts of the last run"
            ),
        }
    }
    let units = session::load(&services, &ws);
    if units.is_empty() {
        return Err("no facts for this workspace yet".into());
    }
    let context = Context {
        changed: units
            .iter()
            .flat_map(|u| u.changed.iter().cloned())
            .collect(),
        refresh_failed,
    };
    let path: PathBuf = session::ensure_index(&services, &ws, &units).map_err(|e| e.to_string())?;
    let view =
        IndexView::open(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let query = Query {
        view: &view,
        context: &context,
    };
    let fail = |e: crate::query::QueryError| e.to_string();
    let site = |s: &Site| s.human();
    let def_line = |d: &crate::query::DefAnswer| {
        format!(
            "{} {} {}",
            d.site.as_ref().map_or_else(|| "-".to_owned(), site),
            d.kind,
            d.key
        )
    };
    match command {
        "def" => print(options, &query.def(&cwd, argument).map_err(fail)?, def_line),
        "refs" => print(options, &query.refs(&cwd, argument).map_err(fail)?, |r| {
            format!("{} {}", r.site.human(), r.kind)
        }),
        "type" => print(
            options,
            &query.type_at(&cwd, argument).map_err(fail)?,
            |t| format!("{} {}", t.site.human(), t.ty),
        ),
        "symbols" => print(
            options,
            &query.symbols(argument, 50).map_err(fail)?,
            def_line,
        ),
        other => return Err(format!("unknown query `{other}`\n\n{HELP}")),
    }
    counter(&services);
    Ok(())
}
