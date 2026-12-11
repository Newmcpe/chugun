mod error;
mod fallback;
mod hit;
mod key;
mod macros;
mod publish;
mod roots;
mod run;
mod rustc;
mod session;
mod state;
mod wrapper;

use macros::{allowlist, manifest};
use rustc::{args, depinfo, toolchain};
use state::{digest, log, record, services, snapshot};

pub use wrapper::{is_wrapper_invocation, main as wrapper_main};
