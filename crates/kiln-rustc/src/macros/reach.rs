use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use kiln_action::digest::KeyHasher;
use kiln_action::roots::absolute;
use kiln_action::services::Services;
use kiln_action::snapshot::Answer;

use crate::depinfo::DepInfo;

/// Proves that the code of a unit cannot invoke the proc macro `dylib`, which rustc only
/// loaded as a dependency of a dependency.
///
/// A unit invokes a macro by a path that starts at a crate name. With no `--extern` for the
/// macro, the name comes from `extern crate` through a `-L dependency` directory, or from a
/// re-export in a crate that the unit loaded. A re-export names the macro crate under its
/// library name or under a rename in a manifest. Another loaded proc macro can also emit
/// such a path, and an allowlisted macro holds each crate name that it emits as text in its
/// sources. So each source of the unit and of each loaded library may name the macro
/// crate only as `name::macro!`, which invokes a macro and exports nothing. The path in
/// such an invocation resolves where the code expands, so it fails in a unit without the
/// crate.
///
/// A library whose sources passed keeps a marker under the store, keyed by the digest of
/// the library. The metadata of a library holds a hash of each source, and no source is
/// newer than the dep-info, so the same digest means the same sources.
///
/// # Errors
/// Returns the file that names the macro crate in another form, or whose check cannot be
/// made: a library with no dep-info, a source newer than its dep-info, an unreadable file
/// or manifest.
pub fn unreachable(
    cwd: &Path,
    sysroot: &Path,
    listed: &BTreeSet<PathBuf>,
    dylib: &Path,
    services: &Services,
) -> Result<(), PathBuf> {
    let lib = library_name(dylib).ok_or_else(|| dylib.to_path_buf())?;
    let own = BTreeSet::from([lib.clone()]);
    for file in listed.iter().filter(|p| !is_library(p)) {
        scan(file, &own)?;
    }
    for library in listed
        .iter()
        .filter(|p| is_library(p) && *p != dylib && !p.starts_with(sysroot))
    {
        let (sources, dep_file) = library_sources(cwd, library).ok_or_else(|| library.clone())?;
        let stamp = modified(&dep_file).ok_or_else(|| dep_file.clone())?;
        let mut aliases = own.clone();
        if let Some(root) = sources.first() {
            aliases.extend(renames(root, &lib).ok_or_else(|| root.clone())?);
        }
        if let Some(source) = sources
            .iter()
            .find(|s| modified(s).is_none_or(|m| m > stamp))
        {
            return Err(source.clone());
        }
        let marker = marker(services, library, &aliases);
        if marker.as_ref().is_some_and(|m| m.exists()) {
            continue;
        }
        for source in &sources {
            scan(source, &aliases)?;
        }
        if let Some(marker) = marker {
            let _ = fs::create_dir_all(services.root.join("reach"));
            let _ = fs::File::create(marker);
        }
    }
    Ok(())
}

fn marker(services: &Services, library: &Path, aliases: &BTreeSet<String>) -> Option<PathBuf> {
    let Answer::Have(digest) = services.digests.answer(library) else {
        return None;
    };
    let mut h = KeyHasher::new("reach/v1");
    for alias in aliases {
        h.str("alias", alias);
    }
    h.digest("library", &digest);
    Some(services.root.join("reach").join(h.finish().to_hex()))
}

fn library_name(dylib: &Path) -> Option<String> {
    let stem = dylib.file_stem()?.to_str()?.strip_prefix("lib")?;
    Some(stem.rsplit_once('-')?.0.to_owned())
}

fn is_library(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| matches!(e.to_str(), Some("rlib" | "rmeta" | "dylib" | "so")))
}

fn modified(path: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// The sources of a library from the dep-info file that cargo keeps beside it, crate root
/// first, and the path of that dep-info file.
fn library_sources(cwd: &Path, library: &Path) -> Option<(Vec<PathBuf>, PathBuf)> {
    let stem = library.file_stem()?.to_str()?.strip_prefix("lib")?;
    let dep_file = library.with_file_name(format!("{stem}.d"));
    let info = DepInfo::parse(&fs::read(&dep_file).ok()?)?;
    let sources = info
        .files()
        .iter()
        .filter(|p| !is_library(p))
        .map(|p| absolute(cwd, p))
        .collect();
    Some((sources, dep_file))
}

/// The names under which the manifests above `root` rename the package of `lib`. `None`
/// means that a manifest that mentions the package cannot be read.
fn renames(root: &Path, lib: &str) -> Option<BTreeSet<String>> {
    let dashed = lib.replace('_', "-");
    let mut found = BTreeSet::new();
    for dir in root.ancestors().skip(1) {
        let manifest = dir.join("Cargo.toml");
        let Ok(text) = fs::read_to_string(&manifest) else {
            continue;
        };
        if !text.contains(lib) && !text.contains(&dashed) {
            continue;
        }
        let table: toml::Table = toml::from_str(&text).ok()?;
        collect_renames(&table, lib, &mut found);
    }
    Some(found)
}

fn collect_renames(table: &toml::Table, lib: &str, found: &mut BTreeSet<String>) {
    const KINDS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
    let mut tables: Vec<&toml::Table> = KINDS
        .iter()
        .filter_map(|k| table.get(*k)?.as_table())
        .collect();
    if let Some(targets) = table.get("target").and_then(toml::Value::as_table) {
        for target in targets.values().filter_map(toml::Value::as_table) {
            tables.extend(KINDS.iter().filter_map(|k| target.get(*k)?.as_table()));
        }
    }
    if let Some(deps) = table
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(toml::Value::as_table)
    {
        tables.push(deps);
    }
    for deps in tables {
        for (key, value) in deps {
            let package = value
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key);
            if package.replace('-', "_") == lib {
                found.insert(key.replace('-', "_"));
            }
        }
    }
}

fn scan(file: &Path, aliases: &BTreeSet<String>) -> Result<(), PathBuf> {
    let bytes = fs::read(file).map_err(|_| file.to_path_buf())?;
    for alias in aliases {
        for at in memchr::memmem::find_iter(&bytes, alias.as_bytes()) {
            if !names_only_an_invocation(&bytes, at, alias.len()) {
                return Err(file.to_path_buf());
            }
        }
    }
    Ok(())
}

/// Whether the occurrence at `at` is part of a longer identifier, in a line comment, or
/// `name::macro!`.
fn names_only_an_invocation(bytes: &[u8], at: usize, len: usize) -> bool {
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    if at > 0 && bytes.get(at - 1).copied().is_some_and(ident) {
        return true;
    }
    let rest = bytes.get(at + len..).unwrap_or_default();
    if rest.first().copied().is_some_and(ident) {
        return true;
    }
    let line_start = bytes
        .get(..at)
        .and_then(|b| memchr::memrchr(b'\n', b))
        .map_or(0, |n| n + 1);
    let line = bytes.get(line_start..at).unwrap_or_default();
    if line.trim_ascii_start().starts_with(b"//") {
        return true;
    }
    let Some(path) = rest.strip_prefix(b"::") else {
        return false;
    };
    let name = path.iter().take_while(|b| ident(**b)).count();
    name > 0 && path.first().is_some_and(|b| !b.is_ascii_digit()) && path.get(name) == Some(&b'!')
}
