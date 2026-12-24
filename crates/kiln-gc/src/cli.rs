use std::path::Path;
use std::process::ExitCode;

use kiln_action::log::{Event, Log};
use kiln_action::services::store_root;

use crate::collect::{Options, collect};
use crate::config::Config;

const HELP: &str = "\
Usage: kiln gc [--delete --yes] [--json]

Deletes the records that nothing uses and the store blobs that no record names. A record is
in use while a target directory has a unit that came from it, or while a build runs with it.
kiln does this by itself after a build, at most once per hour.

  --delete  Delete; without it the command prints a report and deletes nothing
  --yes     Required with --delete
  --json    Print machine-readable output

Settings, in ~/.config/kiln/config.toml (or the file that KILN_CONFIG names):

  auto = true      Collect in the background after builds
  keep_days = 3    Days that an unused or replaced record stays
  cap_gb = 100     Size limit of the store in GiB
  floor_gb = 20    Free space that the volume of the store keeps, in GiB

Above the cap, or below the floor, the least recently used records go before their time.
KILN_STORE_CAP_GB and KILN_STORE_FLOOR_GB replace the two limits of the file.
";

pub fn main(args: &[String]) -> ExitCode {
    let mut delete = false;
    let mut yes = false;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return ExitCode::SUCCESS;
            }
            "--auto" => return auto(),
            "--delete" => delete = true,
            "--yes" | "-y" => yes = true,
            "--json" => json = true,
            other => {
                eprintln!("kiln gc: unknown argument `{other}`\n\n{HELP}");
                return ExitCode::from(2);
            }
        }
    }
    if delete && !yes {
        eprintln!("kiln gc: --delete needs --yes");
        return ExitCode::from(2);
    }
    let config = match Config::load() {
        Ok(config) => config,
        Err(e) => {
            eprintln!("kiln gc: {e}");
            return ExitCode::from(2);
        }
    };
    let options = Options {
        apply: delete,
        ..report_only(&config)
    };
    let result = store_root().and_then(|root| collect(&root, options));
    match result {
        Ok(report) if json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&report.to_json()).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Ok(report) => {
            print!("{}", report.to_text());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("kiln gc: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The limits of the user, for a run that only reports.
fn report_only(config: &Config) -> Options {
    Options {
        apply: false,
        keep: config.keep(),
        cap: config.cap(),
    }
}

/// The collection that a build starts in the background. The log of the store gets its result.
fn auto() -> ExitCode {
    let Ok(root) = store_root() else {
        return ExitCode::FAILURE;
    };
    let result = Config::load().and_then(|config| {
        if config.auto {
            run_logged(&root, &config)
        } else {
            Ok(())
        }
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            Log::new(Some(&root)).event(Event::Collected, "gc", &format_args!("failed: {e}"));
            ExitCode::FAILURE
        }
    }
}

fn run_logged(root: &Path, config: &Config) -> Result<(), String> {
    let options = Options {
        apply: true,
        ..report_only(config)
    };
    let report = collect(root, options).map_err(|e| e.to_string())?;
    let blobs = report.reclaimed_total();
    let detail = format!("blobs={} bytes={}", blobs.count, blobs.size.physical);
    Log::new(Some(root)).event(Event::Collected, "gc", &detail);
    Ok(())
}
