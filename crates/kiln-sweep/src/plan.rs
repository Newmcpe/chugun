use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use crate::scan::Version;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Verdict {
    Newest,
    Unclassified,
    Pinned,
    TooYoung,
    Reclaim,
}

pub(crate) struct Plan {
    pub(crate) verdicts: Vec<Verdict>,
    pub(crate) units: usize,
    pub(crate) multi_version_units: usize,
}

pub(crate) fn plan(versions: &[Version], min_age: Duration, now: SystemTime) -> Plan {
    let by_fingerprint = index_by_fingerprint(versions);
    let mut verdicts = vec![Verdict::Unclassified; versions.len()];
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, v) in versions.iter().enumerate() {
        if let Some(key) = group_key(versions, &by_fingerprint, v) {
            groups.entry(key).or_default().push(i);
        }
    }
    for members in groups.values() {
        let newest = *members
            .iter()
            .max_by_key(|&&i| (versions[i].mtime, &versions[i].hash))
            .expect("group is never empty");
        for &i in members {
            verdicts[i] = if i == newest {
                Verdict::Newest
            } else {
                Verdict::Reclaim
            };
        }
    }
    pin_dependencies(versions, &by_fingerprint, &mut verdicts);
    for (i, v) in versions.iter().enumerate() {
        let age = now.duration_since(v.mtime).unwrap_or(Duration::ZERO);
        if verdicts[i] == Verdict::Reclaim && age < min_age {
            verdicts[i] = Verdict::TooYoung;
        }
    }
    Plan {
        verdicts,
        units: groups.len(),
        multi_version_units: groups.values().filter(|m| m.len() > 1).count(),
    }
}

fn index_by_fingerprint(versions: &[Version]) -> HashMap<u64, Vec<usize>> {
    let mut by_fingerprint: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, v) in versions.iter().enumerate() {
        if let Some(id) = &v.identity {
            by_fingerprint.entry(id.fingerprint).or_default().push(i);
        }
    }
    by_fingerprint
}

/// The fingerprint of a build script run unit has constant key fields. Its
/// variant comes from the build script compile unit it depends on.
fn group_key(
    versions: &[Version],
    by_fingerprint: &HashMap<u64, Vec<usize>>,
    v: &Version,
) -> Option<String> {
    let id = v.identity.as_ref()?;
    let mut key = format!("{}\0{}\0{}", v.pkg, id.stem, id.key);
    if id.stem.starts_with("run-") {
        for dep in &id.deps {
            let &first = by_fingerprint.get(dep)?.first()?;
            let dep_id = versions[first].identity.as_ref()?;
            key.push('\0');
            key.push_str(&dep_id.stem);
            key.push('\0');
            key.push_str(&dep_id.key);
        }
    }
    Some(key)
}

/// A kept unit records the fingerprints of its dependencies. Removing an
/// older dependency version that a kept unit still names would force a rebuild.
/// The walk goes through every version that a newest version needs, also
/// through an unclassified one, which stays and names its own dependencies.
fn pin_dependencies(
    versions: &[Version],
    by_fingerprint: &HashMap<u64, Vec<usize>>,
    verdicts: &mut [Verdict],
) {
    let mut work: Vec<usize> = (0..versions.len())
        .filter(|&i| verdicts[i] == Verdict::Newest)
        .collect();
    let mut seen = vec![false; versions.len()];
    for &i in &work {
        seen[i] = true;
    }
    while let Some(i) = work.pop() {
        let Some(id) = &versions[i].identity else {
            continue;
        };
        for dep in &id.deps {
            for &j in by_fingerprint.get(dep).into_iter().flatten() {
                if seen[j] {
                    continue;
                }
                seen[j] = true;
                if verdicts[j] == Verdict::Reclaim {
                    verdicts[j] = Verdict::Pinned;
                }
                work.push(j);
            }
        }
    }
}
