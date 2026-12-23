//! Environment-gated probes: CLI location and keyring detection. Each
//! test mutates process-global env, serialized by a static lock.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusty_drive_core::keyring::KeyringStatus;
use rusty_drive_core::{keyring, locate};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn new() -> Self {
        Self { saved: Vec::new() }
    }

    fn set(&mut self, key: &'static str, value: Option<&Path>) {
        // SAFETY: serialized by ENV_LOCK.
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
            // SAFETY: serialized by ENV_LOCK.
            match old {
                Some(v) => unsafe { std::env::set_var(key, v) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

fn executable(path: &Path) {
    std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn isolated_env(temp: &Path) -> EnvGuard {
    let mut env = EnvGuard::new();
    env.set("HOME", Some(temp));
    env.set("PATH", Some(temp));
    env.set("RD_CLI_PATH", None);
    env
}

#[test]
fn locate_prefers_env_path() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = isolated_env(temp.path());
    env.set("RD_CLI_PATH", Some(Path::new("/usr/bin/env")));
    let found = locate::locate(None).expect("env path found");
    assert_eq!(found.source, locate::LocationSource::Env);
    assert_eq!(found.path, PathBuf::from("/usr/bin/env"));
}

#[test]
fn locate_finds_path_entry() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    executable(&temp.path().join("proton-drive"));
    let _env = isolated_env(temp.path());
    let found = locate::locate(None).expect("PATH entry found");
    assert_eq!(found.source, locate::LocationSource::Path);
}

#[test]
fn locate_finds_home_well_known() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    executable(&bin.join("proton-drive"));
    let _env = isolated_env(temp.path());
    let found = locate::locate(None).expect("well-known entry found");
    assert_eq!(found.source, locate::LocationSource::WellKnown);
}

#[test]
fn locate_returns_none_when_absent() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = isolated_env(temp.path());
    assert!(locate::locate(None).is_none());
}

#[test]
fn explicit_path_wins_over_env() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = isolated_env(temp.path());
    env.set("RD_CLI_PATH", Some(Path::new("/usr/bin/true")));
    let found = locate::locate(Some(Path::new("/usr/bin/env"))).unwrap();
    assert_eq!(found.source, locate::LocationSource::Explicit);
    assert_eq!(found.path, PathBuf::from("/usr/bin/env"));
}

static KEYRING_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn keyring_unavailable_without_session_bus() {
    let _lock = KEYRING_LOCK.lock().await;
    let mut env = EnvGuard::new();
    // An unreachable address beats zbus's autolaunch fallback.
    env.set(
        "DBUS_SESSION_BUS_ADDRESS",
        Some(Path::new("unix:path=/nonexistent")),
    );
    env.set("PROTON_DRIVE_CREDENTIALS_STORE", None);
    let status = keyring::probe_secret_service(None).await;
    assert_eq!(status, KeyringStatus::Unavailable, "{status:?}");
}

#[tokio::test]
async fn keyring_available_with_credential_store_override() {
    let _lock = KEYRING_LOCK.lock().await;
    let mut env = EnvGuard::new();
    env.set(
        "DBUS_SESSION_BUS_ADDRESS",
        Some(Path::new("unix:path=/nonexistent")),
    );
    env.set("PROTON_DRIVE_CREDENTIALS_STORE", Some(Path::new("pass")));
    let status = keyring::probe_secret_service(None).await;
    assert_eq!(status, KeyringStatus::Available, "{status:?}");
}

#[tokio::test]
async fn keyring_available_with_explicit_override_argument() {
    let _lock = KEYRING_LOCK.lock().await;
    let mut env = EnvGuard::new();
    env.set(
        "DBUS_SESSION_BUS_ADDRESS",
        Some(Path::new("unix:path=/nonexistent")),
    );
    env.set("PROTON_DRIVE_CREDENTIALS_STORE", None);
    let status = keyring::probe_secret_service(Some("pass")).await;
    assert_eq!(status, KeyringStatus::Available, "{status:?}");
}

#[test]
fn locate_falls_through_non_executable_env_path() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut env = isolated_env(temp.path());
    // RD_CLI_PATH points at a non-executable file: the env probe fails
    // and location falls through to PATH and the well-known dirs.
    let plain = temp.path().join("plain");
    std::fs::write(&plain, "not executable").unwrap();
    env.set("RD_CLI_PATH", Some(&plain));
    match locate::locate(None) {
        None => {}
        Some(found) => assert_eq!(found.source, locate::LocationSource::WellKnown),
    }
}

#[test]
fn locate_falls_through_empty_path_entries() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = isolated_env(temp.path());
    // PATH holds only this empty temp dir: the loop must finish and fall
    // through to the well-known dirs.
    match locate::locate(None) {
        None => {}
        Some(found) => assert_eq!(found.source, locate::LocationSource::WellKnown),
    }
}

#[tokio::test]
async fn keyring_probe_classifies_the_live_bus() {
    let _lock = KEYRING_LOCK.lock().await;
    let mut env = EnvGuard::new();
    env.set("PROTON_DRIVE_CREDENTIALS_STORE", None);
    // Whatever session bus this environment provides (or lacks): the probe
    // must classify within its timeout, never hang or panic.
    let status = keyring::probe_secret_service(None).await;
    assert!(
        matches!(
            status,
            KeyringStatus::Available | KeyringStatus::Unavailable
        ),
        "{status:?}"
    );
}
