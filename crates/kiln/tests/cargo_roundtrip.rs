use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::SystemTime;

use tempfile::TempDir;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn cargo(root: &Path, store: &Path, args: &[&str]) -> String {
    let out = Command::new("cargo")
        .args(args)
        .current_dir(root)
        .env("RUSTC_WRAPPER", env!("CARGO_BIN_EXE_kiln"))
        .env("KILN_STORE", store)
        .env("KILN_STRICT", "1")
        .env("CARGO_INCREMENTAL", "0")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn events(store: &Path) -> Vec<String> {
    let log = fs::read_to_string(store.join("kiln.log")).unwrap_or_default();
    log.lines()
        .filter_map(|l| {
            let mut w = l.split(' ').skip(2);
            let event = w.next()?;
            let krate = w.next()?.strip_prefix("label=")?;
            matches!(event, "hit" | "miss-published").then(|| format!("{event} {krate}"))
        })
        .collect()
}

#[test]
fn cargo_accepts_delivered_outputs_as_fresh() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("ws");
    let store = dir.path().join("store");
    write(
        &root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n",
    );
    write(
        &root,
        "a/Cargo.toml",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(&root, "a/src/lib.rs", "pub fn a() -> u32 { 1 }\n");
    write(
        &root,
        "b/Cargo.toml",
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\na = { path = \"../a\" }\n",
    );
    write(&root, "b/src/lib.rs", "pub fn b() -> u32 { a::a() + 1 }\n");

    cargo(&root, &store, &["build"]);
    assert_eq!(events(&store), ["miss-published a", "miss-published b"]);

    cargo(&root, &store, &["clean"]);
    let started = SystemTime::now();
    let rebuilt = cargo(&root, &store, &["build"]);
    assert!(rebuilt.contains("Compiling a") && rebuilt.contains("Compiling b"));
    assert_eq!(&events(&store)[2..], ["hit a", "hit b"]);
    let rlib = fs::read_dir(root.join("target/debug/build/b"))
        .unwrap()
        .flatten()
        .flat_map(|e| fs::read_dir(e.path().join("out")).unwrap().flatten())
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "rlib"))
        .unwrap();
    assert!(fs::metadata(rlib).unwrap().modified().unwrap() >= started);

    let again = cargo(&root, &store, &["build"]);
    assert!(!again.contains("Compiling"), "{again}");
    assert_eq!(events(&store).len(), 4);
}
