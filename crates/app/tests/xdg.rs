//! XDG helper tests. Each test mutates process-global env, serialized by
//! a static lock.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusty_drive::xdg;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn new() -> Self {
        Self { saved: Vec::new() }
    }

    fn set(&mut self, key: &'static str, value: Option<&Path>) {
        // SAFETY: serialized by ENV_LOCK in this test binary.
        let old = std::env::var_os(key);
        match value {
            Some(v) => unsafe { std::env::set_var(key, v) },
            None => unsafe { std::env::remove_var(key) },
        }
        self.saved.push((key, old));
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, old) in self.saved.drain(..).rev() {
            // SAFETY: serialized by ENV_LOCK in this test binary.
            match old {
                Some(v) => unsafe { std::env::set_var(key, v) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

#[test]
fn state_dir_prefers_xdg_state_home() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = EnvGuard::new();
    env.set("XDG_STATE_HOME", Some(temp.path()));
    assert_eq!(
        xdg::state_dir(),
        temp.path().join("rusty-drive"),
        "XDG_STATE_HOME wins"
    );
}

#[test]
fn state_dir_falls_back_to_home() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = EnvGuard::new();
    env.set("XDG_STATE_HOME", None);
    env.set("HOME", Some(temp.path()));
    assert_eq!(
        xdg::state_dir(),
        temp.path().join(".local/state/rusty-drive"),
        "HOME fallback"
    );
}

#[test]
fn config_dir_falls_back_to_home() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = EnvGuard::new();
    env.set("XDG_CONFIG_HOME", None);
    env.set("HOME", Some(temp.path()));
    assert_eq!(xdg::config_dir(), temp.path().join(".config"));
    assert_eq!(
        xdg::autostart_entry(),
        temp.path().join(".config/autostart/rusty-drive.desktop")
    );
}

#[test]
fn pair_dir_is_stable_and_pair_specific() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = EnvGuard::new();
    env.set("XDG_STATE_HOME", Some(temp.path()));
    let a = xdg::pair_dir("/local/one", "/my-files");
    let b = xdg::pair_dir("/local/one", "/my-files");
    let c = xdg::pair_dir("/local/two", "/my-files");
    assert_eq!(a, b, "same pair, same dir");
    assert_ne!(a, c, "different pair, different dir");
    assert!(a.starts_with(temp.path()));
}

#[test]
fn autostart_exists_reports_filesystem_state() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = EnvGuard::new();
    env.set("XDG_CONFIG_HOME", Some(temp.path()));
    assert!(!xdg::autostart_entry_exists());
    std::fs::create_dir_all(temp.path().join("autostart")).unwrap();
    std::fs::write(temp.path().join("autostart/rusty-drive.desktop"), b"x").unwrap();
    assert!(xdg::autostart_entry_exists());
    let _ = PathBuf::new();
}
