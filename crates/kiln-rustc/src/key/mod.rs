//! `K1` as a pure function of an explicit input snapshot. This module reads no file and no
//! environment variable. `gather` fills the snapshot.

pub mod gather;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::PathBuf;

use crate::args::Opt;
use kiln_action::digest::{ActionKind, Digest, EnvDigest, EnvName, K1, KeyHasher};

pub const KIND: &str = "rustc-compile/v1";
use crate::policy::RustcPolicy;
use crate::toolchain::Channel;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DepInfoFlag {
    Off,
    On,
}

pub enum TargetSpec {
    Unspecified,
    Builtin(String),
    /// A target name that `RUST_TARGET_PATH` could resolve to a JSON file.
    Ambiguous(String),
    Json(Digest),
}

pub struct ExternInput {
    pub prefix: String,
    pub name: String,
    pub digest: Option<Digest>,
}

pub struct SearchFile {
    pub name: OsString,
    pub digest: Digest,
}

pub struct EnvInput {
    pub name: EnvName,
    pub digest: EnvDigest,
}

/// Result of the allowlist check for one proc-macro dylib. `Ok` holds the manifest reader spec.
pub struct MacroInput {
    pub dylib: PathBuf,
    pub attestation: Result<Option<String>, String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ManifestDir {
    Present,
    Missing,
}

pub struct KeyInput {
    pub toolchain: Digest,
    pub channel: Channel,
    pub target_spec: TargetSpec,
    pub roots: Digest,
    pub depinfo_flag: DepInfoFlag,
    pub opts: Vec<Opt>,
    pub input_path: OsString,
    pub externs: Vec<ExternInput>,
    pub search_files: Vec<SearchFile>,
    pub env: Vec<EnvInput>,
    pub root_source: Digest,
    pub loader_override: Option<String>,
    pub macros: Vec<MacroInput>,
    pub manifest_dir: ManifestDir,
}

/// What the proc-macro closure of a unit requires from the record.
pub struct Closure {
    pub macro_dylibs: BTreeSet<PathBuf>,
    pub manifest_readers: BTreeSet<String>,
}

/// Policy checks that decide whether the unit may enter the cache at all.
///
/// # Errors
/// Returns the policy that disables caching for this unit.
pub fn check_policy(input: &KeyInput) -> Result<Closure, RustcPolicy> {
    if let Some(name) = &input.loader_override {
        return Err(RustcPolicy::LoaderEnvironment(name.clone()));
    }
    if let TargetSpec::Ambiguous(_) = input.target_spec {
        return Err(RustcPolicy::TargetNameViaSearchPath);
    }
    let mut closure = Closure {
        macro_dylibs: BTreeSet::new(),
        manifest_readers: BTreeSet::new(),
    };
    for m in &input.macros {
        if input.channel == Channel::Stable {
            return Err(RustcPolicy::ProcMacroOnStable(m.dylib.clone()));
        }
        match &m.attestation {
            Ok(reader) => closure.manifest_readers.extend(reader.clone()),
            Err(why) => {
                return Err(RustcPolicy::ProcMacroNotAllowlisted {
                    dylib: m.dylib.clone(),
                    why: why.clone(),
                });
            }
        }
        closure.macro_dylibs.insert(m.dylib.clone());
    }
    if !closure.manifest_readers.is_empty() && input.manifest_dir == ManifestDir::Missing {
        return Err(RustcPolicy::ManifestDirMissing);
    }
    Ok(closure)
}

#[must_use]
pub fn derive(input: &KeyInput) -> K1 {
    let mut h = KeyHasher::for_action(&ActionKind(KIND.to_owned()));
    h.str("phase", "k1");
    h.digest("toolchain", &input.toolchain);
    h.digest("roots", &input.roots);
    h.str(
        "binary-dep-depinfo",
        match input.depinfo_flag {
            DepInfoFlag::On => "1",
            DepInfoFlag::Off => "0",
        },
    );
    match &input.target_spec {
        TargetSpec::Unspecified => h.str("target", ""),
        TargetSpec::Builtin(t) | TargetSpec::Ambiguous(t) => h.str("target-builtin", t),
        TargetSpec::Json(d) => h.digest("target-json", d),
    }
    hash_opts(&mut h, &input.opts);
    h.os("input", &input.input_path);
    for e in &input.externs {
        h.str("extern", &format!("{}{}", e.prefix, e.name));
        if let Some(d) = &e.digest {
            h.digest("extern-digest", d);
        }
    }
    for f in &input.search_files {
        h.os("search-file", &f.name);
        h.digest("search-digest", &f.digest);
    }
    for e in &input.env {
        h.str("env-name", &e.name.0);
        h.str("env-digest", &e.digest.to_text());
    }
    h.digest("root-source", &input.root_source);
    K1(h.finish())
}

fn hash_opts(h: &mut KeyHasher, opts: &[Opt]) {
    let mut cfgs = Vec::new();
    for Opt { flag, value } in opts {
        let value = value.as_deref().unwrap_or_default();
        match flag.as_str() {
            "--out-dir" | "-L" | "--extern" => {}
            "--cfg" | "--check-cfg" => cfgs.push((flag.as_str(), value)),
            _ => {
                h.str("flag", flag);
                h.os("value", value);
            }
        }
    }
    cfgs.sort();
    for (flag, value) in cfgs {
        h.str("cfg-flag", flag);
        h.os("cfg", value);
    }
}
