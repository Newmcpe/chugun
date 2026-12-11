use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::args::Emit;
use crate::depinfo::DepInfo;
use crate::digest::{Digest, hash_file};
use crate::error::{Context, Error, Result};
use crate::key::Prepared;
use crate::manifest;
use crate::record::{FORMAT_VERSION, LEAK_TOKENS, Output, Read, Record};
use crate::roots::{Token, absolute};
use crate::run::Run;
use crate::session::Session;
use crate::snapshot::Snapshot;

pub struct Miss<'a> {
    pub prepared: &'a Prepared,
    pub snapshot: &'a Snapshot,
    pub run: &'a Run,
    pub run_start_ns: i128,
    pub depinfo_flag: bool,
}

pub enum Published {
    Yes,
    Skipped(String),
}

enum Stop {
    Skip(String),
    Fail(Error),
}

impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Self::Fail(e)
    }
}

impl From<String> for Stop {
    fn from(reason: String) -> Self {
        Self::Skip(reason)
    }
}

impl From<&str> for Stop {
    fn from(reason: &str) -> Self {
        Self::Skip(reason.to_owned())
    }
}

type Gate<T> = std::result::Result<T, Stop>;

/// Applies the publish gates and stores the outputs and the action record.
///
/// # Errors
/// Returns an error when a store write fails. A gate failure is `Skipped`, not an error.
pub fn publish(s: &Session<'_>, k1: &Digest, m: &Miss<'_>) -> Result<Published> {
    match build_record(s, k1, m) {
        Ok(record) => {
            s.services.actions.publish(&record)?;
            Ok(Published::Yes)
        }
        Err(Stop::Skip(reason)) => Ok(Published::Skipped(reason)),
        Err(Stop::Fail(e)) => Err(e),
    }
}

fn build_record(s: &Session<'_>, k1: &Digest, m: &Miss<'_>) -> Gate<Record> {
    let (Some(stdout), Some(stderr)) = (m.run.stdout.as_deref(), m.run.stderr.as_deref()) else {
        return Err("captured output is incomplete".into());
    };
    let dep_path = s.out_dir.join(dep_info_name(s));
    let dep_info = fs::read(&dep_path)
        .ok()
        .and_then(|t| DepInfo::parse(&t))
        .ok_or("dep-info is missing or unreadable")?;
    let mut reads = file_reads(s, m, &dep_info)?;
    reads.extend(absence_facts(s, &dep_info));
    reads.extend(env_facts(s, &dep_info));
    if !m.prepared.manifest_readers.is_empty() {
        reads.extend(manifest_facts(s, m)?);
    }
    let (mut outputs, paths) = store_outputs(s)?;
    reads.extend(leak_fact(s, &paths)?);
    let template = dep_info
        .template(s.roots)
        .ok_or("dep-info holds a token separator")?;
    outputs.push(Output {
        role: "dep-info".into(),
        name: dep_info_name(s),
        blob: s.services.publish_bytes(&template)?.to_string(),
        size: template.len() as u64,
        template: true,
    });
    let (Some(out), Some(err)) = (tokenize(s, stdout), tokenize(s, stderr)) else {
        return Err("captured output holds a token separator".into());
    };
    Ok(Record {
        v: FORMAT_VERSION,
        k1: *k1,
        k2: Record::k2(k1, &reads)?,
        tool: s
            .toolchain
            .version_text
            .lines()
            .next()
            .unwrap_or("")
            .to_owned(),
        kind: "rustc-unit".into(),
        crate_name: s.unit.crate_name.clone(),
        reads,
        outputs,
        stdout_blob: blob_of(s, &out)?,
        stderr_blob: blob_of(s, &err)?,
        exit: 0,
        created_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
    })
}

fn tokenize(s: &Session<'_>, text: &[u8]) -> Option<Vec<u8>> {
    s.roots.tokenize_bytes(text)
}

fn blob_of(s: &Session<'_>, text: &[u8]) -> Result<Option<String>> {
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some(s.services.publish_bytes(text)?.to_string()))
}

fn dep_info_name(s: &Session<'_>) -> String {
    format!("{}{}.d", s.unit.crate_name, s.unit.extra_filename)
}

/// Gates P1 to P3 and N7, then one file fact per dep-info path.
fn file_reads(s: &Session<'_>, m: &Miss<'_>, info: &DepInfo) -> Gate<Vec<Read>> {
    for sum in info.checksums() {
        if sum.algorithm != "sha256" {
            return Err(format!("unsupported checksum algorithm {}", sum.algorithm).into());
        }
        let ours =
            hash_file(&absolute(s.cwd, &sum.path)).map_err(|e| format!("checksum file: {e}"))?;
        if ours.to_hex() != sum.hex {
            return Err("rustc checksum differs from ours".into());
        }
    }
    check_closure(s, m, info)?;
    let mut reads = Vec::new();
    for file in info.files() {
        let path = absolute(s.cwd, file);
        if !m.snapshot.unchanged(&path, m.run_start_ns) {
            return Err(format!("{} changed during the run", path.display()).into());
        }
        let digest = s
            .services
            .digests
            .file_digest(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        reads.push(Read::File {
            path: s.roots.tokenize_path(&path),
            digest,
        });
    }
    Ok(reads)
}

/// Canary for the closure derived from argv. Needs `-Zbinary-dep-depinfo`.
fn check_closure(s: &Session<'_>, m: &Miss<'_>, info: &DepInfo) -> Gate<()> {
    if !m.depinfo_flag {
        return Ok(());
    }
    let listed: BTreeSet<PathBuf> = info.files().iter().map(|f| absolute(s.cwd, f)).collect();
    let sysroot = &s.toolchain.sysroot;
    for dylib in listed
        .iter()
        .filter(|p| is_dylib(p) && !p.starts_with(sysroot))
    {
        if !m.prepared.macro_dylibs.contains(dylib) {
            return Err(
                format!("macro {} is outside the computed closure", dylib.display()).into(),
            );
        }
    }
    for ext in s.unit.externs.iter().filter_map(|e| e.path.as_ref()) {
        if !listed.contains(&absolute(s.cwd, ext)) {
            return Err("dep-info does not list an extern, so the flag had no effect".into());
        }
    }
    Ok(())
}

fn is_dylib(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("dylib" | "so")
    )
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
        if let Some(other) = module_complement(&path) {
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
    let hasher = &s.services.env_hasher;
    let names: BTreeSet<&str> = info.env_names().collect();
    names
        .into_iter()
        .map(|name| Read::Env {
            name: name.to_owned(),
            digest: hasher
                .digest(name, std::env::var_os(name).as_deref())
                .to_text(),
        })
        .collect()
}

fn manifest_facts(s: &Session<'_>, m: &Miss<'_>) -> Gate<Vec<Read>> {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR").ok_or("CARGO_MANIFEST_DIR is not set")?;
    Ok(
        manifest::choose(&m.prepared.manifest_readers, Path::new(&dir), s.cargo_home)
            .into_iter()
            .map(|(spec, digest)| Read::Manifest { spec, digest })
            .collect(),
    )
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
            return Err("an expected output is missing".into());
        }
        let key = s.services.store.publish(&path).map_err(Error::from)?;
        let size = fs::metadata(&path).context(path.display())?.len();
        let role = if emit == Emit::Link { "rlib" } else { "rmeta" };
        outputs.push(Output {
            role: role.into(),
            name,
            blob: key.to_string(),
            size,
            template: false,
        });
        paths.push(path);
    }
    Ok((outputs, paths))
}

/// Class 6.4, post-run part: a root that K1 does not pin must not sit in the artifact
/// unless the record pins it too.
fn leak_fact(s: &Session<'_>, paths: &[PathBuf]) -> Gate<Option<Read>> {
    for path in paths {
        let bytes = fs::read(path).context(path.display())?;
        if s.roots.contains_root_text(&bytes, &LEAK_TOKENS) {
            if s.roots.root(Token::Target).is_none() {
                return Err("an output holds a build directory path".into());
            }
            return Ok(Some(Read::Roots {
                digest: s.roots.floating_digest(),
            }));
        }
    }
    Ok(None)
}
