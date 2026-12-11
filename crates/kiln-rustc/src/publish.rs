use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::allowlist::Allowlist;
use crate::args::Emit;
use crate::depinfo::{ChecksumFault, DepInfo};
use crate::key;
use crate::manifest;
use crate::path_mode::PathMode;
use crate::policy::RustcPolicy;
use crate::session::{self, Session};
use crate::toolchain::Channel;
use kiln_action::digest::{Digest, EnvName, K1, hash_file};
use kiln_action::error::{Context, Error, Result};
use kiln_action::record::{
    BlobKey, Exposure, FORMAT_VERSION, Form, Output, Read, Record, Role, SpecId,
};
use kiln_action::roots::{RootName, absolute};
use kiln_action::run::Run;
use kiln_action::snapshot::{Answer, Nanos, Refusal, Snapshot, reread};

pub struct Miss<'a> {
    pub allowlist: &'a Allowlist,
    pub snapshot: &'a Snapshot,
    /// Inputs that the key covers, with the digest that the key used.
    pub declared: &'a [(PathBuf, Digest)],
    pub run: &'a Run,
    pub run_start: Nanos,
}

pub enum Published {
    Yes,
    Skipped(Unpublished),
}

/// A publish gate that refused the result. The build itself is fine.
#[derive(Debug)]
pub enum Unpublished {
    IncompleteCapture,
    DepInfoUnreadable,
    ChecksumAlgorithm(String),
    ChecksumMismatch(PathBuf),
    /// An input moved while rustc ran.
    Raced(PathBuf),
    FileRefused(PathBuf, Refusal),
    FileUnreadable(PathBuf),
    MacroNotAllowlisted {
        dylib: PathBuf,
        why: String,
    },
    ExternNotListed(PathBuf),
    OutputMissing(String),
    TokenSeparator,
    BuildDirLeak,
    ManifestDirMissing,
}

impl fmt::Display for Unpublished {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompleteCapture => f.write_str("captured output is incomplete"),
            Self::DepInfoUnreadable => f.write_str("dep-info is missing or unreadable"),
            Self::ChecksumAlgorithm(a) => write!(f, "unsupported checksum algorithm {a}"),
            Self::ChecksumMismatch(p) => {
                write!(f, "rustc checksum differs from ours for {}", p.display())
            }
            Self::Raced(p) => write!(f, "{} changed during the run", p.display()),
            Self::FileRefused(p, why) => write!(f, "{} cannot be read: {why}", p.display()),
            Self::FileUnreadable(p) => write!(f, "{} cannot be hashed", p.display()),
            Self::MacroNotAllowlisted { dylib, why } => write!(
                f,
                "proc macro {} is not on the allowlist: {why}",
                dylib.display()
            ),
            Self::ExternNotListed(p) => write!(
                f,
                "dep-info lists no library, so -Zbinary-dep-depinfo had no effect ({} is an extern)",
                p.display()
            ),
            Self::OutputMissing(name) => write!(f, "expected output {name} is missing"),
            Self::TokenSeparator => f.write_str("captured text holds a token separator"),
            Self::BuildDirLeak => f.write_str("an output holds a build directory path"),
            Self::ManifestDirMissing => f.write_str("CARGO_MANIFEST_DIR is not set"),
        }
    }
}

impl Unpublished {
    /// The policy reason for a refusal that is a decision, not a fault of the run.
    #[must_use]
    pub fn policy(&self) -> Option<RustcPolicy> {
        match self {
            Self::MacroNotAllowlisted { dylib, why } => {
                Some(RustcPolicy::ProcMacroNotAllowlisted {
                    dylib: dylib.clone(),
                    why: why.clone(),
                })
            }
            _ => None,
        }
    }

    /// The counter key for a refusal that is neither a policy decision nor a store fault.
    #[must_use]
    pub fn reason_key(&self) -> Option<String> {
        match self {
            Self::Raced(_) => Some("raced".to_owned()),
            Self::FileRefused(_, why) => Some(format!("refused:{}", why.name())),
            _ => None,
        }
    }
}

enum Stop {
    Skip(Unpublished),
    Fail(Error),
}

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Self::Fail(e)
    }
}

impl From<Unpublished> for Stop {
    fn from(u: Unpublished) -> Self {
        Self::Skip(u)
    }
}

impl From<kiln_store::StoreError> for Stop {
    fn from(e: kiln_store::StoreError) -> Self {
        Self::Fail(e.into())
    }
}

type Gate<T> = std::result::Result<T, Stop>;

/// Applies the publish gates and stores the outputs and the action record.
///
/// # Errors
/// Returns an error when a store write fails. A gate failure is `Skipped`, not an error.
pub fn publish(s: &Session<'_>, k1: &K1, m: &Miss<'_>) -> Result<Published> {
    match build_record(s, k1, m) {
        Ok(record) => {
            s.services.actions.publish(&record)?;
            Ok(Published::Yes)
        }
        Err(Stop::Skip(reason)) => Ok(Published::Skipped(reason)),
        Err(Stop::Fail(e)) => Err(e),
    }
}

fn build_record(s: &Session<'_>, k1: &K1, m: &Miss<'_>) -> Gate<Record> {
    let (Some(stdout), Some(stderr)) = (m.run.stdout.as_deref(), m.run.stderr.as_deref()) else {
        return Err(Unpublished::IncompleteCapture.into());
    };
    settle(m)?;
    let dep_path = s.out_dir.join(dep_info_name(s));
    let dep_info = fs::read(&dep_path)
        .ok()
        .and_then(|t| DepInfo::parse(&t))
        .ok_or(Unpublished::DepInfoUnreadable)?;
    let mut reads = file_reads(s, m, &dep_info)?;
    let readers = macro_readers(s, m, &dep_info)?;
    reads.extend(twin_absence(s, &dep_info));
    reads.extend(absence_facts(s, &dep_info));
    reads.extend(env_facts(s, &dep_info));
    if !readers.is_empty() {
        reads.extend(manifest_facts(s, &readers)?);
    }
    let (mut outputs, paths) = store_outputs(s)?;
    let template = dep_info
        .template(s.roots)
        .ok_or(Unpublished::TokenSeparator)?;
    let (Some(out), Some(err)) = (
        s.roots.tokenize_bytes(stdout),
        s.roots.tokenize_bytes(stderr),
    ) else {
        return Err(Unpublished::TokenSeparator.into());
    };
    reads.extend(leak_fact(s, &paths, &[&template, &out, &err])?);
    outputs.push(Output {
        role: Role::new("dep-info"),
        exposure: Exposure::Auxiliary,
        form: Form::Template,
        name: dep_info_name(s),
        blob: BlobKey(s.services.publish_bytes(&template)?),
        size: template.len() as u64,
    });
    let kind = key::kind();
    Ok(Record {
        v: FORMAT_VERSION,
        k1: *k1,
        k2: Record::k2(&kind, k1, &reads)?,
        tool: s
            .toolchain
            .version_text
            .lines()
            .next()
            .unwrap_or("")
            .to_owned(),
        kind,
        label: s.unit.crate_name.to_string(),
        reads,
        outputs,
        stdout_blob: blob_of(s, &out)?,
        stderr_blob: blob_of(s, &err)?,
        created_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
    })
}

/// Reads every declared input again. A digest that moved means the run saw another input
/// than the key names, so nothing is published and nothing is retried.
fn settle(m: &Miss<'_>) -> Gate<()> {
    for (path, before) in m.declared {
        match reread(path) {
            Answer::Have(now) if now == *before => {}
            Answer::Have(_) | Answer::Absent => {
                return Err(Unpublished::Raced(path.clone()).into());
            }
            Answer::Refused(why) => {
                return Err(Unpublished::FileRefused(path.clone(), why).into());
            }
        }
    }
    Ok(())
}

fn blob_of(s: &Session<'_>, text: &[u8]) -> Result<Option<BlobKey>> {
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some(BlobKey(s.services.publish_bytes(text)?)))
}

fn dep_info_name(s: &Session<'_>) -> String {
    format!("{}{}.d", s.unit.crate_name, s.unit.extra_filename)
}

/// Gates P1 to P3 and N7, then one file fact per dep-info path.
fn file_reads(s: &Session<'_>, m: &Miss<'_>, info: &DepInfo) -> Gate<Vec<Read>> {
    info.check_sha256(|p| hash_file(&absolute(s.cwd, p)).ok().map(Digest::to_hex))
        .map_err(|fault| match fault {
            ChecksumFault::Algorithm(a) => Unpublished::ChecksumAlgorithm(a),
            ChecksumFault::Unreadable(p) => Unpublished::FileUnreadable(p),
            ChecksumFault::Mismatch(p) => Unpublished::ChecksumMismatch(p),
        })?;
    let mut reads = Vec::new();
    for file in info.files() {
        let path = absolute(s.cwd, file);
        if !m.snapshot.unchanged(&path, m.run_start) {
            return Err(Unpublished::Raced(path).into());
        }
        let digest = match s.services.digests.answer(&path) {
            Answer::Have(d) => d,
            Answer::Absent => return Err(Unpublished::Raced(path).into()),
            Answer::Refused(why) => return Err(Unpublished::FileRefused(path, why).into()),
        };
        reads.push(Read::File {
            path: s.roots.tokenize_path(file),
            digest,
        });
    }
    Ok(reads)
}

/// With the dep-info proof, the loaded dynamic libraries are the proc macros that ran.
/// Each must pass the allowlist, or the result stays out of the store.
/// A dep-info with no library file at all shows that `-Zbinary-dep-depinfo` had no effect.
/// An `--extern` file that rustc never loaded is not listed. It stays a key input.
fn macro_readers(s: &Session<'_>, m: &Miss<'_>, info: &DepInfo) -> Gate<BTreeSet<String>> {
    let mut readers = BTreeSet::new();
    if s.toolchain.channel == Channel::Stable {
        return Ok(readers);
    }
    let listed: BTreeSet<PathBuf> = info.files().iter().map(|f| absolute(s.cwd, f)).collect();
    let lists_libraries = listed.iter().any(|p| {
        p.extension()
            .is_some_and(|e| matches!(e.to_str(), Some("rlib" | "rmeta" | "dylib" | "so")))
    });
    if !lists_libraries && let Some(ext) = s.unit.externs.iter().find_map(|e| e.path.as_ref()) {
        return Err(Unpublished::ExternNotListed(absolute(s.cwd, ext)).into());
    }
    for dylib in listed
        .iter()
        .filter(|p| crate::gather::is_dylib(p) && !p.starts_with(&s.toolchain.sysroot))
    {
        match m.allowlist.attest(dylib, s.cwd) {
            Ok(attested) => readers.extend(attested.reader),
            Err(why) => {
                return Err(Unpublished::MacroNotAllowlisted {
                    dylib: dylib.clone(),
                    why,
                }
                .into());
            }
        }
    }
    Ok(readers)
}

/// Rustc fails when two files of one crate match in two search directories. A copy of a
/// loaded library under the same name in another search directory must therefore be absent.
fn twin_absence(s: &Session<'_>, info: &DepInfo) -> Option<Read> {
    if s.toolchain.channel == Channel::Stable {
        return None;
    }
    let files: BTreeSet<_> = info
        .files()
        .iter()
        .filter(|file| {
            file.extension()
                .is_some_and(|e| matches!(e.to_str(), Some("rlib" | "rmeta" | "dylib" | "so")))
        })
        .map(|file| s.roots.tokenize_path(file))
        .collect();
    let dirs: BTreeSet<_> = s
        .unit
        .link_dirs
        .iter()
        .filter(|d| d.is_rust_search_dir())
        .map(|d| s.roots.tokenize_path(&d.path))
        .collect();
    (!files.is_empty() && !dirs.is_empty()).then(|| Read::Unique {
        files: files.into_iter().collect(),
        dirs: dirs.into_iter().collect(),
    })
}

/// Class 13: a module file `n.rs` can be shadowed by a new `n/mod.rs`, and the reverse.
fn absence_facts(s: &Session<'_>, info: &DepInfo) -> Vec<Read> {
    let root = absolute(s.cwd, &s.unit.input);
    let mut facts = BTreeSet::new();
    for file in info.files() {
        let path = absolute(s.cwd, file);
        if path == root || path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        if let Some(other) = module_complement(file) {
            facts.insert(s.roots.tokenize_path(&other));
        }
    }
    facts
        .into_iter()
        .map(|path| Read::Absent { path })
        .collect()
}

fn module_complement(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?;
    if name == "mod.rs" {
        let dir = path.parent()?;
        return Some(dir.with_extension("rs"));
    }
    Some(path.with_extension("").join("mod.rs"))
}

fn env_facts(s: &Session<'_>, info: &DepInfo) -> Vec<Read> {
    let names: BTreeSet<&str> = info.env_names().collect();
    names
        .into_iter()
        .map(|name| {
            let name = EnvName(name.to_owned());
            Read::Env {
                digest: s
                    .services
                    .env_hasher
                    .digest(&name, std::env::var_os(&name.0).as_deref()),
                name,
            }
        })
        .collect()
}

fn manifest_facts(s: &Session<'_>, readers: &BTreeSet<String>) -> Gate<Vec<Read>> {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR").ok_or(Unpublished::ManifestDirMissing)?;
    Ok(manifest::choose(readers, Path::new(&dir), s.cargo_home)
        .into_iter()
        .map(|(spec, digest)| Read::Derived {
            spec: SpecId(spec),
            digest,
        })
        .collect())
}

type Stored = (Vec<Output>, Vec<PathBuf>);

fn store_outputs(s: &Session<'_>) -> Gate<Stored> {
    let mut outputs = Vec::new();
    let mut paths = Vec::new();
    for (emit, name) in s.unit.output_names() {
        if emit == Emit::DepInfo {
            continue;
        }
        let path = s.out_dir.join(&name);
        if !path.is_file() {
            return Err(Unpublished::OutputMissing(name).into());
        }
        let key = s.services.store.publish(&path)?;
        let size = fs::metadata(&path).context(path.display())?.len();
        let (role, exposure) = match emit {
            Emit::Link => (Role::new("rlib"), rlib_exposure(s)),
            _ => (Role::new("rmeta"), Exposure::Interface),
        };
        outputs.push(Output {
            role,
            exposure,
            form: Form::File,
            name,
            blob: BlobKey(key),
            size,
        });
        paths.push(path);
    }
    Ok((outputs, paths))
}

/// An rlib carries the metadata that dependents read unless rustc keeps it in a separate file.
fn rlib_exposure(s: &Session<'_>) -> Exposure {
    if s.unit.keeps_metadata_separate() {
        Exposure::Implementation
    } else {
        Exposure::Interface
    }
}

/// Class 6.4, post-run part: a root that K1 does not pin must not sit in the artifact
/// unless the record pins it too. With a remapped working directory, the key does not pin it,
/// so its path in an output (for example from `env!("CARGO_MANIFEST_DIR")`) pins the record.
/// `texts` are the tokenized text outputs.
fn leak_fact(s: &Session<'_>, paths: &[PathBuf], texts: &[&[u8]]) -> Gate<Option<Read>> {
    let floating = [RootName::new(session::TARGET), RootName::new(session::OUT)];
    let cwd = [RootName::new(session::CWD)];
    let remapped = s.path_mode == PathMode::Remapped;
    let mut pinned = Vec::new();
    let mut in_cwd = false;
    for path in paths {
        let bytes = fs::read(path).context(path.display())?;
        if s.roots.contains_root_text(&bytes, &floating) && pinned.is_empty() {
            let target = RootName::new(session::TARGET);
            if s.roots.root(&target).is_none() {
                return Err(Unpublished::BuildDirLeak.into());
            }
            pinned.push(target);
        }
        in_cwd |= remapped && s.roots.contains_root_text(&bytes, &cwd);
    }
    in_cwd |= remapped && texts.iter().any(|t| s.roots.contains_root_text(t, &cwd));
    if in_cwd {
        pinned.extend(cwd);
    }
    Ok((!pinned.is_empty()).then(|| Read::Roots {
        digest: s.roots.digest_of(&pinned),
        names: pinned,
    }))
}
