use std::io;
use std::path::Path;

#[cfg(target_os = "macos")]
pub(crate) fn clone_file(src: &Path, dst: &Path) -> io::Result<()> {
    reflink_copy::reflink(src, dst)
}

/// Many Linux file systems, such as ext4, have no clone, so a copy stands in for it.
#[cfg(target_os = "linux")]
pub(crate) fn clone_file(src: &Path, dst: &Path) -> io::Result<()> {
    reflink_copy::reflink_or_copy(src, dst).map(|_| ())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn clone_file(_src: &Path, _dst: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
