use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::PathBuf;

use kiln_action::roots::{RootName, Roots};
use proptest::collection::vec;
use proptest::prelude::*;

use crate::args;
use crate::depinfo::{DepInfo, escape_env, expand_template, unescape_env};
use crate::link_report::{INPUT, LinkReport, NOT_FOUND, OUTPUT, VERSION};

/// The escaping of `escape_dep_filename` in `rustc_interface/src/passes.rs`.
fn rustc_escape_path(path: &str) -> String {
    path.replace(' ', "\\ ")
}

/// The escaping of `escape_dep_env` in `rustc_interface/src/passes.rs`.
fn rustc_escape_env(value: &str) -> String {
    value
        .chars()
        .map(|c| match c {
            '\n' => "\\n".to_owned(),
            '\r' => "\\r".to_owned(),
            '\\' => "\\\\".to_owned(),
            c => c.to_string(),
        })
        .collect()
}

fn roots(target: &str) -> Roots {
    Roots::new(
        std::path::Path::new("/cwd"),
        vec![(RootName::new("TARGET"), PathBuf::from(target))],
    )
}

fn ld64_record(opcode: u8, text: &[u8]) -> Vec<u8> {
    let mut r = vec![opcode];
    r.extend_from_slice(text);
    r.push(0);
    r
}

fn spool_entry() -> impl Strategy<Value = crate::spool::Entry> {
    use crate::spool::{Entry, FileFact, Outcome, VERSION};
    (
        ".{0,12}",
        "[0-9a-f]{0,16}",
        prop_oneof![
            Just(Outcome::Hit),
            Just(Outcome::Miss),
            Just(Outcome::Failed)
        ],
        proptest::option::of(any::<i32>()),
        vec(".{0,12}", 0..4),
        vec((".{0,12}", "[0-9a-f]{0,8}"), 0..4),
        ".{0,40}",
    )
        .prop_map(|(label, k1, outcome, exit, argv, files, stderr)| Entry {
            v: VERSION,
            label,
            k1,
            outcome,
            exit,
            argv,
            files: files
                .into_iter()
                .map(|(path, digest)| FileFact { path, digest })
                .collect(),
            stderr,
        })
}

proptest! {
    #[test]
    fn spool_parse_never_panics(bytes in vec(any::<u8>(), 0..128)) {
        let _ = crate::spool::Entry::parse(&bytes);
    }

    #[test]
    fn spool_entry_reads_back_what_the_wrapper_writes(entry in spool_entry()) {
        prop_assert_eq!(crate::spool::Entry::parse(&entry.encode()), Some(entry));
    }

    #[test]
    fn spool_parse_refuses_a_foreign_version(entry in spool_entry(), v in 2u32..) {
        let foreign = crate::spool::Entry { v, ..entry };
        prop_assert_eq!(crate::spool::Entry::parse(&serde_json::to_vec(&foreign).unwrap()), None);
    }

    /// Only an executable that emits metadata and no link output becomes a library unit.
    #[test]
    fn a_check_only_executable_is_a_library_unit_and_a_linked_one_is_not(
        harness in any::<bool>(),
        metadata in any::<bool>(),
        link in any::<bool>(),
    ) {
        let mut emit = vec!["dep-info"];
        if metadata { emit.push("metadata"); }
        if link { emit.push("link"); }
        let mut argv: Vec<OsString> = ["--crate-name=a", "--out-dir=o", "m.rs"]
            .iter().map(OsString::from).collect();
        argv.push(format!("--emit={}", emit.join(",")).into());
        argv.push(if harness { "--test".into() } else { "--crate-type=bin".into() });
        let unit = args::classify(&argv);
        match (metadata, link) {
            (true, false) => prop_assert_eq!(unit.unwrap().kind, args::UnitKind::Library),
            (_, true) if metadata => prop_assert!(unit.is_err()),
            (false, true) => prop_assert!(unit.unwrap().is_executable()),
            _ => prop_assert!(unit.is_err()),
        }
    }

    #[test]
    fn classify_never_panics(argv in vec("(-{0,2}[a-zé=:,.\\- ]{0,6})", 0..8)) {
        let argv: Vec<OsString> = argv.into_iter().map(OsString::from).collect();
        let _ = args::classify(&argv);
        let _ = args::proc_macro_call(&argv);
    }

    #[test]
    fn dep_info_parse_never_panics(text in vec(any::<u8>(), 0..64)) {
        let _ = DepInfo::parse(&text);
    }

    /// Paths without a backslash or a line break come back as rustc wrote them. Rustc does
    /// not escape a backslash, so such a path parses to another path. Publish then fails to
    /// hash it, unless that other path exists.
    #[test]
    fn dep_info_files_round_trip(
        files in vec("[a-z/. ]{1,8}", 0..5),
        env in vec(("[A-Z_]{1,4}", "[a-z\\\\\n\r=]{0,4}"), 0..3),
    ) {
        let escaped: Vec<String> = files.iter().map(|f| rustc_escape_path(f)).collect();
        let mut text = format!("/o/x.d: {}\n\n", escaped.join(" "));
        for f in &escaped {
            let _ = writeln!(text, "{f}:");
        }
        for (name, value) in &env {
            let _ = writeln!(text, "# env-dep:{name}={}", rustc_escape_env(value));
        }
        let info = DepInfo::parse(text.as_bytes()).expect("rustc dep-info parses");
        let expected: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
        prop_assert_eq!(info.files(), expected.as_slice());
        let names: Vec<&str> = info.env_names().collect();
        let want: Vec<&str> = env.iter().map(|(n, _)| n.as_str()).collect();
        prop_assert_eq!(names, want);
    }

    #[test]
    fn env_values_round_trip(value in vec(any::<u8>(), 0..16)) {
        prop_assert_eq!(unescape_env(&escape_env(&value)), value.clone());
        if let Ok(text) = String::from_utf8(value.clone()) {
            prop_assert_eq!(unescape_env(rustc_escape_env(&text).as_bytes()), value);
        }
    }

    #[test]
    fn link_report_parse_never_panics(bytes in vec(any::<u8>(), 0..64)) {
        let _ = LinkReport::parse(&bytes);
    }

    /// ld64 writes one record per opcode: the byte, the text, and a NUL.
    #[test]
    fn link_report_round_trip(
        records in vec((prop_oneof![Just(VERSION), Just(INPUT), Just(NOT_FOUND), Just(OUTPUT)],
                        "[a-z/.]{0,6}"), 0..8),
    ) {
        let bytes: Vec<u8> =
            records.iter().flat_map(|(op, text)| ld64_record(*op, text.as_bytes())).collect();
        let count = |op: u8| records.iter().filter(|(o, _)| *o == op).count();
        let paths = |op: u8| -> Vec<PathBuf> {
            records.iter().filter(|(o, t)| *o == op && !t.is_empty()).map(|(_, t)| PathBuf::from(t)).collect()
        };
        let empty_path = records.iter().any(|(o, t)| (*o == INPUT || *o == NOT_FOUND) && t.is_empty());
        let complete = count(VERSION) == 1 && count(OUTPUT) == 1 && !empty_path;
        match LinkReport::parse(&bytes) {
            Some(report) => {
                prop_assert!(complete);
                prop_assert_eq!(report.inputs, paths(INPUT));
                prop_assert_eq!(report.not_found, paths(NOT_FOUND));
            }
            None => prop_assert!(!complete),
        }
    }

    /// The template of a dep-info file expands to the same text under the same roots and
    /// environment, and to the text of the other worktree under its roots.
    #[test]
    fn dep_info_template_expands_back(
        files in vec(("[ab]{0,1}", "[a-z/. ]{1,6}"), 1..4),
        env in vec(("[A-Z]{1,3}", "[a-z\\\\\n=]{0,4}"), 0..3),
    ) {
        let mut seen = std::collections::BTreeSet::new();
        let env: Vec<_> = env.into_iter().filter(|(name, _)| seen.insert(name.clone())).collect();
        let path = |(under, rest): &(String, String), target: &str| {
            if under.is_empty() { format!("src/{rest}") } else { format!("{target}/{rest}") }
        };
        let text = |target: &str| {
            let deps: Vec<String> = files.iter().map(|f| rustc_escape_path(&path(f, target))).collect();
            let mut t = format!("{target}/x.d: {}\n\n", deps.join(" "));
            for (name, value) in &env {
                let _ = writeln!(t, "# env-dep:{name}={}", rustc_escape_env(value));
            }
            t
        };
        let lookup = |name: &str| {
            env.iter().rev().find(|(n, _)| n == name).map(|(_, v)| OsString::from(v))
        };
        let first = text("/w1/target");
        let info = DepInfo::parse(first.as_bytes()).expect("rustc dep-info parses");
        let template = info.template(&roots("/w1/target")).expect("no separator byte");
        let same = expand_template(&template, &roots("/w1/target"), &lookup);
        prop_assert_eq!(same.as_deref(), Some(first.as_bytes()));
        let moved = expand_template(&template, &roots("/w2/target"), &lookup);
        let second = text("/w2/target");
        prop_assert_eq!(moved.as_deref(), Some(second.as_bytes()));
    }
}
