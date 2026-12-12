use kiln_action::digest::{Digest, frame};

pub const PRODUCER: &[u8] = b"kiln-test/1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Keyed,
    NotKeyed,
    Removed,
}

pub const NOT_KEYED: &[&[u8]] = &[
    b"NEXTEST_RUN_ID",
    b"NEXTEST_ATTEMPT_ID",
    b"NEXTEST_ATTEMPT",
    b"NEXTEST_TEST_GLOBAL_SLOT",
    b"NEXTEST_TEST_GROUP_SLOT",
    b"NEXTEST_STRESS_CURRENT",
    b"NEXTEST_STRESS_TOTAL",
    b"NEXTEST_WORKSPACE_ROOT",
];

pub const REMOVED: &[&[u8]] = &[
    b"TERM",
    b"TERM_SESSION_ID",
    b"OLDPWD",
    b"PWD",
    b"SHLVL",
    b"_",
    b"RUST_BACKTRACE",
    b"RUST_LIB_BACKTRACE",
];

const REMOVED_PREFIX: &[u8] = b"SSH_";

#[must_use]
pub fn classify(name: &[u8]) -> Class {
    if REMOVED.contains(&name) || name.starts_with(REMOVED_PREFIX) {
        Class::Removed
    } else if NOT_KEYED.contains(&name) {
        Class::NotKeyed
    } else {
        Class::Keyed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Literal {
    Absent,
    Dir,
    File([u8; 32]),
    Unreadable,
}

pub struct TestKey<'a> {
    pub binary: [u8; 32],
    pub test: &'a [u8],
    pub argv: &'a [Vec<u8>],
    pub cwd: &'a [u8],
    pub toolchain: [u8; 32],
    pub profile: [u8; 32],
    pub limits: &'a [u8],
    pub roots: &'a [(Vec<u8>, [u8; 32])],
    pub env: &'a [(Vec<u8>, Vec<u8>)],
    pub images: &'a [[u8; 32]],
    pub literals: &'a [(Vec<u8>, Literal)],
}

fn emit(out: &mut Vec<u8>, tag: &[u8], value: &[u8]) {
    frame(tag, value, |chunk| out.extend_from_slice(chunk));
}

fn list(items: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        out.extend_from_slice(&(item.len() as u64).to_le_bytes());
        out.extend_from_slice(item);
    }
    out
}

/// Env section of the preimage: the keyed variables only, by name, one field each. The
/// removed and not-keyed classes leave no trace.
#[must_use]
pub fn env_section(env: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut keyed: Vec<&(&[u8], &[u8])> = env
        .iter()
        .filter(|(name, _)| classify(name) == Class::Keyed)
        .collect();
    keyed.sort();
    keyed.dedup_by(|a, b| a.0 == b.0);
    let mut out = Vec::new();
    for (name, value) in keyed {
        emit(&mut out, name, value);
    }
    out
}

#[must_use]
pub fn literal_value(literal: Literal) -> Vec<u8> {
    match literal {
        Literal::Absent => vec![0],
        Literal::Dir => vec![1],
        Literal::File(d) => [&[2][..], &d].concat(),
        Literal::Unreadable => vec![3],
    }
}

fn sorted_set<T: Ord + Clone>(items: &[T]) -> Vec<T> {
    let mut v = items.to_vec();
    v.sort();
    v.dedup();
    v
}

#[must_use]
pub fn preimage(k: &TestKey<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    emit(&mut out, b"producer", PRODUCER);
    emit(&mut out, b"binary", &k.binary);
    emit(&mut out, b"test", k.test);
    let argv: Vec<&[u8]> = k.argv.iter().map(Vec::as_slice).collect();
    emit(&mut out, b"argv", &list(&argv));
    emit(&mut out, b"cwd", k.cwd);
    emit(&mut out, b"toolchain", &k.toolchain);
    emit(&mut out, b"profile", &k.profile);
    emit(&mut out, b"limits", k.limits);
    for (name, digest) in sorted_set(k.roots) {
        emit(&mut out, b"root", &list(&[&name, &digest]));
    }
    for digest in sorted_set(k.images) {
        emit(&mut out, b"image", &digest);
    }
    for (path, lit) in sorted_set_by_path(k.literals) {
        emit(&mut out, b"literal", &list(&[&path, &literal_value(lit)]));
    }
    let env: Vec<(&[u8], &[u8])> = k
        .env
        .iter()
        .map(|(n, v)| (n.as_slice(), v.as_slice()))
        .collect();
    emit(&mut out, b"env", &env_section(&env));
    out
}

fn sorted_set_by_path(items: &[(Vec<u8>, Literal)]) -> Vec<(Vec<u8>, Literal)> {
    let mut v = items.to_vec();
    v.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| literal_value(a.1).cmp(&literal_value(b.1))));
    v.dedup();
    v
}

#[must_use]
pub fn key(k: &TestKey<'_>) -> Digest {
    Digest::of(&preimage(k))
}

#[cfg(kani)]
mod proofs {
    use super::*;

    const MAX: usize = 2;

    fn bytes() -> ([u8; MAX], usize) {
        let b: [u8; MAX] = kani::any();
        let n: usize = kani::any();
        kani::assume(n <= MAX);
        (b, n)
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn an_unkeyed_variable_never_reaches_the_env_section() {
        let (v1, n1) = bytes();
        let (v2, n2) = bytes();
        let (keep, kn) = bytes();
        let all = [NOT_KEYED, REMOVED].concat();
        let name = all[kani::any::<usize>() % all.len()];
        let kept: (&[u8], &[u8]) = (b"KEEP", &keep[..kn]);
        let a = env_section(&[kept, (name, &v1[..n1])]);
        let b = env_section(&[kept, (name, &v2[..n2])]);
        assert_eq!(a, b);
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn keyed_variables_with_other_names_or_values_give_other_sections() {
        let (n1, l1) = bytes();
        let (n2, l2) = bytes();
        let (v1, m1) = bytes();
        let (v2, m2) = bytes();
        let (a_name, b_name) = (&n1[..l1], &n2[..l2]);
        kani::assume(classify(a_name) == Class::Keyed && classify(b_name) == Class::Keyed);
        let a = env_section(&[(a_name, &v1[..m1])]);
        let b = env_section(&[(b_name, &v2[..m2])]);
        if a == b {
            assert!(a_name == b_name && v1[..m1] == v2[..m2]);
        }
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn a_name_has_exactly_one_class_and_a_second_keyed_entry_changes_the_section() {
        let (n, l) = bytes();
        let name = &n[..l];
        let class = classify(name);
        let removed = REMOVED.contains(&name) || name.starts_with(b"SSH_");
        assert_eq!(class == Class::Removed, removed);
        assert_eq!(class == Class::NotKeyed, !removed && NOT_KEYED.contains(&name));
        kani::assume(class == Class::Keyed);
        let base = env_section(&[(b"KEEP", b"1")]);
        let more = env_section(&[(b"KEEP", b"1"), (name, b"x")]);
        assert!(base != more || name == b"KEEP");
    }
}
