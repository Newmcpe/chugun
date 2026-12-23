use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Map, Value};

const KEY_FIELDS: [&str; 8] = [
    "rustc",
    "features",
    "target",
    "profile",
    "path",
    "rustflags",
    "config",
    "compile_kind",
];

#[derive(Debug)]
pub(crate) struct Identity {
    pub(crate) stem: String,
    pub(crate) key: String,
    pub(crate) fingerprint: u64,
    pub(crate) deps: Vec<u64>,
}

#[derive(Debug)]
pub(crate) struct Version {
    pub(crate) pkg: String,
    pub(crate) hash: String,
    pub(crate) dir: PathBuf,
    pub(crate) identity: Option<Identity>,
    pub(crate) mtime: SystemTime,
}

impl Version {
    pub(crate) fn is_test(&self) -> bool {
        self.identity
            .as_ref()
            .is_some_and(|id| id.stem.starts_with("test-"))
    }
}

pub(crate) fn scan(profile: &Path) -> io::Result<Vec<Version>> {
    let mut versions = Vec::new();
    for pkg in subdirs(&profile.join("build"))? {
        let Some(pkg_name) = pkg.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if pkg_name.starts_with('.') {
            continue;
        }
        for dir in subdirs(&pkg)? {
            let Some(hash) = dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_unit_hash(hash) {
                continue;
            }
            let (identity, mtime) = read_unit(&dir);
            versions.push(Version {
                pkg: pkg_name.to_owned(),
                hash: hash.to_owned(),
                dir: dir.clone(),
                identity,
                mtime,
            });
        }
    }
    Ok(versions)
}

fn subdirs(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            out.push(entry.path());
        }
    }
    Ok(out)
}

fn is_unit_hash(name: &str) -> bool {
    name.len() == 16
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn read_unit(dir: &Path) -> (Option<Identity>, SystemTime) {
    let fingerprint_dir = dir.join("fingerprint");
    let mut mtime = fs::metadata(&fingerprint_dir)
        .and_then(|m| m.modified())
        .or_else(|_| fs::metadata(dir).and_then(|m| m.modified()))
        // korsai-ignore[silent-error]: a version of unknown age counts as new, so it stays
        .unwrap_or(SystemTime::now());
    let Ok(entries) = fs::read_dir(&fingerprint_dir) else {
        return (None, mtime);
    };
    let mut json_stems = Vec::new();
    for entry in entries.flatten() {
        if let Ok(modified) = entry.metadata().and_then(|m| m.modified()) {
            mtime = mtime.max(modified);
        }
        let name = entry.file_name();
        if let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".json")) {
            json_stems.push(stem.to_owned());
        }
    }
    let identity = match json_stems.as_slice() {
        [stem] => read_identity(&fingerprint_dir, stem),
        _ => None,
    };
    (identity, mtime)
}

fn read_identity(fingerprint_dir: &Path, stem: &str) -> Option<Identity> {
    let json = fs::read_to_string(fingerprint_dir.join(format!("{stem}.json"))).ok()?;
    let value: Value = serde_json::from_str(&json).ok()?;
    let mut key = Map::new();
    for field in KEY_FIELDS {
        key.insert(field.to_owned(), value.get(field)?.clone());
    }
    let hash_text = fs::read_to_string(fingerprint_dir.join(stem)).ok()?;
    let fingerprint = decode_fingerprint(hash_text.trim())?;
    let deps = value
        .get("deps")?
        .as_array()?
        .iter()
        .map(|dep| dep.get(3)?.as_u64())
        .collect::<Option<Vec<u64>>>()?;
    Some(Identity {
        stem: stem.to_owned(),
        key: Value::Object(key).to_string(),
        fingerprint,
        deps,
    })
}

/// Cargo writes the fingerprint hash as the hex of its little-endian bytes.
pub(crate) fn decode_fingerprint(text: &str) -> Option<u64> {
    if text.len() != 16 || !text.is_ascii() {
        return None;
    }
    let mut bytes = [0u8; 8];
    for (byte, pair) in bytes.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(u64::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::decode_fingerprint;

    #[test]
    fn fingerprint_file_decodes_to_the_value_dependents_record() {
        assert_eq!(
            decode_fingerprint("e354fb6b023316ad"),
            Some(12_472_212_303_543_751_907)
        );
        assert_eq!(decode_fingerprint("e354fb6b023316"), None);
    }
}
