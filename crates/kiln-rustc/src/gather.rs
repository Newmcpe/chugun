//! The impure half of key derivation: reads the environment and the file system.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::allowlist::Allowlist;
use crate::args::Unit;
use crate::key::{
    DepInfoFlag, EnvInput, ExternInput, KeyInput, MacroInput, ManifestDir, SearchFile, TargetSpec,
};
use crate::session;
use crate::toolchain::Toolchain;
use kiln_action::digest::{Digest, EnvHasher, EnvName, hash_file};
use kiln_action::error::{Context, Error, Result};
use kiln_action::roots::{RootName, Roots, absolute};
use kiln_action::snapshot::DigestCache;

const KEY_ENV: &[&str] = &[
    "MACOSX_DEPLOYMENT_TARGET",
    "IPHONEOS_DEPLOYMENT_TARGET",
    "TVOS_DEPLOYMENT_TARGET",
    "XROS_DEPLOYMENT_TARGET",
    "SDKROOT",
    "RUSTC_BOOTSTRAP",
    "RUST_TARGET_PATH",
    "RUSTC_FORCE_RUSTC_VERSION",
    "RUSTC_OVERRIDE_VERSION_STRING",
    "DYLD_FALLBACK_LIBRARY_PATH",
];

const CARGO_SKIP_EXACT: &[&str] = &[
    "CARGO_MAKEFLAGS",
    "CARGO_TARGET_DIR",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_HOME",
    "CARGO_INCREMENTAL",
];

const CARGO_SKIP_PREFIX: &[&str] = &[
    "CARGO_BUILD_",
    "CARGO_REGISTRIES_",
    "CARGO_TERM_",
    "CARGO_NET_",
    "CARGO_HTTP_",
];

pub struct Gather<'a> {
    pub unit: &'a Unit,
    pub toolchain: &'a Toolchain,
    pub roots: &'a Roots,
    pub cache: &'a DigestCache,
    pub env_hasher: &'a EnvHasher,
    pub allowlist: &'a Allowlist,
    pub cwd: &'a Path,
    pub depinfo_flag: DepInfoFlag,
}

pub struct Gathered {
    pub input: KeyInput,
    pub known_files: Vec<PathBuf>,
}

/// # Errors
/// Returns an error when an input file cannot be read.
pub fn gather(g: &Gather<'_>) -> Result<Gathered> {
    let root_path = absolute(g.cwd, &g.unit.input);
    let mut known_files = vec![root_path.clone()];
    let externs = externs(g, &mut known_files)?;
    let (search_files, dylibs) = search_files(g, &mut known_files)?;
    let mut dylib_set = dylibs;
    dylib_set.extend(
        g.unit
            .externs
            .iter()
            .filter_map(|e| e.path.as_ref())
            .filter(|p| is_dylib(p))
            .map(|p| absolute(g.cwd, p)),
    );
    let macros = dylib_set
        .into_iter()
        .map(|dylib| MacroInput {
            attestation: g.allowlist.attest(&dylib, g.cwd).map(|a| a.reader),
            dylib,
        })
        .collect();
    let input = KeyInput {
        toolchain: g
            .toolchain
            .identity(g.unit.target.as_deref(), g.cache)
            .context("toolchain identity")?,
        channel: g.toolchain.channel,
        target_spec: target_spec(g)?,
        roots: g.roots.digest_of(&[
            RootName::new(session::CWD),
            RootName::new(session::CARGO_HOME),
        ]),
        depinfo_flag: g.depinfo_flag,
        opts: g.unit.opts.clone(),
        input_path: g.unit.input.clone().into_os_string(),
        externs,
        search_files,
        env: environment(g.env_hasher),
        root_source: hash_file(&root_path).context("root source")?,
        loader_override: loader_override(),
        macros,
        manifest_dir: if std::env::var_os("CARGO_MANIFEST_DIR").is_some() {
            ManifestDir::Present
        } else {
            ManifestDir::Missing
        },
    };
    Ok(Gathered { input, known_files })
}

fn loader_override() -> Option<String> {
    std::env::vars_os()
        .map(|(k, _)| k)
        .find(|k| {
            k != "DYLD_FALLBACK_LIBRARY_PATH"
                && (k.as_bytes().starts_with(b"DYLD_") || k == "LD_PRELOAD")
        })
        .map(|k| k.to_string_lossy().into_owned())
}

fn target_spec(g: &Gather<'_>) -> Result<TargetSpec> {
    let Some(target) = g.unit.target.as_deref() else {
        return Ok(TargetSpec::Unspecified);
    };
    if Path::new(target).extension().is_some_and(|e| e == "json") {
        let path = absolute(g.cwd, Path::new(target));
        return Ok(TargetSpec::Json(hash_file(&path).context("target spec")?));
    }
    let search_path = std::env::var_os("RUST_TARGET_PATH").is_some_and(|v| !v.is_empty());
    Ok(if search_path {
        TargetSpec::Ambiguous(target.to_owned())
    } else {
        TargetSpec::Builtin(target.to_owned())
    })
}

fn externs(g: &Gather<'_>, known: &mut Vec<PathBuf>) -> Result<Vec<ExternInput>> {
    g.unit
        .externs
        .iter()
        .map(|e| {
            let digest = match &e.path {
                Some(path) => {
                    let path = absolute(g.cwd, path);
                    let d = g.cache.file_digest(&path).context(path.display())?;
                    known.push(path);
                    Some(d)
                }
                None => None,
            };
            Ok(ExternInput {
                prefix: e.prefix.clone(),
                name: e.name.clone(),
                digest,
            })
        })
        .collect()
}

/// Every library file in a Rust search directory can be loaded by rustc, so its content
/// is a key input. The same holds for static archives in native search directories,
/// which rustc bundles into an rlib. A `.rmeta` stands for its `.rlib`, because an rlib may still be in
/// progress while a pipelined dependent starts.
fn search_files(
    g: &Gather<'_>,
    known: &mut Vec<PathBuf>,
) -> Result<(Vec<SearchFile>, BTreeSet<PathBuf>)> {
    let mut found = Vec::new();
    let mut dylibs = BTreeSet::new();
    for dir in g
        .unit
        .link_dirs
        .iter()
        .filter(|d| d.is_rust_search_dir() || d.is_native_dir())
    {
        let Ok(listing) = fs::read_dir(absolute(g.cwd, &dir.path)) else {
            continue;
        };
        let mut files: Vec<PathBuf> = listing.flatten().map(|e| e.path()).collect();
        files.sort();
        let metas: BTreeSet<OsString> = files
            .iter()
            .filter(|p| p.extension() == Some(OsStr::new("rmeta")))
            .filter_map(|p| p.file_stem().map(OsStr::to_os_string))
            .collect();
        for file in files {
            let ext = file.extension().and_then(OsStr::to_str).unwrap_or("");
            let shadowed = ext == "rlib" && file.file_stem().is_some_and(|s| metas.contains(s));
            let wanted = if dir.is_native_dir() {
                ext == "a"
            } else {
                matches!(ext, "rmeta" | "rlib" | "dylib" | "so")
            };
            if !wanted || shadowed || !file.is_file() {
                continue;
            }
            if is_dylib(&file) {
                dylibs.insert(file.clone());
            }
            let digest: Digest = g
                .cache
                .file_digest(&file)
                .map_err(|e| Error::new(format!("{}: {e}", file.display())))?;
            found.push(SearchFile {
                name: file.file_name().unwrap_or_default().to_owned(),
                digest,
            });
            known.push(file);
        }
    }
    Ok((found, dylibs))
}

pub fn is_dylib(path: &Path) -> bool {
    matches!(
        path.extension().and_then(OsStr::to_str),
        Some("dylib" | "so")
    )
}

fn environment(hasher: &EnvHasher) -> Vec<EnvInput> {
    let mut names: BTreeSet<EnvName> = KEY_ENV.iter().map(|n| EnvName((*n).to_owned())).collect();
    names.extend(
        std::env::vars_os()
            .filter_map(|(k, _)| k.into_string().ok())
            .filter(|k| is_cargo_key_var(k))
            .map(EnvName),
    );
    names
        .into_iter()
        .map(|name| EnvInput {
            digest: hasher.digest(&name, std::env::var_os(&name.0).as_deref()),
            name,
        })
        .collect()
}

fn is_cargo_key_var(name: &str) -> bool {
    name.starts_with("CARGO_")
        && !CARGO_SKIP_EXACT.contains(&name)
        && !CARGO_SKIP_PREFIX.iter().any(|p| name.starts_with(p))
}
