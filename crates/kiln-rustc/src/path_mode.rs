use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::args::Unit;

pub const CWD_TOKEN: &str = "/kiln/cwd";

/// How the working directory reaches the outputs of one rustc call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PathMode {
    /// The wrapper maps the working directory to a fixed token, so the key does not name it.
    Remapped,
    /// The working directory is a key input.
    Pinned,
}

impl PathMode {
    /// Remapping needs a relative input path: an absolute input is a key input anyway.
    /// A user `--remap-path-scope` could exempt the working directory from our prefix.
    /// The default scope is wanted: the metadata of a crate holds its source paths with the
    /// diagnostics scope applied, so a narrower scope would leave the real path in an rmeta.
    #[must_use]
    pub fn choose(unit: &Unit, cwd: &Path, cargo_home: Option<&Path>) -> Self {
        let user_scope = unit.opts.iter().any(|o| o.flag == "--remap-path-scope");
        let in_cargo_home = cargo_home.is_some_and(|c| cwd.starts_with(c));
        if unit.input.is_relative() && !user_scope && !in_cargo_home {
            Self::Remapped
        } else {
            Self::Pinned
        }
    }

    /// Flags that go before the caller arguments, so a later user flag has precedence.
    #[must_use]
    pub fn flags(self, spellings: &[PathBuf]) -> Vec<OsString> {
        if self == Self::Pinned {
            return Vec::new();
        }
        let mut flags: Vec<OsString> = Vec::new();
        for dir in spellings {
            let mut flag = OsString::from("--remap-path-prefix=");
            flag.push(dir);
            flag.push("=");
            flag.push(CWD_TOKEN);
            flags.push(flag);
        }
        flags
    }

    #[must_use]
    pub fn key_marker(self) -> String {
        match self {
            Self::Remapped => format!("remap/v1 {CWD_TOKEN}"),
            Self::Pinned => "pinned".to_owned(),
        }
    }
}
