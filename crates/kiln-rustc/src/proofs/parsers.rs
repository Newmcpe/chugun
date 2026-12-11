use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::PathBuf;

use proptest::collection::vec;
use proptest::prelude::*;

use crate::args;
use crate::depinfo::{DepInfo, escape_env, unescape_env};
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

fn ld64_record(opcode: u8, text: &[u8]) -> Vec<u8> {
    let mut r = vec![opcode];
    r.extend_from_slice(text);
    r.push(0);
    r
}

proptest! {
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
}
