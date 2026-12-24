use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{Coord, open_lock_file, trace};
use crate::digest::K1;
use crate::error::{Context, Result};
use crate::files::{present, read_if_present};

/// A session lease. The session holds the exclusive lock until it exits, and the body
/// lists the keys that the session read. A collector treats a key of a locked lease as live.
pub struct Lease {
    file: File,
    path: PathBuf,
}

#[derive(Debug, Default)]
pub struct LeaseScan {
    pub live: usize,
    pub reaped: usize,
    pub keys: BTreeSet<String>,
    /// Paths that live sessions hold: the exec clone of a test run, for example.
    pub paths: BTreeSet<PathBuf>,
}

impl Coord {
    /// # Errors
    /// Returns an error when the lease file cannot be created or locked.
    pub fn lease(&self) -> Result<Lease> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = self
            .root
            .join("leases")
            .join(format!("{}-{nanos}", process::id()));
        let file = open_lock_file(&path)?;
        file.lock().context("lease lock")?;
        Ok(Lease { file, path })
    }

    /// Lists the keys of live leases. A lease whose lock is free belongs to a dead
    /// session, so the scan removes its file.
    ///
    /// # Errors
    /// Returns an error when the lease directory or a live lease cannot be read. A caller that
    /// deletes must stop then, because it does not know what is held.
    pub fn scan_leases(&self) -> Result<LeaseScan> {
        let dir = self.root.join("leases");
        let mut scan = LeaseScan::default();
        let Some(entries) = present(fs::read_dir(&dir)).context(dir.display())? else {
            return Ok(scan);
        };
        for entry in entries {
            let entry = entry.context(dir.display())?;
            // A lease that is not there any more was removed by its owner after the listing.
            let path = entry.path();
            let Some(file) = present(File::open(&path)).context(path.display())? else {
                continue;
            };
            if file.try_lock().is_ok() {
                // Best effort: a lease with a free lock holds nothing, also when its file stays.
                let _ = fs::remove_file(&path);
                scan.reaped += 1;
                continue;
            }
            scan.live += 1;
            let Some(body) = read_if_present(&path).context(path.display())? else {
                continue;
            };
            let complete = body.rsplit_once('\n').map_or("", |(lines, _)| lines);
            for line in complete.lines() {
                match line.strip_prefix("path ") {
                    Some(path) => scan.paths.insert(PathBuf::from(path)),
                    None => scan.keys.insert(line.to_owned()),
                };
            }
        }
        Ok(scan)
    }
}

impl Lease {
    /// Records `k1` in the lease. Call it before the lookup of the key.
    ///
    /// # Errors
    /// Returns an error when the write fails.
    pub fn hold(&mut self, k1: &K1) -> Result<()> {
        self.file
            .write_all(format!("{k1}\n").as_bytes())
            .context("lease append")?;
        trace::event(format_args!("lease {k1}"));
        Ok(())
    }
}

impl Lease {
    /// Records that this session uses `path`. A collector and `kiln sweep` leave the path and
    /// everything under it alone while the session lives. Call it before the first use.
    ///
    /// # Errors
    /// Returns an error when the write fails.
    pub fn hold_path(&mut self, path: &Path) -> Result<()> {
        self.file
            .write_all(format!("path {}\n", path.display()).as_bytes())
            .context("lease append")
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
