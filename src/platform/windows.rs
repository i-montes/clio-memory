//! Windows: no permission bits. What keeps the memory private is the ACL of the person's profile
//! folder, which only they, SYSTEM and the administrators can enter, so a file must live inside it
//! (docs/superpowers/specs/2026-12-16-windows-design.md, «Archivos privados»).
// shortcut: the file's own ACL is never read; read it with a safe crate if memory outside the
// profile (CLIO_MEMORY_DATA) must be allowed.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// Holds the exclusive writer lock on a database file until dropped.
#[derive(Debug)]
pub struct WriterLock {
    _file: File,
}

/// Creates the file if missing; refuses one that is a link, not a regular file, or outside the
/// person's profile folder (S-23). `create_new` never follows a link.
pub fn prepare_db_file(path: &Path) -> Result<()> {
    match create_private_file(path) {
        Ok(_) => check_db_file(path),
        Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => check_db_file(path),
        Err(e) => Err(e),
    }
}

/// For read-only use: the file must exist, be a regular file (not a link) and live inside the
/// person's profile folder. Never creates or changes anything.
pub fn check_db_file(path: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound,
        _ => Error::Io(e),
    })?;
    if !meta.file_type().is_file() {
        return Err(Error::NotRegularFile(path.to_path_buf()));
    }
    let inside = profile().is_some_and(|profile| within(path, &profile));
    if !inside {
        return Err(Error::InsecurePermissions(path.to_path_buf()));
    }
    Ok(())
}

/// The profile folder whose ACL protects the memory: `USERPROFILE`, never `HOME` (which a
/// program or a test may point anywhere).
fn profile() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Whether `path` is inside `home`, both resolved to their final long form (a temporary folder
/// can come as `C:\Users\RUNNER~1\…`) and compared without letter case, as Windows does.
fn within(path: &Path, home: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).map(|c| c.to_string_lossy().to_lowercase());
    let (Ok(p), Ok(h)) = (canon(path), canon(home)) else {
        return false;
    };
    Path::new(&p).starts_with(Path::new(&h))
}

/// Creates `path` for the first time and returns it open for writing; fails with
/// `AlreadyExists` if it exists.
pub fn create_private_file(path: &Path) -> Result<File> {
    Ok(OpenOptions::new().write(true).create_new(true).open(path)?)
}

/// Takes an exclusive, non-blocking lock on `<db_path>.lock`.
pub fn try_lock_writer(db_path: &Path) -> Result<WriterLock> {
    let mut name = db_path.as_os_str().to_owned();
    name.push(".lock");
    try_lock(&PathBuf::from(name))?
        .map(|file| WriterLock { _file: file })
        .ok_or(Error::WriterLocked)
}

/// Takes an exclusive, non-blocking lock on `path` (created if missing), held while the file is
/// open; `None` when another process holds it.
pub fn try_lock(path: &Path) -> Result<Option<File>> {
    let file = lock_file(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Takes an exclusive lock on `path` (created if missing), waiting for whoever holds it; held
/// while the file is open.
pub fn lock(path: &Path) -> Result<File> {
    let file = lock_file(path)?;
    file.lock()?;
    Ok(file)
}

/// The lock file, opened for writing: Windows refuses a lock on a handle that only appends.
fn lock_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
}

/// Options for a private file: the profile folder's ACL is what keeps it private.
pub fn private_open_options() -> OpenOptions {
    OpenOptions::new()
}

/// A builder of private folders: they inherit the profile folder's ACL.
pub fn private_dir_builder() -> std::fs::DirBuilder {
    std::fs::DirBuilder::new()
}

/// Nothing to do: there are no permission bits to tighten.
pub fn restrict_dir(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Nothing to copy: a replaced file takes its folder's ACL, as the old one had.
pub fn keep_permissions(_old: Option<&std::fs::Metadata>, _file: &File) -> std::io::Result<()> {
    Ok(())
}

/// A file Windows can run as a program (by its extension).
pub fn is_executable(meta: &std::fs::Metadata) -> bool {
    meta.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_db_file_never_creates() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("m.db");
        assert!(matches!(check_db_file(&db), Err(Error::NotFound)));
        assert!(!db.exists());
    }

    /// The test runner's temporary folder is inside the profile (`%LOCALAPPDATA%\Temp`).
    #[test]
    fn a_file_inside_the_profile_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("m.db");
        prepare_db_file(&db).unwrap();
        check_db_file(&db).unwrap();
    }

    #[test]
    fn a_file_outside_the_profile_is_refused() {
        let home = profile().unwrap();
        let outside = home.parent().unwrap().parent().unwrap();
        assert!(!within(outside, &home));
        assert!(within(&home.join("."), &home));
    }

    #[test]
    fn second_lock_fails_until_first_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("m.db");
        let first = try_lock_writer(&db).unwrap();
        assert!(matches!(try_lock_writer(&db), Err(Error::WriterLocked)));
        drop(first);
        assert!(try_lock_writer(&db).is_ok());
    }
}
