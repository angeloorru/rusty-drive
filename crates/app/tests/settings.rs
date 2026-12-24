//! Settings load/save tests, including the corrupt-file recovery paths.

use std::path::Path;
use std::sync::Mutex;

use rusty_drive::settings::{self, Settings};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    saved: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn new(temp: &Path) -> Self {
        // SAFETY: serialized by ENV_LOCK in this test binary.
        let saved = std::env::var_os("XDG_CONFIG_HOME");
        unsafe { std::env::set_var("XDG_CONFIG_HOME", temp) };
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: serialized by ENV_LOCK in this test binary.
        match self.saved.take() {
            Some(v) => unsafe { std::env::set_var("XDG_CONFIG_HOME", v) },
            None => unsafe { std::env::remove_var("XDG_CONFIG_HOME") },
        }
    }
}

fn config_path(temp: &Path) -> std::path::PathBuf {
    temp.join("rusty-drive").join("config.json")
}

#[test]
fn save_and_load_roundtrip() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    settings::save(&Settings {
        cli_path: Some("/usr/bin/proton-drive".into()),
        local_root: Some("/home/user/drive".into()),
        remote_root: Some("/my-files".into()),
        account_cache: None,
        profile_image: Some("/home/user/.config/rusty-drive/avatar.png".into()),
    })
    .unwrap();
    let loaded = settings::load();
    assert_eq!(loaded.cli_path.as_deref(), Some("/usr/bin/proton-drive"));
    assert_eq!(loaded.local_root.as_deref(), Some("/home/user/drive"));
    assert_eq!(loaded.remote_root.as_deref(), Some("/my-files"));
    assert_eq!(
        loaded.profile_image.as_deref(),
        Some("/home/user/.config/rusty-drive/avatar.png")
    );
}

#[test]
fn load_without_file_returns_defaults() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    let loaded = settings::load();
    assert!(loaded.cli_path.is_none());
    assert!(loaded.local_root.is_none());
    assert!(loaded.remote_root.is_none());
    assert!(loaded.profile_image.is_none());
}

#[test]
fn unparseable_settings_are_backed_up_and_defaulted() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    let dir = temp.path().join("rusty-drive");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(config_path(temp.path()), b"{ not json").unwrap();
    // A directory squatting on the backup name makes the rename fail:
    // the original must be preserved and defaults returned either way.
    std::fs::create_dir_all(dir.join("config.json.bak")).unwrap();

    let loaded = settings::load();
    assert!(loaded.cli_path.is_none(), "defaults after parse error");
    assert!(
        config_path(temp.path()).exists(),
        "unreadable file preserved for inspection"
    );
}

#[test]
fn unreadable_settings_are_defaulted() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    // A directory at the config path: reading fails with a non-NotFound
    // error, which must also yield defaults.
    std::fs::create_dir_all(config_path(temp.path())).unwrap();
    let loaded = settings::load();
    assert!(loaded.cli_path.is_none());
}

#[test]
fn legacy_settings_without_profile_image_load_with_none() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _env = EnvGuard::new(temp.path());
    let dir = temp.path().join("rusty-drive");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        config_path(temp.path()),
        r#"{"cli_path":null,"local_root":null,"remote_root":null}"#,
    )
    .unwrap();

    let loaded = settings::load();
    assert!(loaded.profile_image.is_none());
}
