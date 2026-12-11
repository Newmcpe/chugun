use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::digest::{Digest, KeyHasher};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Token {
    Out,
    Target,
    Cwd,
    CargoHome,
    Sysroot,
}

const SEP: u8 = 0x1f;

impl Token {
    const ALL: [Self; 5] = [
        Self::Out,
        Self::Target,
        Self::Cwd,
        Self::CargoHome,
        Self::Sysroot,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Out => "OUT",
            Self::Target => "TARGET",
            Self::Cwd => "CWD",
            Self::CargoHome => "CARGO_HOME",
            Self::Sysroot => "SYSROOT",
        }
    }

    fn marker(self) -> Vec<u8> {
        let mut m = vec![SEP];
        m.extend_from_slice(self.name().as_bytes());
        m.push(SEP);
        m
    }

    fn path_prefix(self) -> String {
        format!("${}", self.name())
    }
}

/// Directory roots of one invocation. Records name paths by token, so a consumer resolves
/// every path against its own roots.
pub struct Roots {
    entries: Vec<(Token, PathBuf)>,
    cwd: PathBuf,
}

impl Roots {
    #[must_use]
    pub fn new(
        cwd: &Path,
        cwd_alias: Option<PathBuf>,
        out_dir: Option<&Path>,
        cargo_home: Option<PathBuf>,
        sysroot: &Path,
    ) -> Self {
        let mut entries = vec![(Token::Cwd, cwd.to_path_buf())];
        entries.extend(cwd_alias.map(|a| (Token::Cwd, a)));
        if let Some(out) = out_dir {
            let out = absolute(cwd, out);
            if let Some(target) = target_root(&out) {
                entries.push((Token::Target, target));
            }
            entries.push((Token::Out, out));
        }
        entries.extend(cargo_home.map(|c| (Token::CargoHome, c)));
        entries.push((Token::Sysroot, sysroot.to_path_buf()));
        entries.retain(|(_, p)| p.as_os_str().len() > 1);
        entries.sort_by_key(|(_, p)| std::cmp::Reverse(p.as_os_str().len()));
        Self {
            entries,
            cwd: cwd.to_path_buf(),
        }
    }

    #[must_use]
    pub fn root(&self, token: Token) -> Option<&Path> {
        self.entries
            .iter()
            .find(|(t, _)| *t == token)
            .map(|(_, p)| p.as_path())
    }

    #[must_use]
    pub fn tokenize_path(&self, path: &Path) -> String {
        let abs = absolute(&self.cwd, path);
        for (token, root) in &self.entries {
            if let Ok(rest) = abs.strip_prefix(root) {
                let prefix = token.path_prefix();
                return if rest.as_os_str().is_empty() {
                    prefix
                } else {
                    format!("{prefix}/{}", rest.display())
                };
            }
        }
        abs.display().to_string()
    }

    #[must_use]
    pub fn resolve(&self, tokenized: &str) -> Option<PathBuf> {
        let Some(rest) = tokenized.strip_prefix('$') else {
            return Some(PathBuf::from(tokenized));
        };
        let (name, tail) = rest.split_once('/').unwrap_or((rest, ""));
        let token = Token::ALL.into_iter().find(|t| t.name() == name)?;
        let root = self.root(token)?;
        Some(if tail.is_empty() {
            root.to_path_buf()
        } else {
            root.join(tail)
        })
    }

    /// Replaces root strings in captured output by tokens. Returns `None` when the text
    /// already holds a token separator, because the expansion would then be ambiguous.
    #[must_use]
    pub fn tokenize_bytes(&self, text: &[u8]) -> Option<Vec<u8>> {
        if text.contains(&SEP) {
            return None;
        }
        let mut out = text.to_vec();
        for (token, root) in &self.entries {
            out = replace_all(&out, root.as_os_str().as_bytes(), &token.marker());
        }
        Some(out)
    }

    #[must_use]
    pub fn expand_bytes(&self, text: &[u8]) -> Option<Vec<u8>> {
        let mut out = text.to_vec();
        for token in Token::ALL {
            let marker = token.marker();
            if memchr::memmem::find(&out, &marker).is_some() {
                let root = self.root(token)?;
                out = replace_all(&out, &marker, root.as_os_str().as_bytes());
            }
        }
        Some(out)
    }

    #[must_use]
    pub fn contains_root_text(&self, haystack: &[u8], tokens: &[Token]) -> bool {
        self.entries
            .iter()
            .filter(|(t, _)| tokens.contains(t))
            .any(|(_, p)| memchr::memmem::find(haystack, p.as_os_str().as_bytes()).is_some())
    }

    /// Digest of the roots that `K1` pins: the working directory and the Cargo home.
    #[must_use]
    pub fn pinned_digest(&self) -> Digest {
        let mut h = KeyHasher::new("roots/v1");
        h.os("cwd", self.cwd.as_os_str());
        let cargo_home = self.root(Token::CargoHome);
        h.os(
            "cargo_home",
            cargo_home.map_or(&OsString::new()[..], Path::as_os_str),
        );
        h.finish()
    }

    /// Digest of the roots that `K1` does not pin.
    #[must_use]
    pub fn floating_digest(&self) -> Digest {
        let mut h = KeyHasher::new("roots-floating/v1");
        let target = self.root(Token::Target);
        h.os(
            "target",
            target.map_or(&OsString::new()[..], Path::as_os_str),
        );
        h.finish()
    }
}

#[must_use]
pub fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn target_root(out_dir: &Path) -> Option<PathBuf> {
    out_dir
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "build" || n == "deps"))
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

fn replace_all(text: &[u8], needle: &[u8], with: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut last = 0;
    for at in memchr::memmem::find_iter(text, needle) {
        out.extend_from_slice(&text[last..at]);
        out.extend_from_slice(with);
        last = at + needle.len();
    }
    out.extend_from_slice(&text[last..]);
    out
}
