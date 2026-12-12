use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kiln_action::digest::{K1, K2};
use kiln_action::record::Record;
use kiln_action::retention::superseded;
use kiln_action::worktree::Manifest;

/// A worktree with no kiln build for this long stops holding records.
pub const ROOT_TTL: Duration = Duration::from_hours(14 * 24);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Reason {
    Superseded,
    Expired,
}

pub struct Inputs<'a> {
    pub records: &'a [Record],
    pub manifests: &'a [Manifest],
    pub leased: &'a BTreeSet<K1>,
    pub now: SystemTime,
    pub evict_expired: bool,
}

#[must_use]
pub fn expired(manifest: &Manifest, now: SystemTime) -> bool {
    now.duration_since(manifest.modified)
        .is_ok_and(|age| age >= ROOT_TTL)
}

/// The keys that the unexpired manifests hold. Within one manifest a key of a group that a
/// later line of the same group replaced is not held.
#[must_use]
pub fn rooted(records: &[Record], manifests: &[Manifest], now: SystemTime) -> BTreeSet<K1> {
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
pub fn plan(inputs: &Inputs<'_>) -> Vec<(K1, K2, Reason)> {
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
