//! `K1` as a pure function of an explicit input snapshot. This module reads no file and no
//! environment variable. The module `gather` fills the snapshot.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::args::Opt;
use crate::path_mode::PathMode;
use crate::policy::RustcPolicy;
use crate::toolchain::Channel;
use kiln_action::digest::{ActionKind, Digest, EnvDigest, EnvName, K1, KeyHasher};

/// Hash of the adapter sources that define keys and records, computed by `build.rs`.
pub const PRODUCER: &str = env!("KILN_PRODUCER");

/// The action kind. It carries the producer identity, so a change of key code never reuses
/// an old key or record. The rustc identity is a separate part of the key.
#[must_use]
pub fn kind() -> ActionKind {
    ActionKind(format!("rustc-compile/{}", &PRODUCER[..32]))
}

/// How the wrapper proves which proc macros ran.
pub enum ClosureProof {
    /// Stable: any proc-macro dylib in reach means pass-through, and K1 holds the search
    /// directory contents.
    Argv,
    /// Unstable: binary dep-info lists the files that rustc loaded. They become reads of the
    /// record. The digest names the allowlist that judged the macros of the record.
    DepInfo(Digest),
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

pub struct LinkDirInput {
    pub kind: String,
    pub path: String,
}

pub struct EnvInput {
    pub name: EnvName,
    pub digest: EnvDigest,
}

pub struct KeyInput {
    pub toolchain: Digest,
    pub channel: Channel,
    pub sysroot: PathBuf,
    pub target_spec: TargetSpec,
    pub roots: Digest,
    pub path_mode: PathMode,
    pub proof: ClosureProof,
    pub opts: Vec<Opt>,
    pub input_path: OsString,
    pub externs: Vec<ExternInput>,
    pub link_dirs: Vec<LinkDirInput>,
    pub search_files: Vec<SearchFile>,
    pub env: Vec<EnvInput>,
    pub root_source: Digest,
    pub loader_override: Option<String>,
    pub dylibs: Vec<PathBuf>,
}

/// Policy checks that decide whether the unit may enter the cache at all.
///
/// # Errors
/// Returns the policy that disables caching for this unit.
pub fn check_policy(input: &KeyInput) -> Result<(), RustcPolicy> {
    if let Some(name) = &input.loader_override {
        return Err(RustcPolicy::LoaderEnvironment(name.clone()));
    }
    if let TargetSpec::Ambiguous(_) = input.target_spec {
        return Err(RustcPolicy::TargetNameViaSearchPath);
    }
    if input.channel == Channel::Stable
        && let Some(dylib) = input.dylibs.first()
    {
        return Err(RustcPolicy::ProcMacroOnStable(dylib.clone()));
    }
    Ok(())
}

#[must_use]
pub fn derive(input: &KeyInput) -> K1 {
    let mut h = KeyHasher::for_action(&kind());
    h.str("phase", "k1");
    h.digest("toolchain", &input.toolchain);
    h.digest("roots", &input.roots);
    h.os("sysroot", input.sysroot.as_os_str());
    h.str("path-mode", &input.path_mode.key_marker());
    match &input.proof {
        ClosureProof::Argv => h.str("closure-proof", "argv"),
        ClosureProof::DepInfo(allowlist) => {
            h.str("closure-proof", "dep-info");
            h.digest("allowlist", allowlist);
        }
    }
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
    for dir in &input.link_dirs {
        h.str("link-dir-kind", &dir.kind);
        h.str("link-dir", &dir.path);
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
