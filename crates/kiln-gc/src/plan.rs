use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kiln_action::digest::{K1, K2};
use kiln_action::record::Record;
use kiln_action::retention::superseded;
use kiln_action::worktree::Manifest;
use kiln_store::ContentKey;

/// A worktree with no kiln build for this long stops holding records.
pub(crate) const ROOT_TTL: Duration = Duration::from_hours(14 * 24);

/// A record file whose stamp is this much later than its creation was hit at least once. A
/// publish writes the file within this time of the creation of the record.
pub(crate) const HIT_MARGIN: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Reason {
    Superseded,
    Expired,
    Evicted,
}

/// The size limit of the store and the free space that the disk keeps. Above either limit a
/// collection evicts records, least recently used first, until both hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cap {
    /// Physical bytes of the store.
    pub store: u64,
    /// Free bytes of the volume that holds the store.
    pub floor: u64,
}

/// The last use of a record. Every record that was never hit comes before every record that
/// was, so a record without a hit goes first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum LastUse {
    Created(SystemTime),
    Hit(SystemTime),
}

impl LastUse {
    #[must_use]
    pub fn of(record: &Record, stamp: SystemTime) -> Self {
        let created = UNIX_EPOCH + Duration::from_nanos(record.created_ns);
        if stamp.duration_since(created).is_ok_and(|d| d >= HIT_MARGIN) {
            Self::Hit(stamp)
        } else {
            Self::Created(created)
        }
    }
}

/// One file of the record directory, by its place in the scan.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Entry {
    Record(usize),
    Opaque(usize),
}

/// One file that holds blobs: a record, or a file that is not a record of this format.
pub(crate) struct Holder {
    pub id: Entry,
    /// `None` when the key is not known. Such a holder is never evicted.
    pub k1: Option<K1>,
    pub blobs: Vec<ContentKey>,
    pub last_use: LastUse,
}

/// The holders to evict, least recently used first, until the blobs that no remaining holder
/// names add up to `need` bytes. A holder whose key a lease holds stays. A root does not keep
/// a holder.
#[must_use]
pub(crate) fn evict(
    holders: &[Holder],
    sizes: &BTreeMap<ContentKey, u64>,
    leased: &BTreeSet<K1>,
    need: u64,
) -> Vec<Entry> {
    let mut refs: BTreeMap<ContentKey, usize> = BTreeMap::new();
    for blob in holders.iter().flat_map(|h| &h.blobs) {
        *refs.entry(*blob).or_default() += 1;
    }
    let mut order: Vec<&Holder> = holders
        .iter()
        .filter(|h| h.k1.is_some_and(|k| !leased.contains(&k)))
        .collect();
    order.sort_by_key(|h| h.last_use);
    let mut freed = 0u64;
    let mut out = Vec::new();
    for holder in order {
        if freed >= need {
            break;
        }
        for blob in &holder.blobs {
            if let Some(count) = refs.get_mut(blob) {
                *count -= 1;
                if *count == 0 {
                    freed = freed.saturating_add(sizes.get(blob).copied().unwrap_or(0));
                }
            }
        }
        out.push(holder.id);
    }
    out
}

pub(crate) struct Inputs<'a> {
    pub records: &'a [Record],
    pub manifests: &'a [Manifest],
    pub leased: &'a BTreeSet<K1>,
    pub now: SystemTime,
    pub evict_expired: bool,
}

#[must_use]
pub(crate) fn expired(manifest: &Manifest, now: SystemTime) -> bool {
    now.duration_since(manifest.modified)
        .is_ok_and(|age| age >= ROOT_TTL)
}

/// The keys that the unexpired manifests hold. Within one manifest a key of a group that a
/// later line of the same group replaced is not held.
#[must_use]
pub(crate) fn rooted(records: &[Record], manifests: &[Manifest], now: SystemTime) -> BTreeSet<K1> {
    let mut groups: BTreeMap<K1, &str> = BTreeMap::new();
    for record in records {
        if let Some(group) = &record.group {
            groups.insert(record.k1, group);
        }
    }
    let mut held = BTreeSet::new();
    for manifest in manifests.iter().filter(|m| !expired(m, now)) {
        let mut newest: BTreeMap<&str, K1> = BTreeMap::new();
        for key in &manifest.keys {
            match groups.get(key) {
                Some(group) => {
                    newest.insert(group, *key);
                }
                None => {
                    held.insert(*key);
                }
            }
        }
        held.extend(newest.into_values());
    }
    held
}

/// The records to delete: the superseded ones that nothing holds, and with `evict_expired`
/// also the ones that no unexpired manifest and no lease holds and that are older than the
/// root lifetime.
#[must_use]
pub(crate) fn plan(inputs: &Inputs<'_>) -> Vec<(K1, K2, Reason)> {
    let held = rooted(inputs.records, inputs.manifests, inputs.now);
    let live = |r: &Record| held.contains(&r.k1) || inputs.leased.contains(&r.k1);
    let mut out: Vec<(K1, K2, Reason)> = superseded(inputs.records, live)
        .into_iter()
        .map(|(k1, k2)| (k1, k2, Reason::Superseded))
        .collect();
    if inputs.evict_expired {
        let gone: BTreeSet<K2> = out.iter().map(|(_, k2, _)| *k2).collect();
        out.extend(
            inputs
                .records
                .iter()
                .filter(|r| !live(r) && !gone.contains(&r.k2) && old_enough(r, inputs.now))
                .map(|r| (r.k1, r.k2, Reason::Expired)),
        );
    }
    out
}

fn old_enough(record: &Record, now: SystemTime) -> bool {
    let created = UNIX_EPOCH + Duration::from_nanos(record.created_ns);
    now.duration_since(created).is_ok_and(|age| age >= ROOT_TTL)
}
