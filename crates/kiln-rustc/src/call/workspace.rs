//! A workspace wrapper that the project `kiln.toml` declares as a known driver.
//!
//! The declaration names the script that Cargo runs, the binary that the script runs, the
//! variables and files that the driver reads besides the inputs of rustc, and the extension of
//! a side file that the driver writes next to the metadata of each crate and reads again for
//! each crate that it loads.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use kiln_action::digest::{Digest, KeyHasher};
use kiln_action::error::{Context, Error, Result};
use kiln_action::snapshot::{Answer, DigestCache};

#[derive(Deserialize)]
struct ProjectFile {
    #[serde(default, rename = "workspace-wrapper")]
    wrappers: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    script: PathBuf,
    binary: PathBuf,
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    files: Vec<PathBuf>,
    sidecar: Option<String>,
}

/// A wrapper that the project declared, with the key part that the declaration yields.
#[derive(Clone, Debug)]
pub struct Declared {
    pub identity: Digest,
    pub sidecar: Option<String>,
}

pub enum Found {
    Undeclared,
    BinaryMissing(PathBuf),
    Declared(Declared),
}

/// The declaration for `script` in the nearest `kiln.toml` above `cwd`.
///
/// # Errors
/// Returns an error when the file cannot be read or parsed, or a declared input is unreadable.
pub fn find(script: &Path, cwd: &Path, cache: &DigestCache) -> Result<Found> {
    let Some(file) = cwd
        .ancestors()
        .map(|d| d.join("kiln.toml"))
        .find(|p| p.is_file())
    else {
        return Ok(Found::Undeclared);
    };
    let text = fs::read_to_string(&file).context(file.display())?;
    let parsed: ProjectFile = toml::from_str(&text).context(file.display())?;
    let base = file.parent().unwrap_or(cwd);
    let Ok(wanted) = fs::canonicalize(cwd.join(script)) else {
        return Ok(Found::Undeclared);
    };
    let Some(entry) = parsed
        .wrappers
        .iter()
        .find(|e| fs::canonicalize(base.join(&e.script)).is_ok_and(|p| p == wanted))
    else {
        return Ok(Found::Undeclared);
    };
    let binary = base.join(&entry.binary);
    let Ok(binary) = fs::canonicalize(&binary) else {
        return Ok(Found::BinaryMissing(binary));
    };
    let mut h = KeyHasher::new("workspace-wrapper/v1");
    h.digest("script", &digest_of(&wanted, cache)?);
    h.digest("binary", &digest_of(&binary, cache)?);
    for name in &entry.env {
        h.str("env-name", name);
        match std::env::var_os(name) {
            Some(value) => h.os("env-value", &value),
            None => h.str("env-unset", ""),
        }
    }
    for file in &entry.files {
        let path = base.join(file);
        h.str("file", &file.to_string_lossy());
        match cache.answer(&path) {
            Answer::Have(d) => h.digest("file-digest", &d),
            Answer::Absent => h.str("file-absent", ""),
            Answer::Refused(why) => {
                return Err(Error::new(format!(
                    "{} is refused: {}",
                    path.display(),
                    why.name()
                )));
            }
        }
    }
    h.str("sidecar", entry.sidecar.as_deref().unwrap_or(""));
    Ok(Found::Declared(Declared {
        identity: h.finish(),
        sidecar: entry.sidecar.clone(),
    }))
}

fn digest_of(path: &Path, cache: &DigestCache) -> Result<Digest> {
    cache.answer(path).have(path)
}
