//! The rustc and Cargo adapter: argv parsing, dep-info, the key for a rustc unit,
//! the proc-macro allowlist and the `RUSTC_WRAPPER` entry point.

mod args;
mod depinfo;
mod gather;
mod key;
mod link;
mod link_report;
mod macros;
mod path_mode;
mod policy;
#[cfg(test)]
mod proofs;
mod publish;
mod session;
mod toolchain;
mod wrapper;

use macros::{allowlist, manifest};

pub use wrapper::{is_wrapper_invocation, main as wrapper_main};
