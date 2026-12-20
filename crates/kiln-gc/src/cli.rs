use std::process::ExitCode;

use kiln_action::services::store_root;

use crate::collect::{Options, collect};
use crate::plan::Cap;

const GIB: u64 = 1 << 30;
const DEFAULT_CAP_GIB: u64 = 100;
const DEFAULT_FLOOR_GIB: u64 = 20;

const HELP: &str = "\
Usage: kiln gc [--delete --yes] [--evict-expired] [--json]

Deletes superseded records of executables and the store blobs that no record names.
Never deletes a record or a blob that a live session leases or that an unexpired worktree
holds. A worktree with no kiln build for 14 days stops holding records.

  --delete         Delete; without it the command prints a report and deletes nothing
  --yes            Required with --delete
  --evict-expired  Also delete records older than 14 days that no worktree and no lease holds
  --json           Print machine-readable output

When the records hold more than KILN_STORE_CAP_GB GiB (default 100), or the volume has
less than KILN_STORE_FLOOR_GB GiB free (default 20), the command also deletes records
that no live session leases, least recently hit first, until both limits hold. A
worktree does not keep a record from this eviction.
";

fn gib_from_env(name: &str, default: u64) -> Result<u64, String> {
    match std::env::var(name) {
        Err(_) => Ok(default.saturating_mul(GIB)),
        Ok(text) => text
            .trim()
            .parse::<u64>()
            .map(|n| n.saturating_mul(GIB))
            .map_err(|_| format!("{name} must be a whole number of GiB, not `{text}`")),
    }
}

pub fn main(args: &[String]) -> ExitCode {
    let mut delete = false;
    let mut yes = false;
    let mut evict_expired = false;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return ExitCode::SUCCESS;
            }
            "--delete" => delete = true,
            "--yes" | "-y" => yes = true,
            "--evict-expired" => evict_expired = true,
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
    let cap = match (
        gib_from_env("KILN_STORE_CAP_GB", DEFAULT_CAP_GIB),
        gib_from_env("KILN_STORE_FLOOR_GB", DEFAULT_FLOOR_GIB),
    ) {
        (Ok(store), Ok(floor)) => Cap { store, floor },
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("kiln gc: {e}");
            return ExitCode::from(2);
        }
    };
    let result = store_root().and_then(|root| {
        collect(
            &root,
            Options {
                apply: delete,
                evict_expired,
                cap,
            },
        )
    });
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
