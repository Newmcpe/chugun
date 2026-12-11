use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use kiln_store::{ContentKey, Store, StoreError, Verify};
use tempfile::TempDir;

fn fixture(verify: Verify) -> (TempDir, Store) {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path().join("store"), verify).unwrap();
    (dir, store)
}

fn write(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, bytes).unwrap();
    path
}

fn objects(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for shard in fs::read_dir(root.join("objects")).unwrap() {
        for obj in fs::read_dir(shard.unwrap().path()).unwrap() {
            found.push(obj.unwrap().path());
        }
    }
    found
}

#[test]
fn publish_names_blob_by_blake3_and_makes_it_read_only() {
    let (dir, store) = fixture(Verify::Full);
    let src = write(&dir, "in", b"hello");
    let key = store.publish(&src).unwrap();
    assert_eq!(key.to_hex(), blake3::hash(b"hello").to_hex().to_string());
    let obj = store.object_path(&key);
    assert_eq!(fs::read(&obj).unwrap(), b"hello");
    assert_eq!(
        fs::metadata(&obj).unwrap().permissions().mode() & 0o777,
        0o444
    );
    assert!(
        fs::read_dir(dir.path().join("store/staging"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn crash_at_any_publish_step_exposes_no_partial_object() {
    let (dir, store) = fixture(Verify::Full);
    let src = write(&dir, "in", b"payload");
    let root = dir.path().join("store");

    let staged = store.stage(&src).unwrap();
    let key = staged.key();
    assert!(!store.contains(&key));
    assert_eq!(objects(&root).len(), 0);
    std::mem::forget(staged);

    let staged = store.stage(&src).unwrap();
    staged.sync().unwrap();
    assert!(!store.contains(&key));
    std::mem::forget(staged);

    let staged = store.stage(&src).unwrap();
    staged.sync().unwrap();
    store.commit(&staged).unwrap();
    std::mem::forget(staged);
    assert_eq!(objects(&root).len(), 1);
    assert_eq!(fs::read(store.object_path(&key)).unwrap(), b"payload");

    let out = dir.path().join("out");
    store.materialize(&key, &out).unwrap();
    assert_eq!(fs::read(&out).unwrap(), b"payload");
}

#[test]
fn concurrent_publishers_of_same_bytes_leave_one_object() {
    let (dir, store) = fixture(Verify::Full);
    let store = Arc::new(store);
    let src = write(&dir, "in", &vec![7u8; 1 << 20]);
    let keys: Vec<ContentKey> = (0..8)
        .map(|_| {
            let (store, src) = (Arc::clone(&store), src.clone());
            thread::spawn(move || store.publish(&src).unwrap())
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|h| h.join().unwrap())
        .collect();
    assert!(keys.iter().all(|k| *k == keys[0]));
    assert_eq!(objects(&dir.path().join("store")).len(), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn rewriting_a_delivered_file_in_place_leaves_the_store_object_unchanged() {
    let (dir, store) = fixture(Verify::Full);
    let key = store.publish(&write(&dir, "in", b"original")).unwrap();
    let out = dir.path().join("out.o");
    store.materialize(&key, &out).unwrap();
    assert_ne!(fs::metadata(&out).unwrap().permissions().mode() & 0o200, 0);

    fs::OpenOptions::new().write(true).open(&out).unwrap();
    fs::write(&out, b"rewritten by rustc").unwrap();

    assert_eq!(fs::read(store.object_path(&key)).unwrap(), b"original");
    let again = dir.path().join("again");
    store.materialize(&key, &again).unwrap();
    assert_eq!(fs::read(&again).unwrap(), b"original");
}

#[cfg(target_os = "macos")]
#[test]
fn verify_on_read_detects_corruption_and_off_skips_it() {
    let (dir, store) = fixture(Verify::Full);
    let key = store.publish(&write(&dir, "in", b"good bytes")).unwrap();
    let obj = store.object_path(&key);
    fs::set_permissions(&obj, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&obj, b"evil bytes").unwrap();

    let out = dir.path().join("out");
    assert!(matches!(
        store.materialize(&key, &out),
        Err(StoreError::Corrupt { .. })
    ));
    assert!(!out.exists());

    let lax = Store::open(dir.path().join("store"), Verify::Off).unwrap();
    lax.materialize(&key, &out).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn materialize_of_missing_object_is_not_found() {
    let (dir, store) = fixture(Verify::Full);
    let key = blake3::hash(b"absent").to_hex().parse().unwrap();
    assert!(matches!(
        store.materialize(&key, &dir.path().join("o")),
        Err(StoreError::NotFound(_))
    ));
}
