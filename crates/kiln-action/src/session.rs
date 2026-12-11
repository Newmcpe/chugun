use std::path::{Path, PathBuf};

use crate::args::Unit;
use crate::roots::Roots;
use crate::services::Services;
use crate::toolchain::Toolchain;

pub const CWD: &str = "CWD";
pub const CARGO_HOME: &str = "CARGO_HOME";
pub const TARGET: &str = "TARGET";
pub const OUT: &str = "OUT";
pub const SYSROOT: &str = "SYSROOT";

pub struct Session<'a> {
    pub services: &'a Services,
    pub unit: &'a Unit,
    pub roots: &'a Roots,
    pub toolchain: &'a Toolchain,
    pub cwd: &'a Path,
    pub cargo_home: Option<&'a Path>,
    pub out_dir: PathBuf,
}
