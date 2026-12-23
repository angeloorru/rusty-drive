//! Single-instance guard based on an advisory file lock in the runtime
//! directory, with a `/tmp` fallback as a last resort.

use std::fs::File;
use std::path::{Path, PathBuf};

/// Outcome of taking the single-instance lock.
#[derive(Debug)]
#[doc(hidden)]
pub enum InstanceLock {
    /// Another instance already holds the lock; the caller exits quietly.
    Held,
    /// The lock could not be taken because of an I/O error; the caller
    /// warns and continues without the single-instance guard.
    IoError(std::io::Error),
    /// Lock acquired; the file must stay open for the process lifetime.
    Locked(File),
}

/// Lock file path inside `dir`.
pub fn lock_file(dir: &Path) -> PathBuf {
    dir.join("rusty-drive.lock")
}

/// Open (or create) `path` and try to take an exclusive advisory lock.
/// `Ok(None)` means another holder has it; `Err` is an I/O failure.
pub fn try_lock(path: &Path) -> Result<Option<File>, std::io::Error> {
    use fs4::fs_std::FileExt;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    match file.try_lock_exclusive() {
        Ok(true) => Ok(Some(file)),
        Ok(false) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Take the lock in `dir`, falling back to `fallback_dir` only when `dir`
/// cannot be used. The returned `File` stays open inside `Locked`.
#[doc(hidden)]
pub fn take_instance_lock_in(dir: &Path, fallback_dir: &Path) -> InstanceLock {
    let primary = lock_file(dir);
    match try_lock(&primary) {
        Ok(Some(file)) => InstanceLock::Locked(file),
        Ok(None) => InstanceLock::Held,
        Err(e) => {
            let fallback = lock_file(fallback_dir);
            if fallback != primary {
                match try_lock(&fallback) {
                    Ok(Some(file)) => {
                        tracing::debug!(
                            error = %e,
                            path = %primary.display(),
                            "instance lock unavailable; using fallback"
                        );
                        InstanceLock::Locked(file)
                    }
                    Ok(None) => InstanceLock::Held,
                    Err(fallback_err) => {
                        tracing::warn!(
                            error = %fallback_err,
                            path = %fallback.display(),
                            "cannot take instance lock"
                        );
                        InstanceLock::IoError(fallback_err)
                    }
                }
            } else {
                tracing::warn!(
                    error = %e,
                    path = %primary.display(),
                    "cannot take instance lock"
                );
                InstanceLock::IoError(e)
            }
        }
    }
}

/// Take the single-instance lock in `$XDG_RUNTIME_DIR` (falling back to
/// the temp directory).
pub fn take_instance_lock() -> InstanceLock {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    take_instance_lock_in(&dir, &std::env::temp_dir())
}
