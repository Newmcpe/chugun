use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Size {
    pub(crate) apparent: u64,
    pub(crate) physical: u64,
}

impl Size {
    pub(crate) fn add(&mut self, other: Size) {
        self.apparent += other.apparent;
        self.physical += other.physical;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Category {
    TestExe,
    BinExe,
    Rlib,
    Rmeta,
    DebugInfo,
    Dylib,
    BuildScriptRun,
    Fingerprint,
    Other,
}

impl Category {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Category::TestExe => "exe_test",
            Category::BinExe => "exe_bin",
            Category::Rlib => "rlib",
            Category::Rmeta => "rmeta",
            Category::DebugInfo => "debuginfo",
            Category::Dylib => "dylib",
            Category::BuildScriptRun => "build_script_run",
            Category::Fingerprint => "fingerprint",
            Category::Other => "other",
        }
    }
}

pub(crate) type Breakdown = BTreeMap<Category, Size>;

/// Hardlinked files count once per `seen` set. APFS clones are not visible to `lstat`.
pub(crate) fn measure(
    dir: &Path,
    is_test: bool,
    seen: &mut HashSet<(u64, u64)>,
) -> io::Result<Breakdown> {
    let mut out = Breakdown::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = match fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in entries.flatten() {
            // The entry is gone since the listing, so it uses no space.
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            let size = Size {
                apparent: meta.len(),
                physical: meta.blocks() * 512,
            };
            if meta.is_dir() {
                stack.push(entry.path());
            }
            if meta.is_dir() || (meta.nlink() > 1 && !seen.insert((meta.dev(), meta.ino()))) {
                continue;
            }
            let rel = entry.path().strip_prefix(dir).map(Path::to_path_buf);
            let category = classify(&rel.unwrap_or_default(), meta.permissions().mode(), is_test);
            out.entry(category).or_default().add(size);
        }
    }
    Ok(out)
}

fn classify(rel: &Path, mode: u32, is_test: bool) -> Category {
    let in_dsym = rel
        .components()
        .any(|c| c.as_os_str().to_string_lossy().ends_with(".dSYM"));
    let top = rel.components().next().map(Component::as_os_str);
    let ext = rel.extension().and_then(|e| e.to_str());
    match (top.and_then(|t| t.to_str()), ext) {
        _ if in_dsym => Category::DebugInfo,
        (Some("fingerprint"), _) | (_, Some("d")) => Category::Fingerprint,
        (Some("run"), _) => Category::BuildScriptRun,
        (_, Some("o" | "dwo" | "dwp")) => Category::DebugInfo,
        (_, Some("rlib")) => Category::Rlib,
        (_, Some("rmeta")) => Category::Rmeta,
        (_, Some("dylib" | "so" | "dll")) => Category::Dylib,
        (_, None) if mode & 0o111 != 0 && is_test => Category::TestExe,
        (_, None) if mode & 0o111 != 0 => Category::BinExe,
        _ => Category::Other,
    }
}
