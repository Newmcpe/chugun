use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use kiln_action::digest::{Digest, KeyHasher};
use kiln_action::error::{Context, Error, Result};
use kiln_action::snapshot::{DigestCache, Fingerprint, Nanos};

#[derive(Clone, Debug)]
pub struct Toolchain {
    pub version_text: String,
    pub sysroot: PathBuf,
    pub host: String,
    pub channel: Channel,
}

/// Whether the toolchain accepts `-Z` flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Unstable,
}

impl Toolchain {
    /// Runs `rustc -vV` and `rustc --print sysroot`, or reads the result of an earlier run
    /// for the same binary. The cache entry is valid only for an unchanged binary.
    ///
    /// # Errors
    /// Returns an error when rustc cannot be run or prints unexpected text.
    pub fn probe(rustc: &OsStr, cache_dir: &Path) -> Result<Self> {
        let entry = cache_entry(rustc, cache_dir);
        let cached = entry.as_ref().and_then(|e| fs::read_to_string(e).ok());
        if let Some((sysroot, version)) = cached.as_deref().and_then(|t| t.split_once('\n')) {
            return Self::from_parts(version.to_owned(), PathBuf::from(sysroot));
        }
        let version = run_text(rustc, &["-vV"])?;
        let sysroot = run_text(rustc, &["--print", "sysroot"])?;
        let sysroot = sysroot.trim_end().to_owned();
        if let Some(entry) = entry {
            let tmp = entry.with_extension(format!("t{}", std::process::id()));
            let written = fs::create_dir_all(cache_dir)
                .and_then(|()| fs::write(&tmp, format!("{sysroot}\n{version}")))
                .and_then(|()| fs::rename(&tmp, &entry));
            if written.is_err() {
                let _ = fs::remove_file(&tmp);
            }
        }
        Self::from_parts(version, PathBuf::from(sysroot))
    }

    fn from_parts(version_text: String, sysroot: PathBuf) -> Result<Self> {
        let field = |name: &str| {
            version_text
                .lines()
                .find_map(|l| l.strip_prefix(name))
                .map(|v| v.trim().to_owned())
        };
        let host = field("host:").ok_or_else(|| Error::new("rustc -vV has no host"))?;
        let release = field("release:").ok_or_else(|| Error::new("rustc -vV has no release"))?;
        let bootstrap =
            std::env::var_os("RUSTC_BOOTSTRAP").is_some_and(|v| !v.is_empty() && v != "0");
        let unstable = bootstrap || release.contains("nightly") || release.contains("-dev");
        Ok(Self {
            channel: if unstable {
                Channel::Unstable
            } else {
                Channel::Stable
            },
            version_text,
            sysroot,
            host,
        })
    }

    /// Digest of the rustc driver, the standard library files and the code generation backends
    /// for the host and the target. A memo under `memo_dir` keeps the digest for the stat
    /// fingerprints of these files, when each file was older than the racy margin. An equal
    /// set of fingerprints then means equal content, as in the stat cache.
    ///
    /// # Errors
    /// Returns an error when a toolchain file cannot be read.
    pub fn identity(
        &self,
        target: Option<&str>,
        cache: &DigestCache,
        memo_dir: &Path,
    ) -> Result<Digest> {
        let files = self.identity_files(target)?;
        let now = Nanos::now();
        let mut key = KeyHasher::new("toolchain-memo/v1");
        key.str("version", &self.version_text);
        let mut settled = true;
        for file in &files {
            let fp = Fingerprint::of(file).context(file.display())?;
            settled &= fp.settled_before(now);
            key.os("file", file.as_os_str());
            key.str("fingerprint", &fp.to_text());
        }
        let entry = memo_dir.join(key.finish().to_hex());
        if let Some(digest) = fs::read_to_string(&entry)
            .ok()
            .and_then(|t| Digest::from_hex(t.trim()))
        {
            return Ok(digest);
        }
        let mut h = KeyHasher::new("toolchain/v1");
        h.str("version", &self.version_text);
        for file in files {
            h.os(
                "file",
                file.strip_prefix(&self.sysroot)
                    .unwrap_or(&file)
                    .as_os_str(),
            );
            h.digest("digest", &cache.answer(&file).have(&file)?);
        }
        let identity = h.finish();
        if settled {
            let tmp = entry.with_extension(format!("tmp{}", std::process::id()));
            let written = fs::create_dir_all(memo_dir)
                .and_then(|()| fs::write(&tmp, identity.to_hex()))
                .and_then(|()| fs::rename(&tmp, &entry));
            if written.is_err() {
                let _ = fs::remove_file(&tmp);
            }
        }
        Ok(identity)
    }

    fn identity_files(&self, target: Option<&str>) -> Result<BTreeSet<PathBuf>> {
        let mut files = BTreeSet::new();
        files.insert(self.sysroot.join("bin").join("rustc"));
        let lib = self.sysroot.join("lib");
        for entry in fs::read_dir(&lib).context(lib.display())?.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("librustc_driver")
            {
                files.insert(entry.path());
            }
        }
        let triples: BTreeSet<&str> = [Some(self.host.as_str()), target]
            .into_iter()
            .flatten()
            .map(|t| t.strip_suffix(".json").unwrap_or(t))
            .collect();
        for triple in triples {
            for sub in ["lib", "codegen-backends"] {
                let dir = lib.join("rustlib").join(triple).join(sub);
                let Ok(listing) = fs::read_dir(&dir) else {
                    continue;
                };
                files.extend(
                    listing
                        .flatten()
                        .filter(|e| {
                            e.file_type().is_ok_and(|t| {
                                t.is_file() || (t.is_symlink() && e.path().is_file())
                            })
                        })
                        .map(|e| e.path()),
                );
            }
        }
        Ok(files)
    }
}

fn cache_entry(rustc: &OsStr, cache_dir: &Path) -> Option<PathBuf> {
    let fp = Fingerprint::of(Path::new(rustc)).ok()?;
    let mut h = KeyHasher::new("probe/v1");
    h.os("rustc", rustc);
    h.str("fingerprint", &format!("{fp:?}"));
    for var in ["RUSTUP_TOOLCHAIN", "RUSTC_BOOTSTRAP"] {
        h.os(var, &std::env::var_os(var).unwrap_or_else(OsString::new));
    }
    Some(cache_dir.join(h.finish().to_hex()))
}

fn run_text(rustc: &OsStr, args: &[&str]) -> Result<String> {
    let out = Command::new(rustc)
        .args(args)
        .output()
        .context("run rustc probe")?;
    if !out.status.success() {
        return Err(Error::new(format!("rustc {args:?} failed")));
    }
    String::from_utf8(out.stdout).context("rustc probe output")
}
