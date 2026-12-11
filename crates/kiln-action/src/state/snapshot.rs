use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::digest::{Digest, hash_file};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fingerprint {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
}

impl Fingerprint {
    /// # Errors
    /// Returns an error when the file cannot be inspected.
    pub fn of(path: &Path) -> io::Result<Self> {
        let m = fs::metadata(path)?;
        Ok(Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            mtime_ns: i128::from(m.mtime()) * 1_000_000_000 + i128::from(m.mtime_nsec()),
            ctime_ns: i128::from(m.ctime()) * 1_000_000_000 + i128::from(m.ctime_nsec()),
        })
    }

    #[must_use]
    pub fn ctime_ns(&self) -> i128 {
        self.ctime_ns
    }

    fn newest_ns(&self) -> i128 {
        self.mtime_ns.max(self.ctime_ns)
    }

    fn to_text(self) -> String {
        format!(
            "{} {} {} {} {}",
            self.dev, self.ino, self.size, self.mtime_ns, self.ctime_ns
        )
    }
}

/// Nanoseconds since the Unix epoch.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Nanos(pub i128);

impl Nanos {
    #[must_use]
    pub fn now() -> Self {
        Self(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX)),
        )
    }
}

/// Stat fingerprints taken before a run, compared with stats taken after it.
#[derive(Default)]
pub struct Snapshot {
    before: HashMap<PathBuf, Fingerprint>,
}

impl Snapshot {
    pub fn record(&mut self, path: &Path) {
        if let Ok(fp) = Fingerprint::of(path) {
            self.before.insert(path.to_path_buf(), fp);
        }
    }

    /// Publish gate. A file seen before the run must be unchanged.
    /// A file first seen after the run must have a `ctime` older than the run start.
    #[must_use]
    pub fn unchanged(&self, path: &Path, run_start: Nanos) -> bool {
        let Ok(after) = Fingerprint::of(path) else {
            return false;
        };
        match self.before.get(path) {
            Some(before) => *before == after,
            None => after.ctime_ns() < run_start.0,
        }
    }
}

/// Maps a path to a digest. An entry is trusted only when the full stat fingerprint matches
/// and the file was already older than the entry by a margin (the git "racy" rule).
pub struct DigestCache {
    dir: PathBuf,
}

const RACY_MARGIN_NS: i128 = 2_000_000_000;

impl DigestCache {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// # Errors
    /// Returns an error when the file cannot be read.
    pub fn file_digest(&self, path: &Path) -> io::Result<Digest> {
        let before = Fingerprint::of(path)?;
        let entry = self
            .dir
            .join(Digest::of(path.as_os_str().as_bytes()).to_hex());
        if let Some(digest) = Self::lookup(&entry, before) {
            return Ok(digest);
        }
        let recorded = Nanos::now().0;
        let digest = hash_file(path)?;
        let stable = Fingerprint::of(path).is_ok_and(|after| after == before);
        if stable && recorded - before.newest_ns() >= RACY_MARGIN_NS {
            self.store(&entry, before, recorded, digest);
        }
        Ok(digest)
    }

    fn lookup(entry: &Path, fp: Fingerprint) -> Option<Digest> {
        let text = fs::read_to_string(entry).ok()?;
        let mut lines = text.lines();
        let head = lines.next()?;
        let digest = Digest::from_hex(lines.next()?)?;
        let (stored, recorded) = head.rsplit_once(' ')?;
        let recorded: i128 = recorded.parse().ok()?;
        let trusted = stored == fp.to_text() && recorded - fp.newest_ns() >= RACY_MARGIN_NS;
        trusted.then_some(digest)
    }

    fn store(&self, entry: &Path, fp: Fingerprint, recorded: i128, digest: Digest) {
        let tmp = entry.with_extension(format!("t{}", std::process::id()));
        let body = format!("{} {recorded}\n{digest}\n", fp.to_text());
        let written = fs::create_dir_all(&self.dir)
            .and_then(|()| fs::write(&tmp, body))
            .and_then(|()| fs::rename(&tmp, entry));
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}
