use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::Refused;
use crate::depinfo::DepInfo;
use kiln_action::digest::{Digest, KeyHasher};
use kiln_action::error::{Context, Result};
use kiln_action::roots::absolute;

const GLOBAL: &str = include_str!("../../allowlist/registry.toml");

#[derive(Deserialize)]
struct GlobalFile {
    #[serde(default, rename = "macro")]
    entries: Vec<Entry>,
    /// Reviewed library versions that the source check of a macro skips.
    #[serde(default)]
    base: Vec<BaseEntry>,
}

#[derive(Deserialize)]
struct BaseEntry {
    name: String,
    version: String,
}

#[derive(Deserialize, Clone)]
struct Entry {
    name: String,
    version: String,
    class: Class,
    reader: Option<String>,
    /// Byte strings that the dylib must not hold. A macro crate has a feature that adds impure
    /// code. That code holds a literal that the feature-off build lacks, so the literal
    /// shows the feature.
    #[serde(default)]
    forbid_literals: Vec<String>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Class {
    Safe,
    Manifest,
    /// The macro reads `CARGO_MANIFEST_DIR` joined with its string literal argument, and
    /// nothing else.
    Package,
}

#[derive(Deserialize)]
struct ProjectFile {
    #[serde(default, rename = "workspace-macro")]
    macros: Vec<ProjectEntry>,
}

#[derive(Deserialize)]
struct ProjectEntry {
    name: String,
}

pub struct Allowlist {
    registry: Vec<Entry>,
    base: Vec<(String, String)>,
    workspace: Vec<String>,
    project_root: Option<PathBuf>,
    cargo_home: Option<PathBuf>,
    identity: Digest,
}

/// A macro that passed the allowlist. `reader` names the manifest projection spec, if any.
#[derive(Debug, PartialEq, Eq)]
pub struct Attested {
    pub reader: Option<String>,
}

impl Allowlist {
    /// Loads the global list and the nearest project `kiln.toml` above `cwd`.
    /// The project file lists workspace macros only. Registry macros come from the global list.
    ///
    /// # Errors
    /// Returns an error when a list file cannot be read or parsed.
    pub fn load(cwd: &Path, cargo_home: Option<PathBuf>) -> Result<Self> {
        let global = match std::env::var_os("KILN_ALLOWLIST") {
            Some(path) => fs::read_to_string(&path).context("read KILN_ALLOWLIST")?,
            None => GLOBAL.to_owned(),
        };
        let parsed = toml::from_str::<GlobalFile>(&global).context("parse global allowlist")?;
        let registry = parsed.entries;
        let base = parsed
            .base
            .into_iter()
            .map(|b| (b.name, b.version))
            .collect();
        let project = cwd
            .ancestors()
            .map(|d| d.join("kiln.toml"))
            .find(|p| p.is_file());
        let mut identity = KeyHasher::new("allowlist/v1");
        identity.str("global", &global);
        let (workspace, project_root) = match project {
            Some(file) => {
                let text = fs::read_to_string(&file).context(file.display())?;
                identity.str("project", &text);
                let parsed: ProjectFile = toml::from_str(&text).context(file.display())?;
                let names = parsed
                    .macros
                    .into_iter()
                    .map(|m| normalize(&m.name))
                    .collect();
                (names, file.parent().map(Path::to_path_buf))
            }
            None => (Vec::new(), None),
        };
        Ok(Self {
            registry,
            base,
            workspace,
            project_root,
            cargo_home,
            identity: identity.finish(),
        })
    }

    /// Digest of the list texts. A change of a list changes every key that relies on it.
    #[must_use]
    pub fn identity(&self) -> Digest {
        self.identity
    }

    /// Resolves the identity of a proc-macro dylib and checks it against the lists.
    /// Identity comes from the dep-info file that Cargo leaves next to the dylib.
    /// A macro whose identity cannot be resolved is not attested.
    ///
    /// # Errors
    /// Returns the reason when the macro is not attested.
    pub fn attest(&self, dylib: &Path, cwd: &Path) -> std::result::Result<Attested, Refused> {
        let stem = dylib
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("lib"))
            .ok_or_else(|| Refused::new("macro dylib name"))?;
        let (name, _hash) = stem
            .rsplit_once('-')
            .ok_or_else(|| Refused::new("macro dylib name has no hash"))?;
        let dep_file = dylib.with_file_name(format!("{stem}.d"));
        let text = fs::read(&dep_file)
            .map_err(|_| Refused::new(format!("no dep-info for macro {name}")))?;
        let root = DepInfo::parse(&text)
            .and_then(|d| root_source(d.files()).cloned())
            .ok_or_else(|| Refused::new(format!("unreadable dep-info for macro {name}")))?;
        let root = absolute(cwd, &root);
        if let Some(pkg) = self.registry_package(&root) {
            return self.attest_registry(&pkg, name, dylib, &root, cwd);
        }
        let in_project = self
            .project_root
            .as_ref()
            .is_some_and(|p| root.starts_with(p));
        if in_project && self.workspace.contains(&normalize(name)) {
            return Ok(Attested { reader: None });
        }
        self.scan(&root, name, None, cwd)
            .map_err(|why| Refused::new(format!("macro {name} is not on the allowlist, and {why}")))
    }

    /// The source check: a macro whose closure names no construct that reads the world needs
    /// no list entry.
    fn scan(
        &self,
        root: &Path,
        crate_name: &str,
        version: Option<&str>,
        cwd: &Path,
    ) -> std::result::Result<Attested, Refused> {
        super::scan::pure(&super::scan::Inputs {
            root,
            crate_name,
            version,
            cwd,
            cargo_home: self.cargo_home.as_deref(),
            base: &self.base,
        })
        .map(|()| Attested { reader: None })
    }

    /// The `Cargo.lock` that the source check reads for a call in `cwd`.
    #[must_use]
    pub fn lock_file(&self, cwd: &Path) -> Option<PathBuf> {
        super::scan::workspace_lock(cwd, self.cargo_home.as_deref())
    }

    fn registry_package(&self, source: &Path) -> Option<String> {
        let base = self.cargo_home.as_ref()?.join("registry").join("src");
        let rest = source.strip_prefix(base).ok()?;
        let mut parts = rest.components();
        parts.next()?;
        Some(parts.next()?.as_os_str().to_str()?.to_owned())
    }

    fn attest_registry(
        &self,
        pkg: &str,
        name: &str,
        dylib: &Path,
        root: &Path,
        cwd: &Path,
    ) -> std::result::Result<Attested, Refused> {
        let (pkg_name, version) =
            split_package_dir(pkg).ok_or_else(|| Refused::new("registry package dir name"))?;
        if normalize(pkg_name) != normalize(name) {
            return Err(Refused::new(format!(
                "macro {name} sources belong to {pkg_name}"
            )));
        }
        let Some(entry) = self
            .registry
            .iter()
            .find(|e| normalize(&e.name) == normalize(pkg_name) && e.version == version)
        else {
            return self.scan(root, name, Some(version), cwd).map_err(|why| {
                Refused::new(format!("macro {pkg} is not on the allowlist, and {why}"))
            });
        };
        if !entry.forbid_literals.is_empty() {
            let bytes = fs::read(dylib)
                .map_err(|e| Refused::new(format!("read macro dylib {name}: {e}")))?;
            if let Some(found) = entry
                .forbid_literals
                .iter()
                .find(|l| holds(&bytes, l.as_bytes()))
            {
                return Err(Refused::new(format!(
                    "macro {pkg} holds the literal {found:?} of a feature that kiln does not support"
                )));
            }
        }
        if entry.class == Class::Package {
            return Ok(Attested {
                reader: Some(super::manifest::PACKAGE.to_owned()),
            });
        }
        let reader = (entry.class == Class::Manifest)
            .then(|| entry.reader.clone())
            .flatten();
        if entry.class == Class::Manifest && reader.is_none() {
            return Err(Refused::new(format!(
                "macro {pkg} has no manifest reader spec"
            )));
        }
        Ok(Attested { reader })
    }
}

fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && memchr::memmem::find(haystack, needle).is_some()
}

fn normalize(name: &str) -> String {
    name.replace('-', "_")
}

/// Splits `name-1.2.3` at the first dash that is followed by a semantic version.
fn split_package_dir(dir: &str) -> Option<(&str, &str)> {
    dir.match_indices('-').find_map(|(at, _)| {
        let version = &dir[at + 1..];
        let core = version.split(['-', '+']).next()?;
        let numeric = core.split('.').count() == 3
            && core
                .split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        numeric.then(|| (&dir[..at], version))
    })
}

/// The crate root among the dep-info files. rustc lists the source files from the crate root
/// on. A driver puts its own inputs first: clippy names `clippy.toml`, and a lint driver names
/// its binary. None of them is Rust source.
fn root_source(files: &[PathBuf]) -> Option<&PathBuf> {
    files
        .iter()
        .find(|f| f.extension().is_some_and(|e| e == "rs"))
}
