use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::allowlist::Allowlist;
use crate::args::{Opt, Unit};
use crate::digest::{Digest, EnvHasher, KeyHasher, hash_file};
use crate::roots::{Roots, absolute};
use crate::snapshot::DigestCache;
use crate::toolchain::Toolchain;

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

pub struct Inputs<'a> {
    pub unit: &'a Unit,
    pub toolchain: &'a Toolchain,
    pub roots: &'a Roots,
    pub cache: &'a DigestCache,
    pub env_hasher: &'a EnvHasher,
    pub allowlist: &'a Allowlist,
    pub cwd: &'a Path,
    pub binary_dep_depinfo: bool,
}

pub struct Prepared {
    pub k1: Digest,
    pub macro_dylibs: BTreeSet<PathBuf>,
    pub manifest_readers: BTreeSet<String>,
    pub known_files: Vec<PathBuf>,
}

/// Builds `K1` from declared inputs. `Err` holds the reason the unit is not cacheable.
///
/// # Errors
/// Returns the reason when the unit has an input that the key cannot cover.
pub fn derive(i: &Inputs<'_>) -> Result<Prepared, String> {
    if std::env::vars_os().any(|(k, _)| is_loader_override(&k)) {
        return Err("loader environment variable".into());
    }
    let mut h = KeyHasher::new("k1/v1");
    h.str("kind", "rustc-lib");
    let identity = i
        .toolchain
        .identity(i.unit.target.as_deref(), i.cache)
        .map_err(|e| format!("toolchain identity: {e}"))?;
    h.digest("toolchain", &identity);
    h.digest("target-spec", &target_spec(i)?);
    h.digest("roots", &i.roots.pinned_digest());
    h.str(
        "binary-dep-depinfo",
        if i.binary_dep_depinfo { "1" } else { "0" },
    );
    let mut known = vec![absolute(i.cwd, &i.unit.input)];
    let mut dylibs = BTreeSet::new();
    canonical_args(i, &mut h, &mut known)?;
    search_dirs(i, &mut h, &mut known, &mut dylibs)?;
    environment(i, &mut h);
    let manifest_readers = attest_macros(i, &dylibs)?;
    let root = hash_file(&known[0]).map_err(|e| format!("root source: {e}"))?;
    h.digest("root-source", &root);
    Ok(Prepared {
        k1: h.finish(),
        macro_dylibs: dylibs,
        manifest_readers,
        known_files: known,
    })
}

/// Cargo sets `DYLD_FALLBACK_LIBRARY_PATH` for every rustc run on macOS. Its value is a key input.
/// Other loader variables change what rustc and proc-macro dylibs load.
fn is_loader_override(name: &OsStr) -> bool {
    name != "DYLD_FALLBACK_LIBRARY_PATH"
        && (name.as_bytes().starts_with(b"DYLD_") || name == "LD_PRELOAD")
}

fn target_spec(i: &Inputs<'_>) -> Result<Digest, String> {
    let mut h = KeyHasher::new("target-spec/v1");
    match i.unit.target.as_deref() {
        Some(t) if Path::new(t).extension().is_some_and(|e| e == "json") => {
            let d = hash_file(&absolute(i.cwd, Path::new(t)))
                .map_err(|e| format!("target spec: {e}"))?;
            h.digest("json", &d);
        }
        Some(t) => {
            if std::env::var_os("RUST_TARGET_PATH").is_some_and(|v| !v.is_empty()) {
                return Err("target name may resolve through RUST_TARGET_PATH".into());
            }
            h.str("builtin", t);
        }
        None => h.str("builtin", ""),
    }
    Ok(h.finish())
}

fn canonical_args(
    i: &Inputs<'_>,
    h: &mut KeyHasher,
    known: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let mut cfgs = Vec::new();
    for Opt { flag, value } in &i.unit.opts {
        let value = value.as_deref().unwrap_or(OsStr::new(""));
        match flag.as_str() {
            "--out-dir" | "-L" => {}
            "--cfg" | "--check-cfg" => cfgs.push((flag.as_str(), value)),
            "--extern" => {
                let ext = crate::args::Extern::parse_os(value);
                h.str("extern", &format!("{}{}", ext.prefix, ext.name));
                if let Some(path) = ext.path {
                    let path = absolute(i.cwd, &path);
                    let d = i
                        .cache
                        .file_digest(&path)
                        .map_err(|e| format!("extern {}: {e}", path.display()))?;
                    h.digest("extern-digest", &d);
                    known.push(path);
                }
            }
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
    h.os("input", i.unit.input.as_os_str());
    Ok(())
}

/// Every library file in a Rust search directory can be loaded by rustc, so its content
/// is a key input. A `.rmeta` stands for its `.rlib`, because an rlib may still be in
/// progress while a pipelined dependent starts.
fn search_dirs(
    i: &Inputs<'_>,
    h: &mut KeyHasher,
    known: &mut Vec<PathBuf>,
    dylibs: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    for ext in i.unit.externs.iter().filter_map(|e| e.path.as_ref()) {
        if is_dylib(ext) {
            dylibs.insert(absolute(i.cwd, ext));
        }
    }
    for dir in i.unit.link_dirs.iter().filter(|d| d.is_rust_search_dir()) {
        let dir = absolute(i.cwd, &dir.path);
        let Ok(listing) = fs::read_dir(&dir) else {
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
            if !matches!(ext, "rmeta" | "rlib" | "dylib" | "so") || shadowed || !file.is_file() {
                continue;
            }
            if is_dylib(&file) {
                dylibs.insert(file.clone());
            }
            let d = i
                .cache
                .file_digest(&file)
                .map_err(|e| format!("search dir file: {e}"))?;
            h.os("search-file", file.file_name().unwrap_or_default());
            h.digest("search-digest", &d);
            known.push(file);
        }
    }
    Ok(())
}

fn is_dylib(path: &Path) -> bool {
    matches!(
        path.extension().and_then(OsStr::to_str),
        Some("dylib" | "so")
    )
}

fn environment(i: &Inputs<'_>, h: &mut KeyHasher) {
    let mut put = |name: &str, value: Option<&OsStr>| {
        h.str("env-name", name);
        h.str("env-digest", &i.env_hasher.digest(name, value).to_text());
    };
    for name in KEY_ENV {
        put(name, std::env::var_os(name).as_deref());
    }
    let mut cargo: Vec<(String, OsString)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v)))
        .filter(|(k, _)| is_cargo_key_var(k))
        .collect();
    cargo.sort();
    for (name, value) in &cargo {
        put(name, Some(value));
    }
}

fn is_cargo_key_var(name: &str) -> bool {
    name.starts_with("CARGO_")
        && !CARGO_SKIP_EXACT.contains(&name)
        && !CARGO_SKIP_PREFIX.iter().any(|p| name.starts_with(p))
}

fn attest_macros(i: &Inputs<'_>, dylibs: &BTreeSet<PathBuf>) -> Result<BTreeSet<String>, String> {
    let mut readers = BTreeSet::new();
    if dylibs.is_empty() {
        return Ok(readers);
    }
    if !i.toolchain.unstable_flags {
        return Err("proc-macro dylib in the dependency closure on a stable toolchain".into());
    }
    for dylib in dylibs {
        readers.extend(i.allowlist.attest(dylib, i.cwd)?.reader);
    }
    if !readers.is_empty() && std::env::var_os("CARGO_MANIFEST_DIR").is_none() {
        return Err("manifest reader macro without CARGO_MANIFEST_DIR".into());
    }
    Ok(readers)
}
