//! Proofs and property checks of the keep rule. `docs/VERIFICATION.md` lists the properties.

#[cfg(test)]
mod keep_rule {
    use std::collections::BTreeSet;
    use std::fmt::Write as _;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    use proptest::collection::vec;
    use proptest::prelude::*;

    use crate::plan::{Verdict, plan};
    use crate::scan::{Identity, Version};

    const STEMS: [&str; 3] = [
        "lib-a",
        "build-script-build-script-build",
        "run-build-script-build-script-build",
    ];

    /// A unit directory has one hash, and each fingerprint names one unit version, so both
    /// come from the position. A dependency may name a version that is not on disk.
    fn versions() -> impl Strategy<Value = Vec<Version>> {
        let identity = (0..STEMS.len(), 0u8..2, vec(0u64..10, 0..3));
        let one = (0u8..2, proptest::option::weighted(0.9, identity), 0u64..4);
        vec(one, 0..8).prop_map(|list| {
            list.into_iter()
                .enumerate()
                .map(|(i, (pkg, identity, age))| Version {
                    pkg: pkg.to_string(),
                    hash: format!("{i:016x}"),
                    dir: PathBuf::new(),
                    identity: identity.map(|(stem, key, deps)| Identity {
                        stem: STEMS[stem].to_owned(),
                        key: key.to_string(),
                        fingerprint: i as u64,
                        deps,
                    }),
                    mtime: SystemTime::UNIX_EPOCH + Duration::from_secs(100 - age * 10),
                })
                .collect()
        })
    }

    /// The group of a version as `lib.rs` describes it: package, stem and key fields, and for
    /// a build script run the stem and key of each dependency. `None` when a dependency of a
    /// run is not on disk.
    fn group(all: &[Version], v: &Version) -> Option<String> {
        let id = v.identity.as_ref()?;
        let mut key = format!("{}|{}|{}", v.pkg, id.stem, id.key);
        if id.stem.starts_with("run-") {
            for dep in &id.deps {
                let first = all
                    .iter()
                    .find(|o| o.identity.as_ref().is_some_and(|i| i.fingerprint == *dep))?;
                let d = first.identity.as_ref()?;
                key = key + "|" + &d.stem + "|" + &d.key;
            }
        }
        Some(key)
    }

    proptest! {
        #[test]
        fn fingerprint_decode_never_panics(text in ".{0,20}") {
            let _ = crate::scan::decode_fingerprint(&text);
        }

        /// Cargo writes the fingerprint as the hex of its little-endian bytes.
        #[test]
        fn fingerprints_round_trip(value in any::<u64>()) {
            let text = value.to_le_bytes().iter().fold(String::new(), |mut s, b| {
                let _ = write!(s, "{b:02x}");
                s
            });
            prop_assert_eq!(crate::scan::decode_fingerprint(&text), Some(value));
        }

        /// The newest version of each group stays. Every version that a kept version names
        /// as a dependency, directly or through other kept versions, stays. A version
        /// without identity stays. A version younger than the minimum age stays.
        #[test]
        fn the_keep_rule_never_removes_a_needed_version(
            versions in versions(),
            min_age in 0u64..40,
        ) {
            let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
            let min_age = Duration::from_secs(min_age);
            let verdicts = plan(&versions, min_age, now).verdicts;
            let gone = |i: usize| verdicts[i] == Verdict::Reclaim;
            let rank = |v: &Version| (v.mtime, v.hash.clone());
            let mut kept: Vec<usize> = Vec::new();
            for (i, v) in versions.iter().enumerate() {
                let Some(g) = group(&versions, v) else {
                    prop_assert!(!gone(i));
                    continue;
                };
                let newest = versions
                    .iter()
                    .filter(|o| group(&versions, o).as_ref() == Some(&g))
                    .all(|o| rank(o) <= rank(v));
                if newest {
                    prop_assert!(!gone(i), "newest of {} removed", g);
                    kept.push(i);
                }
                if gone(i) {
                    prop_assert!(now.duration_since(v.mtime).unwrap() >= min_age);
                }
            }
            let mut seen: BTreeSet<usize> = kept.iter().copied().collect();
            while let Some(i) = kept.pop() {
                let deps = versions[i].identity.as_ref().map_or_else(Vec::new, |id| id.deps.clone());
                for (j, o) in versions.iter().enumerate() {
                    if o.identity.as_ref().is_some_and(|id| deps.contains(&id.fingerprint)) {
                        prop_assert!(!gone(j), "dependency {} of kept version {} removed", j, i);
                        if seen.insert(j) {
                            kept.push(j);
                        }
                    }
                }
            }
        }
    }
}
