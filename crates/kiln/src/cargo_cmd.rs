use std::ffi::OsString;
use std::process::{Command, ExitCode, ExitStatus};

/// Runs `cargo <subcommand> <args>` with kiln as the rustc wrapper. Cargo gets the same
/// arguments that the caller gave, so every flag that Cargo knows works.
pub fn run(subcommand: &str, args: &[String]) -> ExitCode {
    let Ok(kiln) = std::env::current_exe() else {
        eprintln!("kiln {subcommand}: cannot find the kiln executable");
        return ExitCode::FAILURE;
    };
    if let Some(other) = other_wrapper(&kiln) {
        eprintln!(
            "kiln {subcommand}: RUSTC_WRAPPER is {}; kiln replaces it for this call",
            std::path::Path::new(&other).display()
        );
    }
    kiln_spec::cancel_here();
    let status = Command::new("cargo")
        .arg(subcommand)
        .args(args)
        .env("RUSTC_WRAPPER", &kiln)
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .status();
    if status.as_ref().is_ok_and(ExitStatus::success) {
        let user: Vec<OsString> = args.iter().map(OsString::from).collect();
        kiln_spec::launch(subcommand, &user);
    }
    match status {
        Ok(status) => ExitCode::from(
            status
                .code()
                .map_or(1, |c| u8::try_from(c & 0xff).unwrap_or(1)),
        ),
        Err(e) => {
            eprintln!("kiln {subcommand}: cannot run cargo: {e}");
            ExitCode::FAILURE
        }
    }
}

fn other_wrapper(kiln: &std::path::Path) -> Option<OsString> {
    std::env::var_os("RUSTC_WRAPPER").filter(|w| !w.is_empty() && std::path::Path::new(w) != kiln)
}
