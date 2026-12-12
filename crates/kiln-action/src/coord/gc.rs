use std::fs::File;

use super::{Coord, open_lock_file};
use crate::error::{Context, Result};

/// The store lock. A wrapper holds it shared while it writes its lease and during a whole
/// publish. The collector holds it exclusive for its whole run, so it never sees a half
/// publish or a lease that appears while it deletes.
pub struct GcGuard {
    _file: File,
}

impl Coord {
    /// Blocks while the collector runs.
    ///
    /// # Errors
    /// Returns an error when the lock file cannot be opened or locked.
    pub fn gc_shared(&self) -> Result<GcGuard> {
        let file = open_lock_file(&self.root.join("gc.lock"))?;
        file.lock_shared().context("store lock")?;
        Ok(GcGuard { _file: file })
    }

    /// Blocks until every wrapper has left its shared section.
    ///
    /// # Errors
    /// Returns an error when the lock file cannot be opened or locked.
    pub fn gc_exclusive(&self) -> Result<GcGuard> {
        let file = open_lock_file(&self.root.join("gc.lock"))?;
        file.lock().context("store lock")?;
        Ok(GcGuard { _file: file })
    }
}
