use std::path::Path;

use crate::{Rules, WRITE_LITERALS};

/// The kind of access that a system call makes to a path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Access {
    Read,
    Write,
    /// A metadata read or an existence check.
    Exists,
    /// An open of a directory to read its entries.
    List,
    Exec,
}

impl Rules {
    /// Whether the fence lets a process make `access` to the absolute, resolved `path`.
    #[must_use]
    pub(crate) fn allows(&self, path: &Path, access: Access) -> bool {
        if self.denied_trees.iter().any(|t| path.starts_with(t))
            || self.denied_files.iter().any(|f| path == f)
        {
            return false;
        }
        let writable = self.write_trees.iter().any(|t| path.starts_with(t))
            || WRITE_LITERALS.iter().any(|l| path == Path::new(l));
        let readable = writable
            || !self.deny_fork
            || self.read_literals.iter().any(|l| path == l)
            || self.read_trees.iter().any(|t| path.starts_with(t));
        match access {
            Access::Exec => path == self.exec || !self.deny_fork,
            Access::Write => writable,
            Access::Read => readable,
            Access::List => writable || (readable && self.listing),
            Access::Exists => {
                readable || !self.deny_existence || self.exist_literals.iter().any(|l| path == l)
            }
        }
    }
}
