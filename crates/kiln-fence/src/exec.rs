use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

static STAGE: AtomicU64 = AtomicU64::new(0);

/// A binary cloned into `<state>/exec/<digest>/<file name>`. The directory holds this file
/// only, so its listing is a function of the digest.
#[derive(Debug)]
pub struct ExecClone {
    pub digest: [u8; 32],
    pub dir: PathBuf,
    pub name: String,
}

impl ExecClone {
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.dir.join(&self.name)
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn sha256(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&buf[..n]);
    }
}

/// Copies the binary into a staging directory, hashes the copy, and renames the directory to
/// its digest. The copy is the file that runs, so the digest names the executed bytes.
///
/// # Errors
/// Returns an error when the source cannot be copied or the directory cannot be placed.
pub fn clone_binary(state_dir: &Path, src: &Path) -> io::Result<ExecClone> {
    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "binary has no usable name"))?
        .to_owned();
    let root = fs::canonicalize({
        let r = state_dir.join("exec");
        fs::create_dir_all(&r)?;
        r
    })?;
    let staging = state_dir.join("tmp");
    fs::create_dir_all(&staging)?;
    let stage = staging.join(format!(
        "exec-stage-{}-{}",
        process::id(),
        STAGE.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&stage)?;
    let copy = stage.join(&name);
    let result = fs::copy(src, &copy).and_then(|_| sha256(&copy));
    let digest = match result {
        Ok(d) => d,
        Err(e) => {
            let _ = fs::remove_dir_all(&stage);
            return Err(e);
        }
    };
    let dir = root.join(hex(&digest));
    if dir.join(&name).is_file() {
        // Best effort: the collector removes old staging directories.
        let _ = fs::remove_dir_all(&stage);
    } else if let Err(e) = fs::rename(&stage, &dir) {
        // korsai-ignore[silent-error]: the collector removes old staging directories
        let _ = fs::remove_dir_all(&stage);
        if !dir.join(&name).is_file() {
            return Err(e);
        }
    }
    Ok(ExecClone { digest, dir, name })
}
