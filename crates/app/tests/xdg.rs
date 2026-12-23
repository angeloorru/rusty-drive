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

#[test]
fn desktop_entry_installed_checks_user_and_system_data_dirs() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = EnvGuard::new();
    env.set("HOME", Some(temp.path()));
    env.set("XDG_DATA_HOME", None);
    // Point the system dirs at an empty temp dir so a desktop file from
    // the host system cannot leak into the assertions.
    env.set("XDG_DATA_DIRS", Some(temp.path()));
    assert!(!xdg::desktop_entry_installed(
        "io.github.angeloorru.rusty-drive"
    ));

    let user = temp.path().join(".local/share/applications");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(
        user.join("io.github.angeloorru.rusty-drive.desktop"),
        b"[Desktop Entry]",
    )
    .unwrap();
    assert!(
        xdg::desktop_entry_installed("io.github.angeloorru.rusty-drive"),
        "user data dir is searched via the HOME fallback"
    );
}

#[test]
fn program_on_path_matches_glib_exec_resolution() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = EnvGuard::new();
    env.set("PATH", Some(temp.path()));
    assert!(!xdg::program_on_path("rusty-drive"));

    std::fs::write(temp.path().join("rusty-drive"), b"#!/bin/sh\n").unwrap();
    assert!(xdg::program_on_path("rusty-drive"));
}

#[test]
fn desktop_entry_usable_requires_entry_and_exec() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = EnvGuard::new();
    env.set("HOME", Some(temp.path()));
    env.set("XDG_DATA_HOME", None);
    env.set("XDG_DATA_DIRS", Some(temp.path()));
    env.set("PATH", Some(temp.path()));
    assert!(!xdg::desktop_entry_usable(
        "io.github.angeloorru.rusty-drive",
        "rusty-drive"
    ));

    std::fs::write(temp.path().join("rusty-drive"), b"#!/bin/sh\n").unwrap();
    assert!(
        !xdg::desktop_entry_usable("io.github.angeloorru.rusty-drive", "rusty-drive"),
        "the exec program alone is not enough"
    );

    let dir = temp.path().join(".local/share/applications");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("io.github.angeloorru.rusty-drive.desktop"),
        b"[Desktop Entry]",
    )
    .unwrap();
    assert!(xdg::desktop_entry_usable(
        "io.github.angeloorru.rusty-drive",
        "rusty-drive"
    ));
}
