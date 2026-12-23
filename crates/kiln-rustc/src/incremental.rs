//! Incremental compilation beside the cache. A unit keeps the incremental state that Cargo asks
//! for, in a directory of its own, so kiln can tell whether a compile started without state.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use kiln_action::roots::absolute;

use crate::args::Unit;

/// A file in the state directory of a unit that came from the store.
const DELIVERED: &str = "delivered";

/// The incremental state of one unit in one target directory.
#[derive(Clone)]
pub struct State {
    dir: PathBuf,
    /// The unit was never compiled or delivered here, so a compile reuses nothing. Its result
    /// depends only on the inputs that the key and the record hold.
    first: bool,
}

impl State {
    /// `None` when Cargo asks for no incremental compilation.
    #[must_use]
    pub fn of(unit: &Unit, cwd: &Path) -> Option<Self> {
        let shared = unit
            .opts
            .iter()
            .rev()
            .filter(|o| o.flag == "-C")
            .find_map(|o| o.value_str().strip_prefix("incremental="))?;
        // `cargo clean -p` removes each directory here that starts with the crate name.
        let dir = absolute(cwd, Path::new(shared)).join(unit.executable_name());
        let first = !dir.join(DELIVERED).exists() && !has_session(&dir);
        Some(Self { dir, first })
    }

    #[must_use]
    pub fn is_first(&self) -> bool {
        self.first
    }

    /// Goes after the arguments of the caller: rustc takes the last value.
    #[must_use]
    pub fn flag(&self) -> OsString {
        let mut flag = OsString::from("-Cincremental=");
        flag.push(&self.dir);
        flag
    }

    /// Remembers that the unit came from the store. A later compile here follows an edit.
    ///
    /// # Errors
    /// Returns an error when the mark cannot be written.
    pub fn mark_delivered(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        fs::write(self.dir.join(DELIVERED), "")
    }
}

/// rustc keeps each session in `<crate>-<id>/s-<time>-<random>-<hash>`. The name of a session
/// that did not end has the suffix `working`, and rustc never reads it. A directory that cannot
/// be listed counts as state.
fn has_session(dir: &Path) -> bool {
    let list = |dir: &Path| match fs::read_dir(dir) {
        Ok(entries) => entries.collect::<io::Result<Vec<_>>>(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    };
    let Ok(crates) = list(dir) else {
        return true;
    };
    crates
        .iter()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .any(|e| {
            list(&e.path()).map_or(true, |sessions| {
                sessions.iter().any(|s| {
                    let name = s.file_name();
                    let name = name.to_string_lossy();
                    name.starts_with("s-")
                        && !name.ends_with("-working")
                        && !name.ends_with(".lock")
                })
            })
        })
}
