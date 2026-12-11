use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{Coord, open_lock_file, trace};
use crate::digest::K1;
use crate::error::{Context, Result};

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
    /// Returns an error when the lease directory cannot be read.
    pub fn scan_leases(&self) -> Result<LeaseScan> {
        let dir = self.root.join("leases");
        let mut scan = LeaseScan::default();
        let Ok(entries) = fs::read_dir(&dir) else {
            return Ok(scan);
        };
        for entry in entries.flatten() {
            let Ok(file) = File::open(entry.path()) else {
                continue;
            };
            if file.try_lock().is_ok() {
                let _ = fs::remove_file(entry.path());
                scan.reaped += 1;
                continue;
            }
            scan.live += 1;
            let body = fs::read_to_string(entry.path()).unwrap_or_default();
            let complete = body.rfind('\n').map_or("", |end| &body[..end]);
            scan.keys.extend(complete.lines().map(str::to_owned));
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

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
