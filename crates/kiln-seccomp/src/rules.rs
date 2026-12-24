use std::path::PathBuf;

/// Trees that the Linux fence grants for read: the loader, the shared libraries, and the
/// CPU and cgroup files that the standard library reads for the thread count.
pub const READ_TREES: &[&str] = &[
    "/usr",
    "/lib",
    "/lib64",
    "/lib32",
    "/sys/devices/system/cpu",
    "/sys/fs/cgroup",
];
pub const READ_LITERALS: &[&str] = &[
    "/etc/ld.so.cache",
    "/dev/null",
    "/dev/zero",
    "/dev/urandom",
    "/dev/random",
];
pub const EXIST_LITERALS: &[&str] = &["/", "/etc", "/etc/ld.so.preload", "/dev", "/sys", "/proc"];
pub const WRITE_LITERALS: &[&str] = &["/dev/null"];

/// The grants of a fence as path sets, for a fence that judges each path itself.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    pub exec: PathBuf,
    pub read_literals: Vec<PathBuf>,
    pub read_trees: Vec<PathBuf>,
    pub write_trees: Vec<PathBuf>,
    pub exist_literals: Vec<PathBuf>,
    pub denied_trees: Vec<PathBuf>,
    pub denied_files: Vec<PathBuf>,
    pub deny_fork: bool,
    pub deny_existence: bool,
    pub listing: bool,
}
