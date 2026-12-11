use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use kiln_action::digest::{Digest, KeyHasher, hash_file};

pub const FULL: &str = "full";
const BEVY_SPEC: &str = "bevy_macro_utils@0.20.1/1";
const BEVY_READER_SOURCE_SHA256: &str =
    "dbeef4e9ffd11c49158163272c22d6652e0ff75e7e36e02c5a735664732bd558";
const DOCUMENT_FEATURES_SPEC: &str = "document-features@0.2.12/1";

/// Digest of the manifest input named by `spec`. `None` means the spec does not apply,
/// and the caller must use [`FULL`].
#[must_use]
pub fn input_digest(spec: &str, manifest_dir: &Path, cargo_home: Option<&Path>) -> Option<Digest> {
    match spec {
        FULL | DOCUMENT_FEATURES_SPEC => Some(full_digest(manifest_dir)),
        BEVY_SPEC => bevy_projection(manifest_dir, cargo_home?),
        _ => None,
    }
}

/// Picks the narrowest sound spec among `readers` and returns it with its digest.
#[must_use]
pub fn choose(
    readers: &BTreeSet<String>,
    manifest_dir: &Path,
    cargo_home: Option<&Path>,
) -> Vec<(String, Digest)> {
    let mut out = Vec::new();
    for reader in readers {
        let spec = if input_digest(reader, manifest_dir, cargo_home).is_some() {
            reader.as_str()
        } else {
            FULL
        };
        if let Some(d) = input_digest(spec, manifest_dir, cargo_home) {
            out.push((spec.to_owned(), d));
        }
    }
    out.sort();
    out.dedup();
    out
}

fn full_digest(manifest_dir: &Path) -> Digest {
    let mut h = KeyHasher::new("manifest-full/v1");
    for name in ["Cargo.toml", "Cargo.toml.orig"] {
        match hash_file(&manifest_dir.join(name)) {
            Ok(d) => h.digest(name, &d),
            Err(_) => h.str(name, "ABSENT"),
        }
    }
    h.finish()
}

fn bevy_projection(manifest_dir: &Path, cargo_home: &Path) -> Option<Digest> {
    let reader = find_reader(cargo_home, "bevy_macro_utils-0.20.1")?.join("src/bevy_manifest.rs");
    if hash_file(&reader).ok()?.to_hex() != BEVY_READER_SOURCE_SHA256 {
        return None;
    }
    let mut h = KeyHasher::new("manifest-bevy/v1");
    let Ok(text) = fs::read_to_string(manifest_dir.join("Cargo.toml")) else {
        h.str("manifest", "ABSENT");
        return Some(h.finish());
    };
    let table: toml::Table = toml::from_str(&text).ok()?;
    for name in ["dependencies", "dev-dependencies"] {
        let keys: BTreeSet<&str> = match table.get(name) {
            None => BTreeSet::new(),
            Some(toml::Value::Table(t)) => t.keys().map(String::as_str).collect(),
            Some(_) => return None,
        };
        h.str("table", name);
        for key in keys {
            h.str("key", key);
        }
    }
    Some(h.finish())
}

fn find_reader(cargo_home: &Path, dir_name: &str) -> Option<PathBuf> {
    fs::read_dir(cargo_home.join("registry").join("src"))
        .ok()?
        .flatten()
        .map(|index| index.path().join(dir_name))
        .find(|p| p.is_dir())
}
