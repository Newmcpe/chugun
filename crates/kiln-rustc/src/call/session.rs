use std::path::{Path, PathBuf};

use crate::args::Unit;
use crate::incremental::State;
use crate::path_mode::PathMode;
use crate::toolchain::Toolchain;
use kiln_action::roots::Roots;
use kiln_action::services::Services;

pub const CWD: &str = "CWD";
pub const CARGO_HOME: &str = "CARGO_HOME";
pub const TARGET: &str = "TARGET";
pub const OUT: &str = "OUT";
/// The directory that `CARGO_TARGET_TMPDIR` names for an integration test.
pub const TEST_TMP: &str = "TEST_TMP";
pub const SYSROOT: &str = "SYSROOT";
pub const DRIVER: &str = "DRIVER";

pub struct Session<'a> {
    pub services: &'a Services,
    pub unit: &'a Unit,
    pub roots: &'a Roots,
    pub toolchain: &'a Toolchain,
    pub cwd: &'a Path,
    pub cargo_home: Option<&'a Path>,
    pub out_dir: PathBuf,
    pub path_mode: PathMode,
    /// Set when Cargo asks for incremental compilation.
    pub incremental: Option<State>,
    /// The extension of the side file of a declared workspace wrapper.
    pub sidecar: Option<&'a str>,
}

impl Session<'_> {
    /// The same call with other roots.
    #[must_use]
    pub fn with_roots<'b>(&'b self, roots: &'b Roots) -> Session<'b> {
        Session {
            roots,
            out_dir: self.out_dir.clone(),
            incremental: self.incremental.clone(),
            ..*self
        }
    }

    /// The side file sits next to the metadata path of the unit, whatever the unit emits.
    #[must_use]
    pub fn sidecar_name(&self) -> Option<String> {
        Some(format!(
            "lib{}.{}",
            self.unit.executable_name(),
            self.sidecar?
        ))
    }
}
