//! Helpers shared by the integration test binaries.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Mutex;

/// Serializes env-mutating tests within each test binary (the test
/// runtime is single-threaded, but the guard documents the contract).
pub static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Points `XDG_CONFIG_HOME` at `path` for the test duration, restoring
/// the previous value on drop.
pub struct EnvGuard {
    saved: Option<OsString>,
}

impl EnvGuard {
    pub fn new(path: &Path) -> Self {
        // SAFETY: serialized by ENV_LOCK in the calling test binary.
        let saved = std::env::var_os("XDG_CONFIG_HOME");
        unsafe { std::env::set_var("XDG_CONFIG_HOME", path) };
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: serialized by ENV_LOCK in the calling test binary.
        match self.saved.take() {
            Some(v) => unsafe { std::env::set_var("XDG_CONFIG_HOME", v) },
            None => unsafe { std::env::remove_var("XDG_CONFIG_HOME") },
        }
    }
}
