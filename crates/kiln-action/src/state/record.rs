use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::digest::{Digest, EnvHasher, KeyHasher};
use crate::error::{Context, Result};
use crate::manifest;
use crate::roots::{Roots, Token};
use crate::snapshot::DigestCache;

pub const FORMAT_VERSION: u32 = 1;
const MAX_RECORD_BYTES: u64 = 1 << 20;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Read {
    File { path: String, digest: Digest },
    Absent { path: String },
    Env { name: String, digest: String },
    Roots { digest: Digest },
    Manifest { spec: String, digest: Digest },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Output {
    pub role: String,
    pub name: String,
    pub blob: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub template: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Record {
    pub v: u32,
    pub k1: Digest,
    pub k2: Digest,
    pub tool: String,
    pub kind: String,
    #[serde(rename = "crate")]
    pub crate_name: String,
    pub reads: Vec<Read>,
    pub outputs: Vec<Output>,
    pub stdout_blob: Option<String>,
    pub stderr_blob: Option<String>,
    pub exit: i32,
    pub created_ns: u64,
}

impl Record {
    /// # Errors
    /// Returns an error when the reads cannot be encoded.
    pub fn k2(k1: &Digest, reads: &[Read]) -> Result<Digest> {
        let mut h = KeyHasher::new("k2/v1");
        h.digest("k1", k1);
        h.bytes("reads", &serde_json::to_vec(reads)?);
        Ok(h.finish())
    }
}

/// Phase 2 of the key: one directory per `K1`, one JSON file per read-set variant.
pub struct ActionCache {
    dir: PathBuf,
}

impl ActionCache {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn k1_dir(&self, k1: &Digest) -> PathBuf {
        let hex = k1.to_hex();
        self.dir.join(&hex[..2]).join(&hex[2..])
    }

    /// Records for `k1`, newest first. A torn or foreign-version file is skipped.
    #[must_use]
    pub fn candidates(&self, k1: &Digest) -> Vec<Record> {
        let Ok(listing) = fs::read_dir(self.k1_dir(k1)) else {
            return Vec::new();
        };
        let mut records: Vec<Record> = listing
            .flatten()
            .filter(|e| e.path().extension() == Some(OsStr::new("json")))
            .filter_map(|e| fs::read(e.path()).ok())
            .filter_map(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
            .filter(|r| r.v == FORMAT_VERSION && r.k1 == *k1)
            .collect();
        records.sort_by_key(|r| std::cmp::Reverse(r.created_ns));
        records
    }

    /// The first record for a given `K2` stays. A later one is dropped.
    ///
    /// # Errors
    /// Returns an error when the record cannot be written.
    pub fn publish(&self, record: &Record) -> Result<()> {
        let bytes = serde_json::to_vec(&serde_json::to_value(record)?)?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(crate::error::Error::new("record too large"));
        }
        let dir = self.k1_dir(&record.k1);
        fs::create_dir_all(&dir).context(dir.display())?;
        let target = dir.join(format!("{}.json", record.k2));
        let tmp = dir.join(format!("{}.tmp{}", record.k2, std::process::id()));
        fs::write(&tmp, bytes).context(tmp.display())?;
        let linked = fs::hard_link(&tmp, &target);
        let _ = fs::remove_file(&tmp);
        match linked {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e).context(target.display()),
        }
    }
}

pub struct Verifier<'a> {
    pub roots: &'a Roots,
    pub cache: &'a DigestCache,
    pub env_hasher: &'a EnvHasher,
    pub cargo_home: Option<&'a Path>,
}

impl Verifier<'_> {
    /// Phase 2 check: every read of the record must hold in the current world.
    #[must_use]
    pub fn holds(&self, reads: &[Read]) -> bool {
        reads.iter().all(|r| self.one(r))
    }

    fn one(&self, read: &Read) -> bool {
        match read {
            Read::File { path, digest } => self
                .roots
                .resolve(path)
                .and_then(|p| self.cache.file_digest(&p).ok())
                .is_some_and(|d| d == *digest),
            Read::Absent { path } => self.roots.resolve(path).is_some_and(|p| {
                matches!(fs::symlink_metadata(p), Err(e) if e.kind() == io::ErrorKind::NotFound)
            }),
            Read::Env { name, digest } => {
                let now = self.env_hasher.digest(name, std::env::var_os(name).as_deref());
                now.to_text() == *digest
            }
            Read::Roots { digest } => self.roots.floating_digest() == *digest,
            Read::Manifest { spec, digest } => std::env::var_os("CARGO_MANIFEST_DIR")
                .and_then(|dir| manifest::input_digest(spec, Path::new(&dir), self.cargo_home))
                .is_some_and(|d| d == *digest),
        }
    }
}

pub const LEAK_TOKENS: [Token; 2] = [Token::Target, Token::Out];
