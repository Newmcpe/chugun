use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use kiln_fence::ancestry::ancestor_scripts;
use kiln_fence::exec::{ExecClone, clone_binary};
use kiln_fence::{Grants, Options, Outcome, Spawn, run};
use tempfile::TempDir;

const SOURCE: &str = r#"
use std::{env, fs, path::PathBuf};
fn root() -> PathBuf { PathBuf::from(env::var("ROOT").unwrap()) }
fn temp() -> PathBuf { PathBuf::from(env::var("TMPDIR").unwrap()) }
#[test] fn plain() { assert_eq!(1 + 1, 2); }
#[test] fn fails() { assert_eq!(1 + 1, 3); }
#[test] #[should_panic] fn panics() { panic!("expected"); }
#[test] fn absent_outside() { assert!(!std::path::Path::new("/private/var/empty/zz-absent").exists()); }
#[test] fn forks() { let _ = std::process::Command::new("/bin/echo").status(); }
#[test] fn reads_root() { assert_eq!(fs::read_to_string(root().join("data.txt")).unwrap(), "x"); }
#[test] fn lists_root() { assert_eq!(fs::read_dir(root()).unwrap().count(), 1); }
#[test] fn canonicalizes_root() { fs::canonicalize(root().join("data.txt")).unwrap(); }
#[test] fn probes_absent_in_root() { assert!(!root().join("nope").exists()); }
#[test] fn temp_tree() {
    let d = temp().join("tree/sub");
    fs::create_dir_all(&d).unwrap();
    fs::write(d.join("a"), "1").unwrap();
    fs::rename(d.join("a"), d.join("b")).unwrap();
    assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
    fs::remove_dir_all(temp().join("tree")).unwrap();
}
#[test] fn temp_files() {
    let d = temp().join("files");
    fs::create_dir(&d).unwrap();
    fs::write(d.join("a"), "1").unwrap();
    fs::rename(d.join("a"), d.join("b")).unwrap();
    assert_eq!(fs::read_to_string(d.join("b")).unwrap(), "1");
    fs::remove_file(d.join("b")).unwrap();
    fs::remove_dir(&d).unwrap();
}
#[test] fn thread_and_clock() {
    let t = std::time::Instant::now();
    std::thread::spawn(|| {}).join().unwrap();
    let _ = (t.elapsed(), std::time::SystemTime::now());
}
#[test] fn reads_hostname_sysctl() { let _ = fs::metadata("/etc/hosts"); }
"#;

struct Fixture {
    _dir: TempDir,
    state: PathBuf,
    binary: PathBuf,
    root: PathBuf,
    temp: PathBuf,
}

fn fixture() -> Fixture {
    let dir = TempDir::new().unwrap();
    let base = fs::canonicalize(dir.path()).unwrap();
    fs::write(base.join("t.rs"), SOURCE).unwrap();
    let binary = base.join("t");
    let out = Command::new("rustc")
        .args(["--test", "-Cdebuginfo=0", "-o"])
        .arg(&binary)
        .arg(base.join("t.rs"))
        .env_remove("RUSTC_WRAPPER")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (state, root, temp) = (base.join("state"), base.join("root"), base.join("tmp"));
    for d in [&state, &root, &temp] {
        fs::create_dir(d).unwrap();
    }
    fs::write(root.join("data.txt"), "x").unwrap();
    Fixture {
        _dir: dir,
        state,
        binary,
        root,
        temp,
    }
}

impl Fixture {
    fn clone(&self) -> ExecClone {
        clone_binary(&self.state, &self.binary).unwrap()
    }

    fn run(&self, clone: &ExecClone, options: Options, args: &[&str]) -> Outcome {
        let grants = Grants {
            exec_dir: clone.dir.clone(),
            binary: clone.name.clone(),
            roots: vec![self.root.clone()],
            temp: Some(self.temp.clone()),
            lookups: ancestor_scripts(),
            ..Grants::default()
        };
        let profile = grants.render(options).unwrap().text;
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let env = [
            ("ROOT".into(), self.root.clone().into_os_string()),
            ("TMPDIR".into(), self.temp.clone().into_os_string()),
        ];
        run(&Spawn {
            profile: Some(&profile),
            program: &clone.path(),
            args: &args,
            env: &env,
            cwd: Path::new("/"),
        })
        .unwrap()
    }

    fn test(&self, clone: &ExecClone, name: &str) -> Outcome {
        self.run(clone, Options::default(), &["--exact", name, "--nocapture"])
    }
}

fn code(o: &Outcome) -> Option<i32> {
    match o {
        Outcome::Exited { code, .. } => Some(*code),
        _ => None,
    }
}

#[test]
fn the_first_exec_of_a_fresh_clone_runs_and_lists() {
    let f = fixture();
    let clone = f.clone();
    let list = f.run(&clone, Options::default(), &["--list", "--format", "terse"]);
    let Outcome::Exited {
        code: 0, stdout, ..
    } = list
    else {
        panic!("{list:?}")
    };
    assert!(String::from_utf8_lossy(&stdout).contains("plain: test"));
}

#[test]
fn what_a_test_needs_runs_and_each_other_denial_kills() {
    let f = fixture();
    let clone = f.clone();
    for ok in [
        "plain",
        "reads_root",
        "probes_absent_in_root",
        "temp_files",
        "thread_and_clock",
        "panics",
    ] {
        assert_eq!(code(&f.test(&clone, ok)), Some(0), "{ok}");
    }
    assert_eq!(code(&f.test(&clone, "fails")), Some(101));
    for killed in [
        "absent_outside",
        "forks",
        "lists_root",
        "canonicalizes_root",
    ] {
        assert_eq!(f.test(&clone, killed), Outcome::Killed, "{killed}");
    }
    let listing = Options {
        listing: true,
        ..Options::default()
    };
    for listed in ["lists_root", "canonicalizes_root", "temp_tree"] {
        let o = f.run(&clone, listing, &["--exact", listed, "--nocapture"]);
        assert_eq!(code(&o), Some(0), "{listed}");
    }
    let both = Options {
        deny_fork: false,
        deny_existence: false,
        listing: false,
    };
    for relaxed in ["absent_outside", "forks"] {
        let o = f.run(&clone, both, &["--exact", relaxed, "--nocapture"]);
        assert_ne!(o, Outcome::Killed, "{relaxed}");
    }
}

#[test]
fn a_broken_profile_is_unavailable_not_a_verdict() {
    let f = fixture();
    let out = run(&Spawn {
        profile: Some("(version 1)(bogus"),
        program: &f.binary,
        args: &[],
        env: &[],
        cwd: Path::new("/"),
    })
    .unwrap();
    assert!(matches!(out, Outcome::Unavailable(_)), "{out:?}");
}
