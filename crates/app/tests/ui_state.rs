//! Unit tests for UI state serialization and settings persistence.

use proton_drive_gui::settings::Settings;
use proton_drive_gui::uistate::{Screen, SyncState, UiState, tray_status};

#[test]
fn ui_state_roundtrips_and_uses_snake_case() {
    let state = UiState {
        screen: Screen::Login,
        busy: true,
        error: Some("boom".into()),
        login_url: Some("https://account.proton.me/login?x=1".into()),
        cli_version: Some("0.8.0".into()),
        cli_untested: false,
        cli_tested: Some("0.9.0".into()),
        cli_freshness: Some(proton_drive_gui::version::CliFreshness::Outdated),
        sync: None,
    };
    let json = state.to_json();
    assert!(json.contains("\"screen\":\"login\""), "json: {json}");
    assert!(json.contains("\"login_url\""), "json: {json}");
    assert!(json.contains("\"cli_tested\":\"0.9.0\""), "json: {json}");
    assert!(
        json.contains("\"cli_freshness\":\"outdated\""),
        "json: {json}"
    );
    let parsed: UiState = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.screen, Screen::Login);
    assert_eq!(parsed.error.as_deref(), Some("boom"));
    assert!(parsed.busy);
    assert_eq!(
        parsed.cli_freshness,
        Some(proton_drive_gui::version::CliFreshness::Outdated)
    );
}

#[test]
fn tested_cli_constant_matches_the_pin_file() {
    let pinned = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cli-tested.txt"),
    )
    .unwrap();
    assert_eq!(proton_drive_gui::version::CLI_TESTED_VERSION, pinned.trim());
}

#[test]
fn default_state_is_loading() {
    let state = UiState::default();
    assert_eq!(state.screen, Screen::Loading);
    assert!(!state.busy);
    assert!(state.error.is_none());
}

#[test]
fn tray_status_maps_sync_state() {
    let state_with = |status: &str, detail: Option<&str>| UiState {
        sync: Some(SyncState {
            status: status.into(),
            last_result: detail.map(|d| d.into()),
            ..Default::default()
        }),
        ..Default::default()
    };

    assert_eq!(tray_status(&UiState::default()), Some("inactive"));
    let busy = UiState {
        busy: true,
        ..Default::default()
    };
    assert_eq!(
        tray_status(&busy),
        Some("active"),
        "sign-in in progress shows the active icon"
    );
    assert_eq!(
        tray_status(&state_with("running", Some("Up to date"))),
        Some("synchronized")
    );
    assert_eq!(
        tray_status(&state_with("running", Some("Applied 3 operations"))),
        Some("synchronizing")
    );
    let settled = |status: &str, detail: Option<&str>| UiState {
        sync: Some(SyncState {
            status: status.into(),
            last_result: detail.map(|d| d.into()),
            settled: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        tray_status(&settled("running", Some("Applied 3 operations"))),
        Some("synchronized"),
        "a verified settled batch shows synchronized even with the applied detail"
    );
    assert_eq!(
        tray_status(&state_with(
            "syncing",
            Some("Applying… 2 operations so far")
        )),
        Some("synchronizing")
    );
    assert_eq!(
        tray_status(&state_with("syncing", Some("Scanning…"))),
        None,
        "a pure scan leaves the tray untouched"
    );
    assert_eq!(
        tray_status(&state_with("syncing", Some("Syncing…"))),
        Some("synchronizing"),
        "a local-change pass shows the synchronizing icon immediately"
    );
    assert_eq!(
        tray_status(&state_with(
            "offline",
            Some("Offline, will retry automatically")
        )),
        Some("offline")
    );
    assert_eq!(
        tray_status(&state_with(
            "warning",
            Some("Last remote scan incomplete, retrying")
        )),
        Some("warning")
    );
    assert_eq!(
        tray_status(&state_with("error", Some("boom"))),
        Some("error")
    );
    assert_eq!(
        tray_status(&state_with("unconfigured", None)),
        Some("inactive")
    );
}

/// Serializes tests that mutate XDG_CONFIG_HOME.
static CONFIG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn settings_roundtrip_persists_to_config_dir() {
    let _guard = CONFIG_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    // The app reads XDG_CONFIG_HOME at call time; restore afterwards.
    // SAFETY: single-threaded test; no other test mutates env concurrently.
    let old = std::env::var_os("XDG_CONFIG_HOME");
    unsafe { std::env::set_var("XDG_CONFIG_HOME", temp.path()) };
    let _restore = defer::restore_env(old, "XDG_CONFIG_HOME");

    let settings = Settings {
        cli_path: Some("/usr/bin/proton-drive".into()),
        local_root: Some("/home/test/ProtonDrive".into()),
        remote_root: Some("/my-files/Synced".into()),
        conflict_policy: Some("keep_both".into()),
    };
    proton_drive_gui::settings::save(&settings).unwrap();
    let loaded = proton_drive_gui::settings::load();
    assert_eq!(loaded.cli_path.as_deref(), Some("/usr/bin/proton-drive"));

    // Saving again (atomic rename over existing file) keeps working.
    proton_drive_gui::settings::save(&Settings::default()).unwrap();
    assert_eq!(proton_drive_gui::settings::load().cli_path, None);
}

/// Tiny guard to restore an env var when dropped (no external deps).
mod defer {
    pub fn restore_env(old: Option<std::ffi::OsString>, key: &'static str) -> impl Drop {
        struct Guard(Option<std::ffi::OsString>, &'static str);
        impl Drop for Guard {
            fn drop(&mut self) {
                // SAFETY: single-threaded test; no other test mutates env
                // concurrently.
                match &self.0 {
                    Some(v) => unsafe { std::env::set_var(self.1, v) },
                    None => unsafe { std::env::remove_var(self.1) },
                }
            }
        }
        Guard(old, key)
    }
}

#[test]
fn invalid_config_falls_back_to_defaults() {
    let _guard = CONFIG_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let old = std::env::var_os("XDG_CONFIG_HOME");
    // SAFETY: single-threaded test; no other test mutates env concurrently.
    unsafe { std::env::set_var("XDG_CONFIG_HOME", temp.path()) };
    let _restore = defer::restore_env(old, "XDG_CONFIG_HOME");

    std::fs::create_dir_all(temp.path().join("proton-drive-gui")).unwrap();
    std::fs::write(
        temp.path().join("proton-drive-gui/config.json"),
        "{not json",
    )
    .unwrap();
    let loaded = proton_drive_gui::settings::load();
    assert_eq!(loaded.cli_path, None);
    assert_eq!(loaded.local_root, None);
}
