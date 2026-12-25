//! `chugun volume` gives a machine with ext4 the clones and the compression of btrfs.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use chugun_action::error::{Context, Error, Result};
use chugun_action::files::present;
use chugun_action::services::store_root;
use chugun_store::os;
use chugun_store::volume::{Volume, is_on_ext4};

use crate::cargo_config::{self, BUILD_DIR};
use crate::setup::{report, usage};

const HELP: &str = "\
Usage: chugun volume [--remove]

For Linux on ext4, which has no clones and no compression. Makes a btrfs volume in a file, mounts it
now and at each start, and puts the store and the build directories of Cargo there. The file takes
only the space that is in use. Needs btrfs-progs, Cargo 1.91 or later, and sudo for the mount.
The store starts empty. --remove deletes the volume with all that is in it, and undoes the rest.
";

/// `discard` gives the space of deleted files back to ext4.
const MOUNT: &str = r#"
set -e
image=$1 at=$2 owner=$3
options=loop,noatime,discard
mount -t btrfs -o "$options" "$image" "$at"
trap 'umount "$at"; rm -f /etc/fstab.chugun' EXIT
mkdir "$at/store" "$at/build"
chown "$owner" "$at" "$at/store" "$at/build"
cp -p /etc/fstab /etc/fstab.chugun
[ -z "$(tail -c 1 /etc/fstab)" ] || echo >> /etc/fstab.chugun
echo "$image $at btrfs $options,nofail 0 0" >> /etc/fstab.chugun
mv -f /etc/fstab.chugun /etc/fstab
trap - EXIT
[ ! -d /run/systemd/system ] || systemctl daemon-reload
"#;

const UNMOUNT: &str = r#"
set -e
image=$1 at=$2
if mountpoint -q "$at"; then umount "$at"; fi
cp -p /etc/fstab /etc/fstab.chugun
awk -v image="$image" '$1 != image' /etc/fstab > /etc/fstab.chugun
mv -f /etc/fstab.chugun /etc/fstab
[ ! -d /run/systemd/system ] || systemctl daemon-reload
"#;

pub fn main(args: &[String]) -> ExitCode {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args.as_slice() {
        [] => create(),
        ["--remove"] => remove(),
        _ => return usage(HELP),
    };
    report("volume", done)
}

/// The directory for the files of the volume.
fn home() -> Result<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(std::env::home_dir()?.join(".local/share")));
    let home = data.ok_or_else(|| Error::new("HOME is not set"))?;
    Ok(home.join("chugun"))
}

fn create() -> Result<String> {
    if std::env::var_os("CHUGUN_STORE").is_some() {
        return Err(Error::new(
            "CHUGUN_STORE names the store. Unset it, and chugun puts the store on the volume",
        ));
    }
    let root = store_root()?;
    let home = home()?;
    if !is_on_ext4(&root) || !is_on_ext4(&home) {
        return Err(Error::new(format!(
            "{} is not on ext4, so it needs no volume",
            root.display()
        )));
    }
    let config = cargo_config::of_user()?;
    if let Some(dir) = cargo_config::setting(&config, BUILD_DIR)? {
        return Err(Error::new(format!(
            "{} already sets the build directory {dir}. Remove that line first",
            config.display()
        )));
    }
    fs::create_dir_all(&home).context(home.display())?;
    let volume = Volume::at(os::canonical(&home).context(home.display())?);
    let (image, mount_point) = (volume.image(), volume.mount_point());
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+@".contains(c);
    if !mount_point
        .to_str()
        .is_some_and(|text| text.chars().all(plain))
    {
        return Err(Error::new(format!(
            "/etc/fstab cannot hold the path {}",
            mount_point.display()
        )));
    }
    if image.exists() {
        return Err(Error::new(format!(
            "{} is there already. `chugun volume --remove` deletes it",
            image.display()
        )));
    }
    // Without the mount, builds find these directories on ext4 and still work.
    for dir in [volume.store(), volume.builds()] {
        fs::create_dir_all(&dir).context(dir.display())?;
    }
    if let Err(e) = format(&image).and_then(|()| mount(&volume)) {
        fs::remove_file(&image).context(image.display())?;
        return Err(e);
    }
    move_store(&root, &volume.store()).context(root.display())?;
    cargo_config::set(&config, BUILD_DIR, Some(&volume.build_dir()))?;
    Ok(format!(
        "The store and the build directories of Cargo are now on {}, a btrfs volume in {}.\n\
         Only finished programs still go to `target`. Run `cargo clean` in your worktrees once to \
         delete the old files there.\n\
         `chugun volume --remove` undoes this.",
        mount_point.display(),
        image.display()
    ))
}

/// Makes the file with an empty btrfs. A full ext4 would damage the volume, so a tenth stays free.
fn format(image: &Path) -> Result<()> {
    let dir = image.parent().unwrap_or(image);
    let free = os::free_bytes(dir).context(dir.display())?;
    File::create_new(image)
        .and_then(|file| file.set_len(free - free / 10))
        .context(image.display())?;
    // Debian keeps the directories of root out of the PATH of a user.
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    path.push(":/usr/sbin:/sbin");
    let mut mkfs = Command::new("mkfs.btrfs");
    mkfs.arg("-q").arg(image).env("PATH", path);
    match mkfs.status() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Error::new(
            "mkfs.btrfs is missing. Install btrfs-progs, for example with `sudo apt install btrfs-progs`",
        )),
        done => finish("mkfs.btrfs", done),
    }
}

fn finish(name: &str, done: io::Result<std::process::ExitStatus>) -> Result<()> {
    let status = done.context(name)?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::new(format!("{name} failed: {status}")))
    }
}

fn mount(volume: &Volume) -> Result<()> {
    let image = volume.image();
    let mount_point = volume.mount_point();
    let mine = fs::metadata(&image).context(image.display())?;
    eprintln!(
        "chugun uses sudo to mount {} and to add it to /etc/fstab",
        mount_point.display()
    );
    let owner = format!("{}:{}", mine.uid(), mine.gid());
    as_root(MOUNT, [image.into(), mount_point.into(), owner.into()])
}

fn as_root(script: &str, args: impl IntoIterator<Item = OsString>) -> Result<()> {
    let mut sudo = Command::new("sudo");
    sudo.args(["sh", "-c", script, "chugun"]).args(args);
    finish("sudo", sudo.status())
}

/// Puts a link to `store` in the place of the old store. The objects of the old one are packed for
/// ext4 and would share no space, so they go.
fn move_store(root: &Path, store: &Path) -> io::Result<()> {
    if let Some(parent) = root.parent() {
        fs::create_dir_all(parent)?;
    }
    let old = root.with_extension(format!("old-{}", std::process::id()));
    let was_there = present(fs::rename(root, &old))?.is_some();
    symlink(store, root)?;
    if was_there && !old.is_symlink() {
        fs::remove_dir_all(&old)?;
    } else if was_there {
        fs::remove_file(&old)?;
    }
    Ok(())
}

fn remove() -> Result<String> {
    let home = home()?;
    let there = present(os::canonical(&home)).context(home.display())?;
    let volume = Volume::at(there.unwrap_or(home));
    let (image, mount_point) = (volume.image(), volume.mount_point());
    if !image.exists() {
        return Ok(format!("{} does not exist", image.display()));
    }
    eprintln!(
        "chugun uses sudo to unmount {} and to take it out of /etc/fstab",
        mount_point.display()
    );
    as_root(UNMOUNT, [image.clone().into(), mount_point.clone().into()])?;
    let config = cargo_config::of_user()?;
    if cargo_config::setting(&config, BUILD_DIR)? == Some(volume.build_dir()) {
        cargo_config::set(&config, BUILD_DIR, None)?;
    }
    let root = store_root()?;
    if fs::read_link(&root).is_ok_and(|to| to == volume.store()) {
        fs::remove_file(&root).context(root.display())?;
    }
    fs::remove_dir_all(&mount_point).context(mount_point.display())?;
    fs::remove_file(&image).context(image.display())?;
    Ok(format!("{} is gone", image.display()))
}
