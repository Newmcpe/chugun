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
    /// Set for executables, whose debug map holds the path of each linked library.
    pub path: Option<String>,
}

/// What only an executable adds to the key.
pub struct LinkKey {
    pub identity: Digest,
    /// The output directory with root tokens. The debug map holds the path of each object.
    pub out_dir: String,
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
    pub link: Option<LinkKey>,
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
    if let Some(link) = &input.link {
        h.str("unit-kind", "executable");
        h.digest("link-identity", &link.identity);
        h.str("link-out-dir", &link.out_dir);
        h.str("link-flags", "oso-prefix/target-root/v1");
    }
    hash_opts(&mut h, &input.opts);
    h.os("input", &input.input_path);
    for e in &input.externs {
        h.str("extern", &format!("{}{}", e.prefix, e.name));
        if let Some(d) = &e.digest {
            h.digest("extern-digest", d);
        }
        if let Some(path) = &e.path {
            h.str("extern-path", path);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(text: &str) -> Digest {
        Digest::of(text.as_bytes())
    }

    fn input(out_dir: &str, extern_path: &str) -> KeyInput {
        KeyInput {
            toolchain: digest("toolchain"),
            channel: Channel::Stable,
            sysroot: PathBuf::from("/sysroot"),
            target_spec: TargetSpec::Unspecified,
            roots: digest("roots"),
            path_mode: PathMode::Remapped,
            proof: ClosureProof::Argv,
            opts: Vec::new(),
            input_path: OsString::from("app/src/main.rs"),
            externs: vec![ExternInput {
                prefix: String::new(),
                name: "a".into(),
                digest: Some(digest("rlib")),
                path: Some(extern_path.into()),
            }],
            link_dirs: Vec::new(),
            search_files: Vec::new(),
            env: Vec::new(),
            root_source: digest("source"),
            loader_override: None,
            dylibs: Vec::new(),
            link: Some(LinkKey {
                identity: digest("linker"),
                out_dir: out_dir.into(),
            }),
        }
    }

    #[test]
    fn an_executable_key_follows_the_paths_that_reach_its_debug_map() {
        let base = derive(&input(
            "$TARGET/build/app/h/out",
            "$TARGET/build/a/h/out/liba.rlib",
        ));
        let again = derive(&input(
            "$TARGET/build/app/h/out",
            "$TARGET/build/a/h/out/liba.rlib",
        ));
        let other_out = derive(&input(
            "$TARGET/build/app/g/out",
            "$TARGET/build/a/h/out/liba.rlib",
        ));
        let other_extern = derive(&input(
            "$TARGET/build/app/h/out",
            "$TARGET/build/a/g/out/liba.rlib",
        ));
        assert_eq!(base, again);
        assert_ne!(base, other_out);
        assert_ne!(base, other_extern);
    }

    #[test]
    fn a_new_linker_identity_gives_a_new_key() {
        let mut changed = input("$TARGET/o", "$TARGET/e");
        changed.link.as_mut().unwrap().identity = digest("another linker");
        assert_ne!(derive(&input("$TARGET/o", "$TARGET/e")), derive(&changed));
    }
}
