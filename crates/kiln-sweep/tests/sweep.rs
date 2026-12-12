use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{OnceLock, RwLock};

use serde_json::Value;
use tempfile::TempDir;

// A child forked by one test thread inherits the lock descriptors that a sweep in
// another thread holds, and keeps the flock until it execs. Sweeps therefore run
// with no spawn in flight.
static SPAWN_VS_SWEEP: RwLock<()> = RwLock::new(());

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn dep_manifest(version: &str) -> String {
    format!("[package]\nname = \"dep\"\nversion = \"{version}\"\nedition = \"2024\"\n")
}

fn workspace() -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"dep\"]\nresolver = \"3\"\n",
    );
    write(root, "dep/Cargo.toml", &dep_manifest("0.1.0"));
    write(root, "dep/src/lib.rs", "pub fn n() -> u32 { 1 }\n");
    write(
        root,
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\nextra = []\n\n[dependencies]\ndep = { path = \"../dep\" }\n\n[build-dependencies]\ndep = { path = \"../dep\" }\n",
    );
    write(root, "app/build.rs", "fn main() {}\n");
    write(root, "app/src/lib.rs", "pub fn f() -> u32 { dep::n() }\n");
    write(
        root,
        "app/src/main.rs",
        "fn main() { println!(\"{}\", app::f()); }\n",
    );
    write(
        root,
        "app/tests/it.rs",
        "#[test]\nfn it() { assert_eq!(app::f(), 1); }\n",
    );
    dir
}

fn cargo(root: &Path, args: &[&str]) -> Vec<Value> {
    let spawning = SPAWN_VS_SWEEP.read().unwrap();
    let out = Command::new("cargo")
        .args(args)
        .args(["--message-format=json"])
        .current_dir(root)
        .env("RUSTC_WRAPPER", "")
        .env("CARGO_BUILD_RUSTC_WRAPPER", "")
        .env("CARGO_INCREMENTAL", "0")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    drop(spawning);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|v: &Value| v["reason"] == "compiler-artifact")
        .collect()
}

fn assert_fresh(root: &Path, args: &[&str]) {
    let artifacts = cargo(root, args);
    assert!(artifacts.len() > 1);
    let stale: Vec<_> = artifacts
        .iter()
        .filter(|a| a["fresh"] != true)
        .map(|a| a["target"]["name"].to_string())
        .collect();
    assert!(stale.is_empty(), "{args:?} rebuilt {stale:?}");
}

fn build_all(root: &Path) {
    cargo(root, &["build"]);
    cargo(root, &["test", "--no-run"]);
}

fn store() -> &'static Path {
    static STORE: OnceLock<TempDir> = OnceLock::new();
    STORE.get_or_init(|| TempDir::new().unwrap()).path()
}

fn sweep(args: &[&str]) -> Value {
    let args: Vec<String> = args
        .iter()
        .map(|a| (*a).to_owned())
        .chain(["--json".to_owned()])
        .collect();
    let mut out = Vec::new();
    let _sweeping = SPAWN_VS_SWEEP.write().unwrap();
    let _ = kiln_sweep::run_in(&Ok(store().to_path_buf()), &args, &mut out);
    serde_json::from_slice(&out).unwrap()
}

fn target(root: &Path) -> String {
    root.join("target").to_str().unwrap().to_owned()
}

fn unit_dirs(profile: &Path) -> BTreeMap<String, Vec<PathBuf>> {
    let mut map: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for pkg in fs::read_dir(profile.join("build")).unwrap() {
        let pkg = pkg.unwrap().path();
        for unit in fs::read_dir(&pkg).unwrap() {
            let unit = unit.unwrap().path();
            for entry in fs::read_dir(unit.join("fingerprint")).into_iter().flatten() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                if let Some(stem) = name.strip_suffix(".json") {
                    let key = format!("{}/{stem}", pkg.file_name().unwrap().to_str().unwrap());
                    map.entry(key).or_default().push(unit.clone());
                }
            }
        }
    }
    map
}

fn snapshot(root: &Path) -> BTreeSet<(PathBuf, u64)> {
    let mut out = BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                stack.push(path.clone());
            }
            out.insert((path, meta.len()));
        }
    }
    out
}

fn bump_dep(root: &Path) {
    write(root, "dep/Cargo.toml", &dep_manifest("0.1.1"));
}

#[test]
fn superseded_versions_go_and_kept_units_stay_fresh() {
    let ws = workspace();
    let root = ws.path();
    build_all(root);
    bump_dep(root);
    build_all(root);
    let profile = root.join("target/debug");
    let versions = unit_dirs(&profile);
    assert_eq!(versions["app/run-build-script-build-script-build"].len(), 2);
    assert_eq!(versions["app/test-integration-test-it"].len(), 2);

    let before = snapshot(&profile);
    let report = sweep(&["--report", "--min-age", "0", &target(root)]);
    assert_eq!(
        before,
        snapshot(&profile),
        "report mode wrote to the target dir"
    );
    let reclaim = &report["total_reclaimable"];
    assert!(reclaim["versions"].as_u64().unwrap() > 0);
    assert!(reclaim["apparent_bytes"].as_u64().unwrap() > 0);
    assert!(reclaim["physical_bytes"].as_u64().unwrap() > 0);

    let deleted = sweep(&["--delete", "--yes", "--min-age", "0", &target(root)]);
    assert_eq!(
        deleted["total_deleted"]["versions"], reclaim["versions"],
        "{deleted}"
    );
    for (unit, dirs) in unit_dirs(&profile) {
        assert_eq!(dirs.len(), 1, "{unit} still has several versions");
    }
    assert!(!profile.join(".kiln-trash").exists());
    assert_fresh(root, &["build"]);
    assert_fresh(root, &["test", "--no-run"]);
}

#[test]
fn feature_variants_stay() {
    let ws = workspace();
    let root = ws.path();
    build_all(root);
    cargo(root, &["build", "--features", "extra"]);
    let profile = root.join("target/debug");
    let before = unit_dirs(&profile);
    assert!(before["app/lib-app"].len() == 2, "{before:?}");

    sweep(&["--delete", "--yes", "--min-age", "0", &target(root)]);
    assert_eq!(unit_dirs(&profile), before);
    assert_fresh(root, &["build", "--features", "extra"]);
    assert_fresh(root, &["build"]);
}

#[test]
fn held_lock_skips_the_profile() {
    let ws = workspace();
    let root = ws.path();
    build_all(root);
    bump_dep(root);
    build_all(root);
    let profile = root.join("target/debug");
    let before = unit_dirs(&profile);

    let lock = File::open(profile.join(".cargo-build-lock")).unwrap();
    lock.lock_shared().unwrap();
    let report = sweep(&["--delete", "--yes", "--min-age", "0", &target(root)]);
    drop(lock);

    assert_eq!(report["targets"][0]["profiles"][0]["lock"], "held");
    assert_eq!(report["targets"][0]["skipped_locked"], true);
    assert_eq!(report["total_deleted"]["versions"], 0);
    assert_eq!(unit_dirs(&profile), before);
}

#[test]
fn a_leased_path_keeps_its_units() {
    let ws = workspace();
    let root = ws.path();
    build_all(root);
    bump_dep(root);
    build_all(root);
    let profile = root.join("target/debug");
    let before = unit_dirs(&profile);
    let coord = kiln_action::coord::Coord::open(store()).unwrap();
    let mut lease = coord.lease().unwrap();
    lease.hold_path(&profile.join("build/app")).unwrap();

    let report = sweep(&["--delete", "--yes", "--min-age", "0", &target(root)]);

    assert!(
        report["targets"][0]["profiles"][0]["unit_locked"]["versions"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(
        unit_dirs(&profile)["app/test-integration-test-it"],
        before["app/test-integration-test-it"]
    );
    drop(lease);
    sweep(&["--delete", "--yes", "--min-age", "0", &target(root)]);
    assert_eq!(unit_dirs(&profile)["app/test-integration-test-it"].len(), 1);
}

#[test]
fn recent_versions_survive_min_age() {
    let ws = workspace();
    let root = ws.path();
    build_all(root);
    bump_dep(root);
    build_all(root);
    let before = unit_dirs(&root.join("target/debug"));

    let report = sweep(&["--delete", "--yes", "--min-age", "1h", &target(root)]);

    assert_eq!(report["total_deleted"]["versions"], 0);
    assert_eq!(unit_dirs(&root.join("target/debug")), before);
}

#[test]
fn a_busy_unit_lock_keeps_the_unit() {
    let ws = workspace();
    let root = ws.path();
    build_all(root);
    bump_dep(root);
    build_all(root);
    let profile = root.join("target/debug");
    let before = unit_dirs(&profile);
    let locks: Vec<File> = before
        .values()
        .flatten()
        .map(|unit| {
            let lock = File::create(unit.join(".lock")).unwrap();
            lock.lock_shared().unwrap();
            lock
        })
        .collect();

    let report = sweep(&["--delete", "--yes", "--min-age", "0", &target(root)]);
    drop(locks);

    assert_eq!(report["total_deleted"]["versions"], 0, "{report}");
    assert_eq!(unit_dirs(&profile), before);
}
