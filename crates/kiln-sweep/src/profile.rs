use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::delete::{purge_trash, remove_version};
use crate::lock::{ProfileLock, UnitLock, lock_profile, lock_unit};
use crate::measure::{Size, measure};
use crate::plan::{Verdict, plan};
use crate::report::{Bucket, LockState, ProfileReport, TargetReport};
use crate::scan::{Version, scan};

const MAX_DEPTH: usize = 3;
const NON_PROFILE_DIRS: [&str; 8] = [
    "build",
    "incremental",
    "deps",
    ".fingerprint",
    "examples",
    "doc",
    "package",
    ".kiln-trash",
];

#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub(crate) delete: bool,
    pub(crate) min_age: Duration,
}

pub(crate) fn sweep_target(target: &Path, options: Options) -> TargetReport {
    let mut report = TargetReport {
        path: target.to_path_buf(),
        profiles: Vec::new(),
        legacy_profiles: Vec::new(),
        error: None,
    };
    let mut profiles = Vec::new();
    if let Err(e) = discover(target, 0, &mut profiles) {
        report.error = Some(e.to_string());
        return report;
    }
    profiles.sort();
    let now = SystemTime::now();
    for profile in profiles {
        if profile.join(".fingerprint").exists() {
            report.legacy_profiles.push(profile);
        } else {
            report.profiles.push(sweep_profile(&profile, options, now));
        }
    }
    report
}

fn discover(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) -> io::Result<()> {
    if dir.join("build").is_dir() {
        found.push(dir.to_path_buf());
        return Ok(());
    }
    if depth >= MAX_DEPTH {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let skip = NON_PROFILE_DIRS.iter().any(|n| name == *n);
        if entry.file_type()?.is_dir() && !skip {
            discover(&entry.path(), depth + 1, found).or_else(ignore_unreadable)?;
        }
    }
    Ok(())
}

fn ignore_unreadable(e: io::Error) -> io::Result<()> {
    match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => Ok(()),
        _ => Err(e),
    }
}

fn sweep_profile(path: &Path, options: Options, now: SystemTime) -> ProfileReport {
    let mut report = ProfileReport::new(path.to_path_buf());
    if let Err(e) = fill(&mut report, path, options, now) {
        report.error = Some(e.to_string());
    }
    report
}

fn fill(
    report: &mut ProfileReport,
    path: &Path,
    options: Options,
    now: SystemTime,
) -> io::Result<()> {
    let guard = match lock_profile(path)? {
        ProfileLock::Acquired(files) => Some(files),
        ProfileLock::Held => {
            report.lock = LockState::Held;
            None
        }
        ProfileLock::NoLockFile => {
            report.lock = LockState::NoLockFile;
            None
        }
    };
    let versions = scan(path)?;
    let plan = plan(&versions, options.min_age, now);
    report.units = plan.units;
    report.multi_version_units = plan.multi_version_units;
    let mut seen = HashSet::new();
    let mut reclaim_sizes = Vec::new();
    for (i, version) in versions.iter().enumerate() {
        let bucket = match plan.verdicts[i] {
            Verdict::Newest => continue,
            Verdict::Reclaim => &mut report.reclaim,
            Verdict::Pinned => &mut report.pinned,
            Verdict::TooYoung => &mut report.too_young,
            Verdict::Unclassified => &mut report.unclassified,
        };
        let breakdown = measure(&version.dir, version.is_test(), &mut seen)?;
        let mut size = Size::default();
        for (category, part) in breakdown {
            size.add(part);
            if plan.verdicts[i] == Verdict::Reclaim {
                report.categories.entry(category).or_default().add(part);
            }
        }
        bucket.add(size);
        if plan.verdicts[i] == Verdict::Reclaim {
            reclaim_sizes.push((i, size));
        }
    }
    if let (true, Some(_files)) = (options.delete, guard) {
        delete_all(report, path, &versions, &reclaim_sizes)?;
    }
    Ok(())
}

fn delete_all(
    report: &mut ProfileReport,
    profile: &Path,
    versions: &[Version],
    reclaim: &[(usize, Size)],
) -> io::Result<()> {
    purge_trash(profile)?;
    for &(i, size) in reclaim {
        let _unit_guard = match lock_unit(&versions[i].dir)? {
            UnitLock::Acquired(file) => file,
            UnitLock::Busy => {
                report.unit_locked.add(size);
                continue;
            }
        };
        remove_version(profile, &versions[i])?;
        report.deleted.add(size);
    }
    Ok(())
}

pub(crate) fn total_reclaim(reports: &[TargetReport]) -> Bucket {
    let mut total = Bucket::default();
    for r in reports {
        let b = r.reclaim();
        total.versions += b.versions;
        total.size.add(b.size);
    }
    total
}
