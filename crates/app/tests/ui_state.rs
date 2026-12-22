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
        cli_version: Some("0.9.0".into()),
        cli_untested: false,
        sync: None,
    };
    let json = state.to_json();
    assert!(json.contains("\"screen\":\"login\""), "json: {json}");
    assert!(json.contains("\"login_url\""), "json: {json}");
    let parsed: UiState = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.screen, Screen::Login);
    assert_eq!(parsed.error.as_deref(), Some("boom"));
    assert!(parsed.busy);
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
        tray_status(&state_with("running", Some("up to date"))),
        Some("synchronized")
    );
    assert_eq!(
        tray_status(&state_with("running", Some("applied 3 operations"))),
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
        tray_status(&settled("running", Some("applied 3 operations"))),
        Some("synchronized"),
        "a verified settled batch shows synchronized even with the applied detail"
    );
    assert_eq!(
        tray_status(&state_with(
            "syncing",
            Some("applying… 2 operations so far")
        )),
        Some("synchronizing")
    );
    assert_eq!(
        tray_status(&state_with("syncing", Some("scanning…"))),
        None,
        "a pure scan leaves the tray untouched"
    );
    assert_eq!(
        tray_status(&state_with("syncing", Some("syncing…"))),
        Some("synchronizing"),
        "a local-change pass shows the synchronizing icon immediately"
    );
    assert_eq!(
        tray_status(&state_with(
            "offline",
            Some("offline, will retry automatically")
        )),
        Some("offline")
    );
    assert_eq!(
        tray_status(&state_with(
            "warning",
            Some("last remote scan incomplete, retrying")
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

#[test]
fn settings_roundtrip_persists_to_config_dir() {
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
