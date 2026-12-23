use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use kiln_action::digest::{ActionKind, Digest, K1, K2};
use kiln_action::record::{FORMAT_VERSION, Record};
use kiln_action::worktree::Manifest;
use proptest::collection::vec;
use proptest::prelude::*;

use kiln_store::ContentKey;

use crate::plan::{Entry, Holder, Inputs, LastUse, ROOT_TTL, Reason, evict, plan, rooted};

const DAY: u64 = 24 * 3600;

fn key(i: usize) -> K1 {
    K1(Digest::of(&i.to_le_bytes()))
}

fn record(i: usize, group: Option<u8>, age_days: u64, now: SystemTime) -> Record {
    let created = now - Duration::from_secs(age_days * DAY);
    Record {
        v: FORMAT_VERSION,
        k1: key(i),
        k2: K2(Digest::of(&(i + 1000).to_le_bytes())),
        tool: String::new(),
        kind: ActionKind("test".into()),
        label: String::new(),
        reads: Vec::new(),
        outputs: Vec::new(),
        stdout_blob: None,
        stderr_blob: None,
        created_ns: u64::try_from(
            created
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        )
        .unwrap(),
        group: group.map(|g| g.to_string()),
    }
}

proptest! {
    /// No record that a lease or an unexpired manifest holds is ever planned for deletion.
    /// A superseded record is grouped and not the newest of its group. An expired record is
    /// older than the root lifetime, and only with the eviction flag.
    #[test]
    fn the_plan_never_touches_held_records(
        spec in vec((proptest::option::of(0u8..3), 0u64..30, any::<bool>()), 0..8),
        manifests in vec((0u64..30, vec(0usize..8, 0..6)), 0..3),
        evict in any::<bool>(),
    ) {
        let now = SystemTime::now();
        let records: Vec<Record> = spec
            .iter()
            .enumerate()
            .map(|(i, (g, age, _))| record(i, *g, *age, now))
            .collect();
        let leased: BTreeSet<K1> = spec
            .iter()
            .enumerate()
            .filter(|(_, s)| s.2)
            .map(|(i, _)| key(i))
            .collect();
        let manifests: Vec<Manifest> = manifests
            .iter()
            .map(|(age, keys)| Manifest {
                file: PathBuf::new(),
                worktree: String::new(),
                modified: now - Duration::from_secs(age * DAY),
                keys: keys.iter().map(|i| key(*i)).collect(),
            })
            .collect();
        let held = rooted(&records, &manifests, now);
        let doomed = plan(&Inputs { records: &records, manifests: &manifests, leased: &leased, now, evict_expired: evict });
        for (k1, k2, reason) in &doomed {
            prop_assert!(!leased.contains(k1) && !held.contains(k1));
            prop_assert_ne!(*reason, Reason::Evicted);
            let r = records.iter().find(|r| r.k2 == *k2).unwrap();
            match reason {
                Reason::Superseded => prop_assert!(
                    r.group.is_some()
                        && records.iter().any(|o| o.group == r.group
                            && (o.created_ns, o.k2) > (r.created_ns, r.k2))
                ),
                Reason::Expired => prop_assert!(
                    evict && now.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()
                        - u128::from(r.created_ns) >= ROOT_TTL.as_nanos()
                ),
                Reason::Evicted => {}
            }
        }
    }

    /// Eviction never takes a holder whose key a lease holds or whose key is unknown. It takes
    /// the eligible holders in the order of their last use, and it stops only when the blobs
    /// that no remaining holder names reach the need, or when no eligible holder is left.
    #[test]
    fn eviction_spares_leases_and_takes_the_least_recent_first(
        spec in vec((proptest::option::of(0usize..6), vec(0u8..6, 0..4), any::<bool>(), 0u64..20), 0..10),
        leased in vec(0usize..6, 0..3),
        need in 0u64..40,
    ) {
        let epoch = SystemTime::UNIX_EPOCH;
        let holders: Vec<Holder> = spec
            .iter()
            .enumerate()
            .map(|(i, (k, blobs, hit, at))| Holder {
                id: Entry::Record(i),
                k1: k.map(key),
                blobs: blobs.iter().map(|b| blob(*b)).collect(),
                last_use: if *hit {
                    LastUse::Hit(epoch + Duration::from_secs(*at))
                } else {
                    LastUse::Created(epoch + Duration::from_secs(*at))
                },
            })
            .collect();
        let sizes: BTreeMap<ContentKey, u64> = (0u8..6).map(|b| (blob(b), u64::from(b) + 1)).collect();
        let leased: BTreeSet<K1> = leased.into_iter().map(key).collect();
        let out: Vec<usize> = evict(&holders, &sizes, &leased, need)
            .into_iter()
            .map(|id| match id {
                Entry::Record(i) | Entry::Opaque(i) => i,
            })
            .collect();
        let eligible = |h: &Holder| h.k1.is_some_and(|k| !leased.contains(&k));
        for id in &out {
            prop_assert!(eligible(&holders[*id]));
        }
        let gone: BTreeSet<Entry> = out.iter().map(|i| Entry::Record(*i)).collect();
        let newest_gone = out.iter().map(|id| holders[*id].last_use).max();
        for h in holders.iter().filter(|h| eligible(h) && !gone.contains(&h.id)) {
            prop_assert!(newest_gone.is_none_or(|n| h.last_use >= n));
        }
        let named: BTreeSet<ContentKey> = holders
            .iter()
            .filter(|h| !gone.contains(&h.id))
            .flat_map(|h| h.blobs.iter().copied())
            .collect();
        let before: BTreeSet<ContentKey> = holders.iter().flat_map(|h| h.blobs.iter().copied()).collect();
        let freed: u64 = before.difference(&named).map(|b| sizes[b]).sum();
        let all = holders.iter().filter(|h| eligible(h)).count() == out.len();
        prop_assert!(freed >= need || all);
    }
}

fn blob(i: u8) -> ContentKey {
    format!("sha256:{i:064x}").parse().unwrap()
}

#[test]
fn a_manifest_holds_only_the_newest_key_of_a_group() {
    let now = SystemTime::now();
    let records = [
        record(0, Some(0), 1, now),
        record(1, Some(0), 0, now),
        record(2, None, 1, now),
    ];
    let manifest = Manifest {
        file: PathBuf::new(),
        worktree: String::new(),
        modified: now,
        keys: vec![key(0), key(2), key(1)],
    };
    let held = rooted(&records, &[manifest], now);
    assert_eq!(held, BTreeSet::from([key(1), key(2)]));
}

#[test]
fn an_idle_worktree_holds_nothing() {
    let now = SystemTime::now();
    let records = [record(0, None, 20, now)];
    let manifest = Manifest {
        file: PathBuf::new(),
        worktree: String::new(),
        modified: now - ROOT_TTL - Duration::from_secs(1),
        keys: vec![key(0)],
    };
    assert!(rooted(&records, &[manifest], now).is_empty());
}
