use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use kiln_action::coord::{Coord, trace};
use kiln_action::digest::{Digest, K1, K2};
use kiln_action::error::{Context, Result};
use kiln_action::record::{ActionCache, Record};
use kiln_action::worktree::{Manifest, Manifests};
use kiln_store::{ContentKey, Store, Verify};

use crate::plan::{self, Inputs, Reason};
use crate::report::{Kind, Report};
use crate::size::{self, Size};

/// A staging directory or temporary file younger than this can belong to a live process
/// that does not hold the store lock.
const STALE: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub apply: bool,
    pub evict_expired: bool,
}

/// Deletes the unreferenced records and blobs of the store at `root`. Without `apply` it
/// changes nothing and reports what it would delete. With `apply` it holds the exclusive store
/// lock for the whole run, so no publish and no new lease interleaves with the deletes.
///
/// # Errors
/// Returns an error when the store cannot be opened, the lock cannot be taken, or a delete fails.
pub fn collect(root: &Path, options: Options) -> Result<Report> {
    let store = Store::open(root, Verify::Off)?;
    let coord = Coord::open(root)?;
    let _lock = if options.apply {
        Some(coord.gc_exclusive()?)
    } else {
        None
    };
    let mut run = Run {
        report: Report::new(options.apply, options.evict_expired),
        store,
        actions: ActionCache::new(root.join("actions")),
        trace: options.apply,
    };
    run.report.store_before = size::tree(root).context(root.display())?;
    run.say(format_args!("lock"));
    run.execute(&coord, options)?;
    run.say(format_args!("unlock"));
    if options.apply {
        run.report.store_after = Some(size::tree(root).context(root.display())?);
    }
    Ok(run.report)
}

struct Run {
    report: Report,
    store: Store,
    actions: ActionCache,
    trace: bool,
}

impl Run {
    fn say(&self, line: std::fmt::Arguments<'_>) {
        if self.trace {
            trace::event(line);
        }
    }

    fn execute(&mut self, coord: &Coord, options: Options) -> Result<()> {
        let scan = self.actions.scan();
        let manifests = Manifests::new(self.store.root()).read_all();
        let now = SystemTime::now();
        let lease_scan = coord.scan_leases()?;
        let leased = leased_keys(&lease_scan.keys);
        let execs = exec_entries(self.store.root());
        for entry in &execs {
            self.say(format_args!("exec {entry}"));
        }
        let exec_leased: BTreeSet<&String> = execs
            .iter()
            .filter(|e| holds_path(&lease_scan.paths, &self.store.root().join("exec").join(e)))
            .collect();
        for (k1, blobs) in blobs_by_key(&scan.records) {
            let names: Vec<String> = blobs.iter().map(ContentKey::to_hex).collect();
            self.say(format_args!("rec {k1} {}", names.join(" ")));
        }
        let held = plan::rooted(&scan.records, &manifests, now);
        let exec_leased_names: Vec<&str> = exec_leased.iter().map(|e| e.as_str()).collect();
        self.say(format_args!(
            "scan1 {} | {} | {}",
            join(&leased),
            join(&held),
            exec_leased_names.join(" ")
        ));
        self.report.leased = leased.len();
        self.report.rooted = held.len();
        self.report.manifests_expired = manifests.iter().filter(|m| plan::expired(m, now)).count();
        self.report.manifests_live = manifests.len() - self.report.manifests_expired;

        let doomed = plan::plan(&Inputs {
            records: &scan.records,
            manifests: &manifests,
            leased: &leased,
            now,
            evict_expired: options.evict_expired,
        });
        let kept = self.delete_records(&scan.records, &doomed)?;
        self.say(format_args!("sweep"));
        if scan.unreadable > 0 {
            self.report.unreadable_records = scan.unreadable;
        } else {
            self.sweep_blobs(&scan.records, &doomed, &kept)?;
        }
        let live: BTreeSet<ContentKey> = kept
            .iter()
            .filter(|r| held.contains(&r.k1) || leased.contains(&r.k1))
            .flat_map(blobs_of)
            .collect();
        self.sweep_exec(&execs, &exec_leased, &live)?;
        if options.apply {
            clean_stale(self.store.root(), &mut self.report);
            retire_manifests(&manifests, &kept, &leased, now)?;
        }
        Ok(())
    }

    fn delete_records(
        &mut self,
        records: &[Record],
        doomed: &[(K1, K2, Reason)],
    ) -> Result<Vec<Record>> {
        let doomed_k2: BTreeSet<K2> = doomed.iter().map(|(_, k2, _)| *k2).collect();
        let mut remaining: BTreeMap<K1, usize> = BTreeMap::new();
        for record in records.iter().filter(|r| !doomed_k2.contains(&r.k2)) {
            *remaining.entry(record.k1).or_default() += 1;
        }
        let mut announced = BTreeSet::new();
        for (k1, k2, reason) in doomed {
            if self.report.apply {
                self.actions.remove(k1, k2)?;
            }
            self.report.records.entry(*reason).or_default().count += 1;
            if !remaining.contains_key(k1) && announced.insert(*k1) {
                self.say(format_args!("delrec {k1}"));
            }
        }
        Ok(records
            .iter()
            .filter(|r| !doomed_k2.contains(&r.k2))
            .cloned()
            .collect())
    }

    /// An exec clone lives while a session leases its directory or a held record names its blob.
    fn sweep_exec(
        &mut self,
        entries: &[String],
        leased: &BTreeSet<&String>,
        live: &BTreeSet<ContentKey>,
    ) -> Result<()> {
        let live_names: BTreeSet<String> = live.iter().map(ContentKey::to_hex).collect();
        for entry in entries {
            if leased.contains(entry) || live_names.contains(entry) {
                continue;
            }
            let dir = self.store.root().join("exec").join(entry);
            let size = size::tree(&dir).context(dir.display())?;
            if self.report.apply {
                fs::remove_dir_all(&dir).context(dir.display())?;
            }
            self.say(format_args!("delexec {entry}"));
            self.report
                .reclaimed
                .entry(Kind::Exec)
                .or_default()
                .add(size);
        }
        Ok(())
    }

    fn sweep_blobs(
        &mut self,
        records: &[Record],
        doomed: &[(K1, K2, Reason)],
        kept: &[Record],
    ) -> Result<()> {
        let referenced: BTreeSet<ContentKey> = kept.iter().flat_map(blobs_of).collect();
        let doomed_k2: BTreeSet<K2> = doomed.iter().map(|(_, k2, _)| *k2).collect();
        let mut kinds: BTreeMap<ContentKey, Kind> = BTreeMap::new();
        for record in records.iter().filter(|r| doomed_k2.contains(&r.k2)) {
            for output in &record.outputs {
                kinds.insert(output.blob.0, Kind::Role(output.role.as_str().to_owned()));
            }
            for blob in record.stdout_blob.iter().chain(&record.stderr_blob) {
                kinds.entry(blob.0).or_insert(Kind::Diagnostics);
            }
        }
        for key in self.store.keys()? {
            if referenced.contains(&key) {
                continue;
            }
            let path = self.store.object_path(&key);
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if self.report.apply {
                self.store.remove(&key)?;
            }
            self.say(format_args!("delblob {}", key.to_hex()));
            let kind = kinds.remove(&key).unwrap_or(Kind::Orphan);
            self.report
                .reclaimed
                .entry(kind)
                .or_default()
                .add(Size::of(&meta));
        }
        Ok(())
    }
}

fn leased_keys(keys: &BTreeSet<String>) -> BTreeSet<K1> {
    keys.iter()
        .filter_map(|hex| Digest::from_hex(hex))
        .map(K1)
        .collect()
}

fn exec_entries(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root.join("exec"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn holds_path(leased: &BTreeSet<PathBuf>, dir: &Path) -> bool {
    leased
        .iter()
        .any(|path| path.starts_with(dir) || dir.starts_with(path))
}

fn blobs_of(record: &Record) -> Vec<ContentKey> {
    record
        .outputs
        .iter()
        .map(|o| o.blob.0)
        .chain(record.stdout_blob.iter().map(|b| b.0))
        .chain(record.stderr_blob.iter().map(|b| b.0))
        .collect()
}

fn blobs_by_key(records: &[Record]) -> BTreeMap<K1, BTreeSet<ContentKey>> {
    let mut map: BTreeMap<K1, BTreeSet<ContentKey>> = BTreeMap::new();
    for record in records {
        map.entry(record.k1).or_default().extend(blobs_of(record));
    }
    map
}

fn join(keys: &BTreeSet<K1>) -> String {
    keys.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_stale(root: &Path, report: &mut Report) {
    for dir in ["staging", "tmp"] {
        let Ok(entries) = fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let old = meta
                .modified()
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age >= STALE);
            if !old {
                continue;
            }
            let size = size::tree(&entry.path()).unwrap_or_default();
            let gone = if meta.is_dir() {
                fs::remove_dir_all(entry.path())
            } else {
                fs::remove_file(entry.path())
            };
            if gone.is_ok() {
                let total = size.apparent.max(Size::of(&meta).apparent);
                report.stale.add(Size {
                    apparent: total,
                    physical: size.physical.max(Size::of(&meta).physical),
                });
            }
        }
    }
}

fn retire_manifests(
    manifests: &[Manifest],
    kept: &[Record],
    leased: &BTreeSet<K1>,
    now: SystemTime,
) -> Result<()> {
    let alive: BTreeSet<K1> = kept
        .iter()
        .map(|r| r.k1)
        .chain(leased.iter().copied())
        .collect();
    for manifest in manifests {
        if plan::expired(manifest, now) {
            let _ = fs::remove_file(&manifest.file);
            continue;
        }
        let mut seen = BTreeSet::new();
        let mut keys: Vec<K1> = manifest
            .keys
            .iter()
            .rev()
            .filter(|k| alive.contains(k) && seen.insert(**k))
            .copied()
            .collect();
        keys.reverse();
        if keys.len() != manifest.keys.len() {
            Manifests::rewrite(manifest, &keys)?;
        }
    }
    Ok(())
}
