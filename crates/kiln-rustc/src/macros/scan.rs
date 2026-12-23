use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

use super::Refused;

/// Names that a pure macro never writes: std modules and items that read the file system,
/// the environment, the clock, a process or the network, foreign code, and the span APIs that
/// name a source file. A name matches as a whole identifier after comments and literals are
/// gone, so an alias or a glob import still names it at the import.
const DENIED: &[&str] = &[
    "fs",
    "env",
    "process",
    "net",
    "os",
    "arch",
    "File",
    "OpenOptions",
    "stdin",
    "Stdin",
    "StdinLock",
    "SystemTime",
    "Instant",
    "UNIX_EPOCH",
    "available_parallelism",
    "exists",
    "try_exists",
    "is_file",
    "is_dir",
    "is_symlink",
    "metadata",
    "symlink_metadata",
    "canonicalize",
    "read_dir",
    "read_link",
    "Backtrace",
    "backtrace",
    "asm",
    "global_asm",
    "naked_asm",
    "concat_idents",
    "include",
    "libc",
    "local_file",
    "source_file",
    "SourceFile",
    "tracked",
    "tracked_path",
    "tracked_env",
];

/// Macros that run when the macro crate builds. The digest of the dylib covers their result.
const BUILD_TIME: &[&str] = &["env", "option_env", "include_str", "include_bytes", "file"];

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Ident(String),
    Punct(char),
    Literal,
}

/// The tokens of a Rust source with comments gone and every literal folded to one token.
fn tokens(src: &str) -> Vec<Token> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let ident_char = |c: char| c == '_' || c.is_alphanumeric();
    while let Some(&c) = chars.get(i) {
        let next = chars.get(i + 1).copied();
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && next == Some('/') {
            while chars.get(i).is_some_and(|&c| c != '\n') {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            i = skip_block_comment(&chars, i);
        } else if c == '"' {
            i = skip_string(&chars, i + 1);
            out.push(Token::Literal);
        } else if c == '\'' {
            i = skip_quote(&chars, i, &mut out);
        } else if ident_char(c) {
            let start = i;
            while chars.get(i).is_some_and(|&c| ident_char(c)) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if matches!(word.as_str(), "r" | "br" | "cr")
                && matches!(chars.get(i), Some('"' | '#'))
                && let Some(end) = skip_raw_string(&chars, i)
            {
                i = end;
                out.push(Token::Literal);
                continue;
            }
            if matches!(word.as_str(), "b" | "c") && chars.get(i) == Some(&'"') {
                i = skip_string(&chars, i + 1);
                out.push(Token::Literal);
                continue;
            }
            if word == "r"
                && chars.get(i) == Some(&'#')
                && chars.get(i + 1).is_some_and(|&c| ident_char(c))
            {
                let start = i + 1;
                i = start;
                while chars.get(i).is_some_and(|&c| ident_char(c)) {
                    i += 1;
                }
                out.push(Token::Ident(chars[start..i].iter().collect()));
                continue;
            }
            out.push(Token::Ident(word));
        } else {
            out.push(Token::Punct(c));
            i += 1;
        }
    }
    out
}

fn skip_block_comment(chars: &[char], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < chars.len() {
        match (chars[i], chars.get(i + 1)) {
            ('/', Some('*')) => {
                depth += 1;
                i += 2;
            }
            ('*', Some('/')) => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    i
}

fn skip_string(chars: &[char], mut i: usize) -> usize {
    while let Some(&c) = chars.get(i) {
        i += 1;
        match c {
            '\\' => i += 1,
            '"' => return i,
            _ => {}
        }
    }
    i
}

fn skip_raw_string(chars: &[char], mut i: usize) -> Option<usize> {
    let mut hashes = 0;
    while chars.get(i) == Some(&'#') {
        hashes += 1;
        i += 1;
    }
    if chars.get(i) != Some(&'"') {
        return None;
    }
    i += 1;
    while i < chars.len() {
        if chars[i] == '"' && (1..=hashes).all(|k| chars.get(i + k) == Some(&'#')) {
            return Some(i + 1 + hashes);
        }
        i += 1;
    }
    Some(i)
}

/// A char literal becomes one literal token. A lifetime or a label becomes a quote and the
/// identifier after it.
fn skip_quote(chars: &[char], i: usize, out: &mut Vec<Token>) -> usize {
    match (chars.get(i + 1), chars.get(i + 2)) {
        (Some('\\'), _) => {
            let mut j = i + 2;
            while chars.get(j).is_some_and(|&c| c != '\'') {
                j += 1;
            }
            out.push(Token::Literal);
            j + 1
        }
        (Some(_), Some('\'')) => {
            out.push(Token::Literal);
            i + 3
        }
        _ => {
            out.push(Token::Punct('\''));
            i + 1
        }
    }
}

/// The first construct in `src` that a pure macro does not write, if any.
fn first_denied(src: &str) -> Option<String> {
    let toks = tokens(src);
    let punct = |k: usize, p: char| toks.get(k) == Some(&Token::Punct(p));
    let mut attribute_depth: Option<usize> = None;
    let mut depth = 0usize;
    for (k, tok) in toks.iter().enumerate() {
        match tok {
            Token::Punct('[') => {
                depth += 1;
                if k > 0 && (punct(k - 1, '#') || (k > 1 && punct(k - 1, '!') && punct(k - 2, '#')))
                {
                    attribute_depth.get_or_insert(depth);
                }
            }
            Token::Punct(']') => {
                if attribute_depth == Some(depth) {
                    attribute_depth = None;
                }
                depth = depth.saturating_sub(1);
            }
            Token::Punct('$') if punct(k + 1, '{') => {
                return Some("a metavariable expression".into());
            }
            Token::Ident(word) => {
                let invoked = punct(k + 1, '!')
                    && matches!(toks.get(k + 2), Some(Token::Punct('(' | '[' | '{')));
                if invoked && BUILD_TIME.contains(&word.as_str()) {
                    continue;
                }
                if DENIED.contains(&word.as_str()) {
                    return Some(format!("`{word}`"));
                }
                if word == "extern"
                    && matches!(toks.get(k + 1), Some(Token::Literal | Token::Punct('{')))
                {
                    return Some("a foreign interface".into());
                }
                if attribute_depth.is_some() && matches!(word.as_str(), "path" | "link") {
                    return Some(format!("the attribute `{word}`"));
                }
                if word == "file" && k > 0 && (punct(k - 1, '.') || punct(k - 1, ':')) {
                    return Some("the span file API".into());
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Deserialize)]
struct Manifest {
    package: Option<PackageTable>,
    lib: Option<LibTable>,
    #[serde(default)]
    dependencies: toml::Table,
    #[serde(default)]
    target: toml::Table,
}

#[derive(Deserialize)]
struct PackageTable {
    name: String,
    build: Option<toml::Value>,
}

#[derive(Deserialize)]
struct LibTable {
    name: Option<String>,
    path: Option<String>,
    #[serde(default, rename = "proc-macro")]
    proc_macro: bool,
}

#[derive(Deserialize)]
struct Lock {
    #[serde(default)]
    package: Vec<LockPackage>,
}

#[derive(Deserialize, Clone)]
struct LockPackage {
    name: String,
    version: String,
    source: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

pub struct Inputs<'a> {
    /// The root source file of the macro crate, from its dep-info.
    pub root: &'a Path,
    /// The crate name of the macro dylib. The manifest above the root must build this crate.
    pub crate_name: &'a str,
    /// The version of a registry macro, from the name of its package directory. `None` for
    /// a path package, whose manifest can inherit its version from the workspace.
    pub version: Option<&'a str>,
    pub cwd: &'a Path,
    pub cargo_home: Option<&'a Path>,
    /// Reviewed library versions that the check skips, as `(name, version)`.
    pub base: &'a [(String, String)],
}

/// The `Cargo.lock` of the workspace that runs the compile: the nearest one above `cwd`
/// outside the Cargo home. A packaged crate in the registry can ship its own lock file, which
/// does not describe the build.
#[must_use]
pub fn workspace_lock(cwd: &Path, cargo_home: Option<&Path>) -> Option<PathBuf> {
    cwd.ancestors()
        .filter(|d| cargo_home.is_none_or(|h| !d.starts_with(h)))
        .map(|d| d.join("Cargo.lock"))
        .find(|p| p.is_file())
}

/// Accepts a proc macro when no crate of its closure, except the reviewed base libraries,
/// names a construct that reads the world.
///
/// # Errors
/// Returns the reason when the macro is not accepted.
pub fn pure(inputs: &Inputs<'_>) -> Result<(), Refused> {
    check(inputs).map_err(Refused::new)
}

fn check(inputs: &Inputs<'_>) -> Result<(), String> {
    let root_dir = inputs
        .root
        .ancestors()
        .skip(1)
        .find(|d| d.join("Cargo.toml").is_file())
        .ok_or("the macro has no manifest")?;
    let manifest = read_manifest(root_dir)?;
    let package = manifest
        .package
        .as_ref()
        .ok_or("the macro manifest has no package")?;
    if !manifest.lib.as_ref().is_some_and(|l| l.proc_macro) {
        return Err("the macro manifest is not a proc-macro library".into());
    }
    let lib_name = manifest
        .lib
        .as_ref()
        .and_then(|l| l.name.clone())
        .unwrap_or_else(|| package.name.replace('-', "_"));
    if lib_name != inputs.crate_name {
        return Err(format!(
            "the macro manifest builds {lib_name}, not {}",
            inputs.crate_name
        ));
    }
    check_package(root_dir, &manifest)?;
    if !has_dependencies(&manifest) {
        return Ok(());
    }
    let lock_path = workspace_lock(inputs.cwd, inputs.cargo_home)
        .ok_or("no Cargo.lock above the working directory")?;
    let lock_text =
        fs::read_to_string(&lock_path).map_err(|e| format!("read {}: {e}", lock_path.display()))?;
    let lock: Lock =
        toml::from_str(&lock_text).map_err(|e| format!("parse {}: {e}", lock_path.display()))?;
    let workspace = lock_path.parent().ok_or("lock file has no directory")?;
    let root = lock
        .package
        .iter()
        .filter(|p| p.name == package.name)
        .filter(|p| match inputs.version {
            Some(v) => {
                p.version == v
                    && p.source
                        .as_deref()
                        .is_some_and(|s| s.starts_with("registry+"))
            }
            None => p.source.is_none(),
        })
        .collect::<Vec<_>>();
    let [root] = root.as_slice() else {
        return Err(format!("{} is not one package of Cargo.lock", package.name));
    };
    let version = root.version.clone();
    let closure = closure(&lock, &package.name, &version)?;
    let mut members: Option<BTreeMap<String, Vec<PathBuf>>> = None;
    for pkg in closure
        .iter()
        .filter(|p| !(p.name == package.name && p.version == version))
    {
        if inputs
            .base
            .iter()
            .any(|(n, v)| *n == pkg.name && *v == pkg.version)
        {
            continue;
        }
        let dirs = match &pkg.source {
            None => {
                let found = members.get_or_insert_with(|| path_packages(workspace));
                match found.get(&pkg.name).map(Vec::as_slice) {
                    Some([dir]) => vec![dir.clone()],
                    _ => return Err(format!("no single directory for path package {}", pkg.name)),
                }
            }
            Some(source) if source.starts_with("registry+") => {
                registry_dirs(inputs.cargo_home, &pkg.name, &pkg.version)
            }
            Some(_) => {
                return Err(format!(
                    "{} comes from a source that kiln does not read",
                    pkg.name
                ));
            }
        };
        if dirs.is_empty() {
            return Err(format!("no sources for {}-{}", pkg.name, pkg.version));
        }
        for dir in dirs {
            let m = read_manifest(&dir)?;
            if m.lib.as_ref().is_some_and(|l| l.proc_macro) {
                return Err(format!(
                    "{} is a second proc-macro crate in the closure",
                    pkg.name
                ));
            }
            check_package(&dir, &m).map_err(|e| format!("{}-{}: {e}", pkg.name, pkg.version))?;
        }
    }
    Ok(())
}

fn read_manifest(dir: &Path) -> Result<Manifest, String> {
    let path = dir.join("Cargo.toml");
    let text = fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))
}

fn has_dependencies(m: &Manifest) -> bool {
    !m.dependencies.is_empty()
        || m.target.values().any(|t| {
            t.as_table()
                .and_then(|t| t.get("dependencies"))
                .and_then(toml::Value::as_table)
                .is_some_and(|d| !d.is_empty())
        })
}

/// Checks every Rust source of the package that can be part of its library.
fn check_package(dir: &Path, m: &Manifest) -> Result<(), String> {
    if let Some(path) = m.lib.as_ref().and_then(|l| l.path.as_deref()) {
        let inside = Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !inside {
            return Err(format!("the library path {path} leaves the package"));
        }
    }
    let build: Option<PathBuf> = match m.package.as_ref().and_then(|p| p.build.as_ref()) {
        Some(toml::Value::String(p)) => Some(dir.join(p)),
        Some(toml::Value::Boolean(false)) => None,
        _ => Some(dir.join("build.rs")),
    };
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries =
            fs::read_dir(&current).map_err(|e| format!("read {}: {e}", current.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("read {}: {e}", current.display()))?;
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let kind = entry
                .file_type()
                .map_err(|e| format!("stat {}: {e}", path.display()))?;
            if kind.is_symlink() {
                return Err(format!(
                    "the package holds the symbolic link {}",
                    path.display()
                ));
            }
            if kind.is_dir() {
                let top = current == dir;
                let skipped = name.starts_with('.')
                    || name == "target"
                    || (top && matches!(name.as_ref(), "tests" | "benches" | "examples"))
                    || path.join("Cargo.toml").is_file();
                if !skipped {
                    stack.push(path);
                }
            } else if path.extension().is_some_and(|e| e == "rs")
                && build.as_deref() != Some(path.as_path())
            {
                let text = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
                let text = String::from_utf8_lossy(&text);
                if let Some(found) = first_denied(&text) {
                    let rel = path.strip_prefix(dir).unwrap_or(&path);
                    return Err(format!("{} names {found}", rel.display()));
                }
            }
        }
    }
    Ok(())
}

fn closure(lock: &Lock, name: &str, version: &str) -> Result<Vec<LockPackage>, String> {
    let find = |dep: &str| -> Result<&LockPackage, String> {
        let mut parts = dep.split(' ');
        let name = parts.next().unwrap_or_default();
        let version = parts.next();
        let mut found = lock
            .package
            .iter()
            .filter(|p| p.name == name && version.is_none_or(|v| p.version == v));
        let first = found
            .next()
            .ok_or_else(|| format!("{dep} is not in Cargo.lock"))?;
        if found.next().is_some() {
            return Err(format!("{dep} is ambiguous in Cargo.lock"));
        }
        Ok(first)
    };
    let root = find(&format!("{name} {version}"))?;
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(pkg) = stack.pop() {
        if !seen.insert((pkg.name.clone(), pkg.version.clone())) {
            continue;
        }
        for dep in &pkg.dependencies {
            stack.push(find(dep)?);
        }
        out.push(pkg.clone());
    }
    Ok(out)
}

fn registry_dirs(cargo_home: Option<&Path>, name: &str, version: &str) -> Vec<PathBuf> {
    let Some(home) = cargo_home else {
        return Vec::new();
    };
    fs::read_dir(home.join("registry").join("src"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|index| index.path().join(format!("{name}-{version}")))
        .filter(|d| d.join("Cargo.toml").is_file())
        .collect()
}

/// The directories of the packages under the workspace, by package name.
fn path_packages(workspace: &Path) -> BTreeMap<String, Vec<PathBuf>> {
    let mut out: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    let mut stack = vec![workspace.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if let Ok(m) = read_manifest(&dir)
            && let Some(p) = &m.package
        {
            out.entry(p.name.clone()).or_default().push(dir.clone());
        }
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if entry.file_type().is_ok_and(|t| t.is_dir())
                && !name.starts_with('.')
                && name != "target"
            {
                stack.push(entry.path());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::first_denied;

    #[test]
    fn the_check_finds_each_way_to_reach_the_world() {
        let denied = [
            ("use std::fs;", "`fs`"),
            ("use std::fs as storage;", "`fs`"),
            ("use std::*; fn f() { fs::read(\"x\"); }", "`fs`"),
            ("fn f() { std::env::var(\"X\"); }", "`env`"),
            ("fn f() { r#env::var(\"X\"); }", "`env`"),
            ("fn f() -> bool { p.exists() }", "`exists`"),
            ("fn f() { SystemTime::now(); }", "`SystemTime`"),
            ("extern \"C\" { fn getenv(); }", "a foreign interface"),
            ("extern { fn getenv(); }", "a foreign interface"),
            ("#[path = \"x.rs\"] mod m;", "the attribute `path`"),
            (
                "#[cfg_attr(unix, path = \"x.rs\")] mod m;",
                "the attribute `path`",
            ),
            ("include!(\"gen.rs\");", "`include`"),
            (
                "macro_rules! m { ($a:ident) => { ${concat($a, s)} } }",
                "a metavariable expression",
            ),
            ("fn f(s: Span) { s.file(); }", "the span file API"),
            ("fn f(s: Span) { s.local_file(); }", "`local_file`"),
        ];
        for (src, want) in denied {
            assert_eq!(first_denied(src).as_deref(), Some(want), "{src}");
        }
        let allowed = [
            "#![doc = include_str!(\"../README.md\")]",
            "const V: &str = env!(\"CARGO_PKG_VERSION\");",
            "extern crate proc_macro;",
            "// std::fs::read\nfn f() {}",
            "/* std::env /* nested */ */ fn f() {}",
            "const S: &str = \"std::fs::read\";",
            "const S: &str = r#\"std::fs \"quoted\" \"#;",
            "fn f<'a>(x: &'a str) -> char { 'f' }",
            "fn f() { let path = 1; let file = 2; }",
            "#[derive(Debug)] struct S { path: u8 }",
        ];
        for src in allowed {
            assert_eq!(first_denied(src), None, "{src}");
        }
    }
}
