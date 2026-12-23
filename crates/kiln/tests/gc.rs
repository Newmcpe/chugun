use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use kiln_action::coord::Coord;
use kiln_action::digest::{ActionKind, Digest, K1, K2};
use kiln_action::record::{
    ActionCache, BlobKey, Exposure, FORMAT_VERSION, Form, Output, Record, Role,
};
use kiln_action::worktree::Manifests;
use kiln_store::{ContentKey, Store, Verify};

struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
    actions: ActionCache,
}

fn k1(name: &str) -> K1 {
    K1(Digest::of(name.as_bytes()))
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        Self {
            store: Store::open(&root, Verify::Off).unwrap(),
            actions: ActionCache::new(root.join("actions")),
            dir,
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("store")
    }

    fn blob(&self, text: &str) -> ContentKey {
        let file = self.dir.path().join("src");
        fs::write(&file, text).unwrap();
        self.store.publish(&file).unwrap()
    }

    fn record(&self, name: &str, group: Option<&str>, created_ns: u64, blobs: &[ContentKey]) -> K1 {
        let outputs = blobs
            .iter()
            .enumerate()
            .map(|(i, blob)| Output {
                role: Role::new("exe"),
                exposure: Exposure::Implementation,
                form: Form::File,
                name: format!("{name}{i}"),
                blob: BlobKey(*blob),
                size: 1,
                executable: true,
                keep: true,
            })
            .collect();
        let record = Record {
            v: FORMAT_VERSION,
            k1: k1(name),
            k2: K2(Digest::of(format!("k2{name}").as_bytes())),
            tool: String::new(),
            kind: ActionKind("test".into()),
            label: name.into(),
            reads: Vec::new(),
            outputs,
            stdout_blob: None,
            stderr_blob: None,
            created_ns,
            group: group.map(str::to_owned),
        };
        self.actions.publish(&record).unwrap();
        record.k1
    }

    fn gc(&self, args: &[&str], log: Option<&Path>) -> String {
        self.gc_with(args, &[], log)
    }

    fn gc_with(&self, args: &[&str], env: &[(&str, &str)], log: Option<&Path>) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_kiln"));
        cmd.arg("gc")
            .args(args)
            .env("KILN_STORE", self.root())
            .env("KILN_STORE_FLOOR_GB", "0")
            .envs(env.iter().copied());
        if let Some(log) = log {
            cmd.env("KILN_TRACE", log);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn has_record(&self, name: &str) -> bool {
        self.actions.scan().records.iter().any(|r| r.label == name)
    }
}

fn trace_log(name: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("KILN_GC_TRACE_DIR")?);
    fs::create_dir_all(&dir).unwrap();
    let log = dir.join(format!("{name}.log"));
    let _ = fs::remove_file(&log);
    Some(log)
}

#[test]
fn gc_deletes_only_what_nothing_holds() {
    let f = Fixture::new();
    let shared = f.blob("shared");
    let blobs: Vec<ContentKey> = [
        "old",
        "new",
        "leased-old",
        "leased-new",
        "rooted-old",
        "rooted-new",
    ]
    .iter()
    .map(|t| f.blob(t))
    .collect();
    let orphan = f.blob("orphan");
    f.record("old", Some("a"), 1, &[blobs[0], shared]);
    f.record("new", Some("a"), 2, &[blobs[1], shared]);
    let leased = f.record("leased-old", Some("b"), 1, &[blobs[2]]);
    f.record("leased-new", Some("b"), 2, &[blobs[3]]);
    let rooted = f.record("rooted-old", Some("c"), 1, &[blobs[4]]);
    f.record("rooted-new", Some("c"), 2, &[blobs[5]]);
    Manifests::new(&f.root())
        .record(Path::new("/worktree"), &rooted)
        .unwrap();

    let exec = |name: &str| {
        let dir = f.root().join("exec").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("test-binary"), "clone").unwrap();
        dir
    };
    let stale_exec = exec("stale");
    let leased_exec = exec("leased");
    let held_exec = exec(&blobs[4].to_hex());

    let coord = Coord::open(&f.root()).unwrap();
    let mut lease = coord.lease().unwrap();
    lease.hold(&leased).unwrap();
    lease.hold_path(&leased_exec.join("test-binary")).unwrap();

    let report = f.gc(&["--json"], None);
    assert!(report.contains("\"mode\": \"report\""));
    assert!(f.has_record("old") && f.store.contains(&orphan));

    f.gc(
        &["--delete", "--yes"],
        trace_log("gc_deletes_only_what_nothing_holds").as_deref(),
    );

    assert!(!f.has_record("old"));
    assert!(
        [
            "new",
            "leased-old",
            "leased-new",
            "rooted-old",
            "rooted-new"
        ]
        .iter()
        .all(|n| f.has_record(n))
    );
    assert!(!f.store.contains(&blobs[0]) && !f.store.contains(&orphan));
    assert!(!stale_exec.exists() && leased_exec.exists() && held_exec.exists());
    assert!(f.store.contains(&shared));
    assert!(blobs[1..].iter().all(|b| f.store.contains(b)));
    drop(lease);
}

#[test]
fn eviction_needs_the_flag_and_age() {
    let f = Fixture::new();
    let old = f.blob("old");
    let young = f.blob("young");
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    )
    .unwrap();
    f.record("old", None, 1, &[old]);
    f.record("young", None, now, &[young]);
    f.gc(&["--delete", "--yes"], None);
    assert!(f.has_record("old"));
    f.gc(&["--delete", "--yes", "--evict-expired"], None);
    assert!(!f.has_record("old") && f.has_record("young"));
    assert!(!f.store.contains(&old) && f.store.contains(&young));
}

#[test]
fn the_floor_evicts_rooted_records_but_never_a_leased_one() {
    let f = Fixture::new();
    let cold = f.blob("cold");
    let leased_blob = f.blob("leased");
    let rooted = f.record("cold", None, 1, &[cold]);
    let leased = f.record("leased", None, 1, &[leased_blob]);
    let manifests = Manifests::new(&f.root());
    manifests.record(Path::new("/worktree"), &rooted).unwrap();
    manifests.record(Path::new("/worktree"), &leased).unwrap();
    let coord = Coord::open(&f.root()).unwrap();
    let mut lease = coord.lease().unwrap();
    lease.hold(&leased).unwrap();

    let no_room = [("KILN_STORE_FLOOR_GB", "1000000000")];
    f.gc_with(&["--delete", "--yes"], &[], None);
    assert!(f.has_record("cold"));
    f.gc_with(
        &["--delete", "--yes"],
        &no_room,
        trace_log("the_floor_evicts_rooted_records_but_never_a_leased_one").as_deref(),
    );
    assert!(!f.has_record("cold") && !f.store.contains(&cold));
    assert!(f.has_record("leased") && f.store.contains(&leased_blob));
    drop(lease);
}

#[test]
fn a_file_that_is_not_a_record_holds_the_blobs_it_names() {
    let f = Fixture::new();
    let named = f.blob("named");
    let orphan = f.blob("orphan");
    let key = k1("foreign").0.to_hex();
    let dir = f.root().join("actions").join(&key[..2]).join(&key[2..]);
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("old-shape.json");
    fs::write(
        &file,
        format!("{{\"v\":1,\"kind\":\"older\",\"outputs\":[{{\"blob\":\"{named}\"}}]}}"),
    )
    .unwrap();

    let report = f.gc(&["--delete", "--yes", "--evict-expired"], None);
    assert!(report.contains("1 files are not records"), "{report}");
    assert!(file.exists() && f.store.contains(&named) && !f.store.contains(&orphan));

    let old = std::time::SystemTime::now() - std::time::Duration::from_hours(15 * 24);
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(old)
        .unwrap();
    f.gc(&["--delete", "--yes", "--evict-expired"], None);
    assert!(!file.exists() && !f.store.contains(&named));
}
