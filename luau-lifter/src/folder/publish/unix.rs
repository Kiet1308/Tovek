//! The same on Linux and macOS, where every step goes by an open directory: one
//! that is swapped for a link between two steps is never followed.

use super::*;
use std::ffi::{CString, OsStr};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};

fn done(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

/// Opens `name` in `parent`. If that is a link, it fails.
fn open_at(parent: &File, name: &OsStr, flags: libc::c_int) -> io::Result<File> {
    let name = CString::new(name.as_bytes())?;
    // SAFETY: `name` ends with a zero, and whoever opens a file for writing says
    // with which rights.
    let opened = || done(unsafe {
        libc::openat(parent.as_raw_fd(), name.as_ptr(), flags | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o666 as libc::c_uint)
    });
    loop {
        match opened() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            // SAFETY: it was opened just now, for nobody else.
            opened => return opened.map(|file| unsafe { File::from_raw_fd(file) }),
        }
    }
}

fn unlink_at(parent: &File, name: &OsStr) -> io::Result<()> {
    let name = CString::new(name.as_bytes())?;
    // SAFETY: `name` ends with a zero.
    done(unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), 0) }).map(drop)
}

/// The folder `directory`, which is `root` or below it, opened step by step from
/// there; `make`: those that are missing are made. None is kept open: a process
/// may have 256 files open on macOS.
pub(super) fn open_folder(root: &Path, directory: &Path, make: bool) -> io::Result<File> {
    let mut folder = File::open(root)?;
    for name in contained_components(root, directory)? {
        let open = || open_at(&folder, name, libc::O_RDONLY | libc::O_DIRECTORY);
        let mut child = open();
        if make && child.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
            let name = CString::new(name.as_bytes())?;
            // SAFETY: `name` ends with a zero.
            match done(unsafe { libc::mkdirat(folder.as_raw_fd(), name.as_ptr(), 0o777) }) {
                // Another thread may have made it.
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => child = open(),
            }
        }
        folder = child?;
    }
    Ok(folder)
}

/// A file is made in one step or not at all, but nobody waits for that here.
pub(super) fn begin_file() {}

pub(super) fn open_generation_lock(root: &Path) -> io::Result<(File, File)> {
    let root = File::open(root)?;
    let lock = open_at(&root, ".tovek-output.lock".as_ref(), libc::O_RDWR | libc::O_CREAT | libc::O_NONBLOCK)?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "it is no regular file"));
    }
    Ok((lock, root))
}

pub(super) fn remove_regular_file(root: &Path, path: &Path) -> io::Result<()> {
    let parent = open_folder(root, path.parent().unwrap_or(root), false)?;
    let name = path.file_name().unwrap_or_default();
    if !open_at(&parent, name, libc::O_RDONLY | libc::O_NONBLOCK)?.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "it is no regular file"));
    }
    unlink_at(&parent, name)
}

pub(super) fn contained_components<'a>(root: &Path, path: &'a Path) -> io::Result<Vec<&'a OsStr>> {
    let denied = |why: String| io::Error::new(io::ErrorKind::PermissionDenied, why);
    let relative = path
        .strip_prefix(root)
        .map_err(|_| denied(format!("publication path {} is outside {}", path.display(), root.display())))?;
    let normal = |component| match component {
        std::path::Component::Normal(name) => Ok(name),
        _ => Err(denied("publication path contains an unsafe component".to_string())),
    };
    relative.components().map(normal).collect()
}

/// A new file with `bytes`; a full disk leaves none.
pub(super) fn create_whole(parent: &File, name: &OsStr, bytes: &[u8], flush: bool) -> io::Result<File> {
    let mut file = open_at(parent, name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)?;
    let written = file.write_all(bytes).and_then(|()| if flush { file.sync_all() } else { Ok(()) });
    written.inspect_err(|_| _ = unlink_at(parent, name))?;
    Ok(file)
}

/// Whether `name` is a plain file of its own, no link and no second name of
/// another, that has `bytes` in it; `None` if there is nothing.
pub(super) fn holds(parent: &File, name: &OsStr, bytes: &[u8]) -> Option<bool> {
    let own = |file: &File| {
        file.metadata().is_ok_and(|found| found.is_file() && found.nlink() == 1 && found.len() == bytes.len() as u64)
    };
    // Whoever opens a pipe otherwise waits for somebody at its other end.
    match open_at(parent, name, libc::O_RDONLY | libc::O_NONBLOCK) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        opened => Some(opened.is_ok_and(|file| own(&file) && same_bytes(&file, bytes))),
    }
}

/// Gives `temp`, a file in `parent`, the name of `path`, which is there too.
pub(super) fn publish((_, temp): &(File, String), parent: &File, path: &Path, replace_existing: bool) -> io::Result<()> {
    let from = CString::new(temp.as_str())?;
    let to = CString::new(path.file_name().unwrap_or_default().as_bytes())?;
    let folder = parent.as_raw_fd();
    // SAFETY: both names end with a zero.
    if replace_existing {
        done(unsafe { libc::renameat(folder, from.as_ptr(), folder, to.as_ptr()) })?;
    } else {
        // Unlike `renameat`, this fails if there is something.
        done(unsafe { libc::linkat(folder, from.as_ptr(), folder, to.as_ptr(), 0) })?;
        unlink_at(parent, temp.as_ref())?;
    }
    Ok(())
}

pub(super) fn discard((_, temp): &(File, String), parent: &File) {
    _ = unlink_at(parent, temp.as_ref());
}
