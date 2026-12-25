#![cfg(target_os = "linux")]
//! `chugun volume` on a real ext4. It changes `/etc/fstab`, so it runs only with
//! `CHUGUN_TEST_VOLUME=1`, for a user whose `sudo` asks for no password.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CONFIG: &str = "[net]\noffline = true\n";

struct Home(PathBuf);

impl Home {
    fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut command = Command::new(program.as_ref());
        command
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env("CARGO_HOME", self.0.join(".cargo"))
            .env("CHUGUN_SPECULATE", "off")
            .env("CARGO_INCREMENTAL", "0")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("CHUGUN_STORE")
            .env_remove("CARGO_TARGET_DIR");
        for name in ["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"] {
            command.env(name, env!("CARGO_BIN_EXE_chugun"));
        }
        command
    }

    fn chugun(&self, args: &[&str]) -> Output {
        let mut command = self.command(env!("CARGO_BIN_EXE_chugun"));
        command.args(args).output().unwrap()
    }

    fn build(&self, worktree: &str) {
        let dir = self.0.join(worktree);
        fs::create_dir_all(dir.join("src")).unwrap();
        let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
        fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        let mut cargo = self.command("cargo");
        let out = cargo.arg("build").current_dir(&dir).output().unwrap();
        assert!(out.status.success(), "{}", said(&out));
        assert!(dir.join("target/debug/app").exists());
    }

    fn builds(&self, worktree: &str) -> PathBuf {
        let volume = self.0.join(".local/share/chugun/volume/build");
        volume.join(self.0.join(worktree).strip_prefix("/").unwrap())
    }
}

fn said(out: &Output) -> String {
    let (stdout, stderr) = (&out.stdout, &out.stderr);
    String::from_utf8_lossy(stdout).into_owned() + &String::from_utf8_lossy(stderr)
}

fn done(out: &Output) -> String {
    assert!(out.status.success(), "{}", said(out));
    said(out)
}

#[test]
fn worktrees_on_ext4_share_a_volume_until_it_is_removed() {
    if std::env::var_os("CHUGUN_TEST_VOLUME").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = Home(fs::canonicalize(dir.path()).unwrap());
    let store = home.0.join(".cache/chugun");
    let config = home.0.join(".cargo/config.toml");
    for dir in [&store, &home.0.join(".cargo")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(store.join("old"), "").unwrap();
    fs::write(&config, CONFIG).unwrap();
    let fstab = fs::read_to_string("/etc/fstab").unwrap();
    assert!(done(&home.chugun(&["doctor"])).contains("`chugun volume` puts"));

    done(&home.chugun(&["volume"]));
    assert!(!store.join("old").exists());
    let doctor = done(&home.chugun(&["doctor"]));
    assert!(!doctor.contains("disk:"), "{doctor}");
    assert!(!doctor.contains("another volume"), "{doctor}");
    let again = home.chugun(&["volume"]);
    assert!(!again.status.success(), "{}", said(&again));

    home.build("main");
    home.build("other");
    let log = fs::read_to_string(store.join("chugun.log")).unwrap();
    assert!(log.contains(" hit "), "{log}");
    fs::remove_dir_all(home.0.join("other")).unwrap();
    done(&home.chugun(&["gc", "--delete", "--yes"]));
    assert!(home.builds("main").join(".chugun-build/debug").exists());
    assert!(!home.builds("other").join(".chugun-build").exists());

    done(&home.chugun(&["volume", "--remove"]));
    assert_eq!(fs::read_to_string("/etc/fstab").unwrap(), fstab);
    assert_eq!(fs::read_to_string(&config).unwrap(), CONFIG);
    assert!(!store.is_symlink());
    assert!(!home.0.join(".local/share/chugun/volume.btrfs").exists());
    home.build("main");
}
