//! Worktree manifests: the roots of store collection. A manifest is one file per worktree
//! under `<store>/worktrees/`. Each line is a key that a build in that worktree hit or
//! published, oldest first. The modification time of the file is the time of the last build.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::digest::{Digest, K1};
use crate::error::{Context, Result};

#[derive(Clone, Debug)]
pub struct Manifests {
    dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Manifest {
    pub file: PathBuf,
    pub worktree: String,
    pub modified: SystemTime,
    pub keys: Vec<K1>,
}

impl Manifests {
    #[must_use]
    pub fn new(store: &Path) -> Self {
        Self {
            dir: store.join("worktrees"),
        }
    }

    /// Appends `k1` to the manifest of `worktree`. The caller holds the shared store lock,
    /// which keeps the collector from rewriting the file at the same time.
    ///
    /// # Errors
    /// Returns an error when the manifest cannot be created or written.
    pub fn record(&self, worktree: &Path, k1: &K1) -> Result<()> {
        fs::create_dir_all(&self.dir).context(self.dir.display())?;
        let name = Digest::of(worktree.as_os_str().as_encoded_bytes()).to_hex();
        let file = self.dir.join(&name[..32]);
        let mut out = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .context(file.display())?;
        let fresh = out.metadata().context(file.display())?.len() == 0;
        let line = if fresh {
            format!("# {}\n{k1}\n", worktree.display())
        } else {
            format!("{k1}\n")
        };
        out.write_all(line.as_bytes()).context(file.display())
    }

    /// Every manifest that can be read. A line that is not a key is skipped.
    #[must_use]
    pub fn read_all(&self) -> Vec<Manifest> {
        let Ok(listing) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        listing
            .flatten()
            .filter_map(|entry| read_manifest(&entry.path()))
            .collect()
    }

    /// Replaces the keys of a manifest and keeps its modification time, so a rewrite does not
    /// extend the life of the root. The caller holds the exclusive store lock.
    ///
    /// # Errors
    /// Returns an error when the replacement cannot be written.
    pub fn rewrite(manifest: &Manifest, keys: &[K1]) -> Result<()> {
        let tmp = manifest.file.with_extension("rewrite");
        let mut text = format!("# {}\n", manifest.worktree);
        for key in keys {
            let _ = writeln!(text, "{key}");
        }
        fs::write(&tmp, text).context(tmp.display())?;
        let stamped = File::options()
            .write(true)
            .open(&tmp)
            .and_then(|f| f.set_modified(manifest.modified));
        stamped
            .and_then(|()| fs::rename(&tmp, &manifest.file))
            .inspect_err(|_| {
                let _ = fs::remove_file(&tmp);
            })
            .context(manifest.file.display())
    }
}

fn read_manifest(path: &Path) -> Option<Manifest> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let text = fs::read_to_string(path).ok()?;
    let mut worktree = String::new();
    let mut keys = Vec::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("# ") {
            if worktree.is_empty() {
                name.clone_into(&mut worktree);
            }
        } else if let Some(digest) = Digest::from_hex(line) {
            keys.push(K1(digest));
        }
    }
    Some(Manifest {
        file: path.to_path_buf(),
        worktree,
        modified,
        keys,
    })
}
