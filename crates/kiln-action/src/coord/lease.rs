use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::io::Write;
use std::path::{Path, PathBuf};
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
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(scan),
            Err(e) => return Err(e).context(dir.display()),
        };
        for entry in entries {
            let entry = entry.context(dir.display())?;
            // A lease that is not there any more was removed by its owner after the listing.
            let file = match File::open(entry.path()) {
                Ok(file) => file,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e).context(entry.path().display()),
            };
            if file.try_lock().is_ok() {
                // Best effort: a lease with a free lock holds nothing, also when its file stays.
                let _ = fs::remove_file(entry.path());
                scan.reaped += 1;
                continue;
            }
            scan.live += 1;
            let body = match fs::read_to_string(entry.path()) {
                Ok(body) => body,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e).context(entry.path().display()),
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
