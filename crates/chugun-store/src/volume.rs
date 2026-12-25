//! The btrfs volume that `chugun volume` makes in a file on ext4. It holds the store and the build
//! directories of Cargo. The place of the store tells whether it is on such a volume.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::os;

/// The build directory of a workspace, below a path that is the path of the workspace.
const BUILD: &str = ".chugun-build";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    home: PathBuf,
}

impl Volume {
    /// The volume whose files are in `home`. It need not exist.
    #[must_use]
    pub fn at(home: PathBuf) -> Self {
        Self { home }
    }

    /// The volume of the store at `root`, also while it is not mounted.
    #[must_use]
    pub fn of_store(root: &Path) -> Option<Self> {
        let store = os::canonical(root).ok()?;
        let volume = Self::at(store.parent()?.parent()?.to_path_buf());
        (volume.store() == store && volume.image().is_file()).then_some(volume)
    }

    #[must_use]
    pub fn image(&self) -> PathBuf {
        self.home.join("volume.btrfs")
    }

    #[must_use]
    pub fn mount_point(&self) -> PathBuf {
        self.home.join("volume")
    }

    #[must_use]
    pub fn store(&self) -> PathBuf {
        self.mount_point().join("store")
    }

    #[must_use]
    pub fn builds(&self) -> PathBuf {
        self.mount_point().join("build")
    }

    /// The value of `build.build-dir` for Cargo. The path of the workspace is a part of it, so
    /// [`Self::prune`] can see which workspaces are gone.
    #[must_use]
    pub fn build_dir(&self) -> String {
        format!("{}/{{workspace-root}}/{BUILD}", self.builds().display())
    }

    /// Deletes the build directories of the workspaces that are gone.
    ///
    /// # Errors
    /// Returns an error when a directory cannot be listed or deleted.
    pub fn prune(&self) -> io::Result<()> {
        let builds = self.builds();
        let mut dirs = vec![builds.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                if entry.file_name() != BUILD {
                    dirs.push(entry.path());
                    continue;
                }
                let inside = dir.strip_prefix(&builds).map_err(io::Error::other)?;
                if !Path::new("/").join(inside).try_exists()? {
                    fs::remove_dir_all(entry.path())?;
                }
            }
        }
        Ok(())
    }
}

/// The free space for the store at `root`. The file of a volume grows, so its disk counts too.
///
/// # Errors
/// Returns an error when a volume does not answer.
pub fn free_bytes(root: &Path) -> io::Result<u64> {
    let free = os::free_bytes(root)?;
    Ok(match Volume::of_store(root) {
        Some(volume) => free.min(os::free_bytes(&volume.home)?),
        None => free,
    })
}

/// True when `path`, or the nearest directory above it that exists, is on ext4.
#[must_use]
pub fn is_on_ext4(path: &Path) -> bool {
    path.ancestors()
        .find(|dir| dir.exists())
        .is_some_and(is_ext4)
}

#[cfg(target_os = "linux")]
fn is_ext4(dir: &Path) -> bool {
    const EXT4: rustix::fs::FsWord = 0xEF53;
    rustix::fs::statfs(dir).is_ok_and(|stat| stat.f_type == EXT4)
}

#[cfg(not(target_os = "linux"))]
fn is_ext4(_dir: &Path) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn volume() -> (tempfile::TempDir, Volume) {
        let dir = tempfile::tempdir().unwrap();
        let volume = Volume::at(os::canonical(dir.path()).unwrap());
        fs::create_dir_all(volume.store()).unwrap();
        (dir, volume)
    }

    #[test]
    fn a_store_belongs_to_a_volume_only_beside_its_image() {
        let (dir, volume) = volume();
        let link = dir.path().join("link");
        symlink(volume.store(), &link).unwrap();
        assert_eq!(Volume::of_store(&link), None);
        fs::write(volume.image(), "").unwrap();
        assert_eq!(Volume::of_store(&link), Some(volume.clone()));
        assert_eq!(Volume::of_store(&volume.mount_point()), None);
        assert!(free_bytes(&link).unwrap() > 0);
    }

    #[test]
    fn only_the_build_directories_of_missing_workspaces_go() {
        let (dir, volume) = volume();
        let build = |workspace: &Path| {
            let template = volume.build_dir();
            let build = template.replace("{workspace-root}", workspace.to_str().unwrap());
            fs::create_dir_all(Path::new(&build).join("debug")).unwrap();
            PathBuf::from(build)
        };
        let main = os::canonical(dir.path()).unwrap().join("repo");
        fs::create_dir(&main).unwrap();
        let (kept, gone) = (build(&main), build(&main.join("worktrees/old")));
        volume.prune().unwrap();
        assert!(kept.join("debug").exists());
        assert!(!gone.exists());
    }
}
