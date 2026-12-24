use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kiln_action::coord::{Coord, trace};
use kiln_action::digest::{Digest, K1};
use kiln_action::error::{Context, Result};
use kiln_action::record::{ActionCache, Record, Scan};
use kiln_action::worktree::{Held, Manifests, older};
use kiln_store::{ContentKey, Store, Verify};

use crate::plan::{self, Cap, Entry, Holder, Inputs, LastUse, Need, Reason};
use crate::report::{CapReport, Kind, Report};
use crate::size::{self, Size};

/// A staging directory or temporary file younger than this can belong to a live process
/// that does not hold the store lock.
const STALE: Duration = Duration::from_secs(3600);

/// A file that is not a record can belong to another version of kiln, so it stays at least this
/// long.
const FOREIGN: Duration = Duration::from_hours(14 * 24);

/// A fact about a file outside the store stays this long after kiln wrote it. A lost fact only
/// costs a new read of the file, or a key that shares less.
const FACT: Duration = Duration::from_hours(30 * 24);

#[derive(Clone, Copy, Debug)]
pub(crate) struct Options {
    pub apply: bool,
    /// How long a record stays that nothing uses.
    pub keep: Duration,
    pub cap: Cap,
}

/// Deletes the unreferenced records and blobs of the store at `root`. Without `apply` it
/// changes nothing and reports what it would delete. With `apply` it holds the exclusive store
/// lock for the whole run, so no publish and no new lease interleaves with the deletes.
///
/// # Errors
/// Returns an error when the store cannot be opened, the lock cannot be taken, or a delete fails.
pub(crate) fn collect(root: &Path, options: Options) -> Result<Report> {
    let store = Store::open(root, Verify::Off)?;
    let coord = Coord::open(root)?;
    let _lock = if options.apply {
        Some(coord.gc_exclusive()?)
    } else {
        None
    };
    let mut run = Run {
        report: Report::new(options.apply),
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
        for (k1, blobs) in blobs_by_key(&scan) {
            let names: Vec<String> = blobs.iter().map(ContentKey::to_hex).collect();
            self.say(format_args!("rec {k1} {}", names.join(" ")));
        }
        let mut roots = Held::default();
        for manifest in &manifests {
            manifest.hold(now, options.keep, &mut roots);
        }
        let held: BTreeSet<K1> = scan
            .records
            .iter()
            .filter(|r| plan::protects(&roots, r))
            .map(|r| r.k1)
            .collect();
        let exec_leased_names: Vec<&str> = exec_leased.iter().map(|e| e.as_str()).collect();
        self.say(format_args!(
            "scan1 {} | {} | {}",
            join(&leased),
            join(&held),
            exec_leased_names.join(" ")
        ));
        self.report.leased = leased.len();
        self.report.rooted = held.len();
        self.report.targets = manifests.iter().filter(|m| !m.present.is_empty()).count();
        self.report.unreadable_records = scan.unreadable;
        self.report.opaque_records = scan.opaque.len();

        let by_k2: BTreeMap<_, usize> = scan
            .records
            .iter()
            .enumerate()
            .map(|(i, r)| (r.k2, i))
            .collect();
        let mut doomed: Vec<(Entry, Reason)> = plan::plan(&Inputs {
            records: &scan.records,
            stamps: &scan.stamps,
            held: &roots,
            leased: &leased,
            now,
            keep: options.keep,
        })
        .into_iter()
        .filter_map(|(k2, reason)| Some((Entry::Record(*by_k2.get(&k2)?), reason)))
        .collect();
        doomed.extend(
            scan.opaque
                .iter()
                .enumerate()
                .filter(|(_, o)| {
                    o.k1.is_some_and(|k| !leased.contains(&k))
                        && older(o.modified, now, options.keep.max(FOREIGN))
                })
                .map(|(i, _)| (Entry::Opaque(i), Reason::Expired)),
        );
        let sizes = if scan.unreadable == 0 {
            Some(self.blob_sizes()?)
        } else {
            None
        };
        if let Some(sizes) = &sizes {
            let evicted =
                self.plan_eviction(&scan, &doomed, sizes, &leased, &roots, options.cap)?;
            doomed.extend(evicted.into_iter().map(|e| (e, Reason::Evicted)));
        }
        let kept = self.delete_entries(&scan, &doomed)?;
        self.say(format_args!("sweep"));
        if let Some(sizes) = &sizes {
            self.sweep_blobs(&scan, &doomed, &kept, sizes)?;
        }
        let live: BTreeSet<ContentKey> = kept
            .records
            .iter()
            .filter(|r| plan::protects(&roots, r) || leased.contains(&r.k1))
            .flat_map(blobs_of)
            .collect();
        self.sweep_exec(&execs, &exec_leased, &live)?;
        if options.apply {
            clean_stale(self.store.root(), &mut self.report);
            for manifest in &manifests {
                manifest.compact(now, options.keep)?;
            }
            self.prune_facts(&kept, now);
        }
        Ok(())
    }

    fn blob_sizes(&self) -> Result<BTreeMap<ContentKey, u64>> {
        Ok(self
            .store
            .keys()?
            .into_iter()
            .filter_map(|key| {
                let meta = fs::symlink_metadata(self.store.object_path(&key)).ok()?;
                Some((key, Size::of(&meta).physical))
            })
            .collect())
    }

    /// The holders that go so that the store fits under its cap and the disk keeps its floor
    /// of free space, after the deletes of `doomed`.
    fn plan_eviction(
        &mut self,
        scan: &Scan,
        doomed: &[(Entry, Reason)],
        sizes: &BTreeMap<ContentKey, u64>,
        leased: &BTreeSet<K1>,
        roots: &Held,
        cap: Cap,
    ) -> Result<Vec<Entry>> {
        let gone: BTreeSet<Entry> = doomed.iter().map(|(e, _)| *e).collect();
        let holders: Vec<Holder> = holders(scan, roots)
            .into_iter()
            .filter(|h| !gone.contains(&h.id))
            .collect();
        let named: BTreeSet<&ContentKey> = holders.iter().flat_map(|h| &h.blobs).collect();
        let unnamed: u64 = sizes
            .iter()
            .filter(|(key, _)| !named.contains(key))
            .map(|(_, size)| size)
            .sum();
        let usage = self.report.store_before.physical.saturating_sub(unnamed);
        let free = free_bytes(self.store.root())?.saturating_add(unnamed);
        let need = Need {
            cap: usage.saturating_sub(cap.store),
            floor: cap.floor.saturating_sub(free),
        };
        self.report.cap = Some(CapReport {
            cap,
            usage,
            free,
            need: need.cap.max(need.floor),
        });
        Ok(plan::evict(&holders, sizes, leased, need))
    }

    /// Deletes the doomed records and opaque files, and returns what stays.
    fn delete_entries(&mut self, scan: &Scan, doomed: &[(Entry, Reason)]) -> Result<Kept> {
        let gone: BTreeMap<Entry, Reason> = doomed.iter().copied().collect();
        let mut remaining: BTreeMap<K1, usize> = BTreeMap::new();
        for entry in entries(scan).filter(|e| !gone.contains_key(e)) {
            if let Some(k1) = k1_of(scan, entry) {
                *remaining.entry(k1).or_default() += 1;
            }
        }
        let mut evicted_keys = BTreeSet::new();
        let mut last: BTreeSet<K1> = BTreeSet::new();
        for (entry, reason) in &gone {
            match *entry {
                Entry::Record(i) => {
                    let record = &scan.records[i];
                    if self.report.apply {
                        self.actions.remove(&record.k1, &record.k2)?;
                    }
                }
                Entry::Opaque(i) => {
                    if self.report.apply {
                        self.actions.remove_opaque(&scan.opaque[i])?;
                    }
                }
            }
            self.report.records.entry(*reason).or_default().count += 1;
            if let Some(k1) = k1_of(scan, *entry) {
                if *reason == Reason::Evicted {
                    evicted_keys.insert(k1);
                }
                if !remaining.contains_key(&k1) {
                    last.insert(k1);
                }
            }
        }
        for k1 in last {
            if evicted_keys.contains(&k1) {
                self.say(format_args!("evict {k1}"));
            } else {
                self.say(format_args!("delrec {k1}"));
            }
        }
        let records = scan
            .records
            .iter()
            .enumerate()
            .filter(|(i, _)| !gone.contains_key(&Entry::Record(*i)))
            .map(|(_, r)| r.clone())
            .collect();
        let opaque_blobs = scan
            .opaque
            .iter()
            .enumerate()
            .filter(|(i, _)| !gone.contains_key(&Entry::Opaque(*i)))
            .flat_map(|(_, o)| o.blobs.iter().copied())
            .collect();
        Ok(Kept {
            records,
            opaque_blobs,
        })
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

    /// Removes the old stat entries, and the old lineage of libraries that no record delivers.
    fn prune_facts(&mut self, kept: &Kept, now: SystemTime) {
        let delivered: BTreeSet<String> = kept
            .records
            .iter()
            .flat_map(blobs_of)
            .map(|blob| blob.to_hex())
            .collect();
        for dir in [
            "lineage",
            "statcache",
            "statcache/batch",
            "statcache-archive",
        ] {
            let entries = fs::read_dir(self.store.root().join(dir));
            for entry in entries.into_iter().flatten().flatten() {
                let name = entry.file_name();
                let library = name.to_string_lossy();
                let library = library.split('.').next().unwrap_or_default();
                // korsai-ignore[silent-error]: another collection removed the entry after the listing
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                let old = meta.modified().is_ok_and(|at| older(at, now, FACT));
                if meta.is_file()
                    && old
                    && !(dir == "lineage" && delivered.contains(library))
                    && fs::remove_file(entry.path()).is_ok()
                {
                    self.report.stale.add(Size::of(&meta));
                }
            }
        }
    }

    fn sweep_blobs(
        &mut self,
        scan: &Scan,
        doomed: &[(Entry, Reason)],
        kept: &Kept,
        sizes: &BTreeMap<ContentKey, u64>,
    ) -> Result<()> {
        let referenced: BTreeSet<ContentKey> = kept
            .records
            .iter()
            .flat_map(blobs_of)
            .chain(kept.opaque_blobs.iter().copied())
            .collect();
        let mut kinds: BTreeMap<ContentKey, Kind> = BTreeMap::new();
        for (entry, _) in doomed {
            let Entry::Record(i) = entry else {
                continue;
            };
            let record = &scan.records[*i];
            for output in &record.outputs {
                kinds.insert(output.blob.0, Kind::Role(output.role.as_str().to_owned()));
            }
            for blob in record.stdout_blob.iter().chain(&record.stderr_blob) {
                kinds.entry(blob.0).or_insert(Kind::Diagnostics);
            }
        }
        for key in sizes.keys() {
            if referenced.contains(key) {
                continue;
            }
            let path = self.store.object_path(key);
            // The blob is already gone.
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if self.report.apply {
                self.store.remove(key)?;
            }
            self.say(format_args!("delblob {}", key.to_hex()));
            let kind = kinds.remove(key).unwrap_or(Kind::Orphan);
            self.report
                .reclaimed
                .entry(kind)
                .or_default()
                .add(Size::of(&meta));
        }
        Ok(())
    }
}

struct Kept {
    records: Vec<Record>,
    opaque_blobs: BTreeSet<ContentKey>,
}

fn entries(scan: &Scan) -> impl Iterator<Item = Entry> {
    (0..scan.records.len())
        .map(Entry::Record)
        .chain((0..scan.opaque.len()).map(Entry::Opaque))
}

fn k1_of(scan: &Scan, entry: Entry) -> Option<K1> {
    match entry {
        Entry::Record(i) => Some(scan.records[i].k1),
        Entry::Opaque(i) => scan.opaque[i].k1,
    }
}

fn holders(scan: &Scan, roots: &Held) -> Vec<Holder> {
    let records = scan.records.iter().enumerate().map(|(i, r)| Holder {
        id: Entry::Record(i),
        k1: Some(r.k1),
        blobs: blobs_of(r),
        in_use: roots.current.contains(&r.k2),
        last_use: LastUse::of(r, scan.stamps.get(&r.k2).copied().unwrap_or(UNIX_EPOCH)),
    });
    let opaque = scan.opaque.iter().enumerate().map(|(i, o)| Holder {
        id: Entry::Opaque(i),
        k1: o.k1,
        blobs: o.blobs.iter().copied().collect(),
        in_use: false,
        last_use: LastUse::Created(o.modified),
    });
    records.chain(opaque).collect()
}

fn free_bytes(root: &Path) -> Result<u64> {
    let stat = rustix::fs::statvfs(root)
        .map_err(std::io::Error::from)
        .context(root.display())?;
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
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

fn blobs_by_key(scan: &Scan) -> BTreeMap<K1, BTreeSet<ContentKey>> {
    let mut map: BTreeMap<K1, BTreeSet<ContentKey>> = BTreeMap::new();
    for record in &scan.records {
        map.entry(record.k1).or_default().extend(blobs_of(record));
    }
    for opaque in &scan.opaque {
        if let Some(k1) = opaque.k1 {
            map.entry(k1)
                .or_default()
                .extend(opaque.blobs.iter().copied());
        }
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
            // korsai-ignore[silent-error]: the owner removed its staging entry between the listing and this call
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
