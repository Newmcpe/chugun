use std::ffi::OsString;
use std::process::ExitCode;

const HELP: &str = "\
kiln: build cache for Cargo workspaces

Usage: kiln <command>

Commands:
  help       Print this help
  --version  Print the version
";

fn main() -> ExitCode {
    let wrapper_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if kiln_action::is_wrapper_invocation(&wrapper_args) {
        return kiln_action::wrapper_main(&wrapper_args);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("help" | "--help" | "-h") => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        Some("--version" | "-V") => {
            println!("kiln {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("kiln: unknown command `{other}`\n\n{HELP}");
            ExitCode::from(2)
        }
    }
}
