//! Unit tests for UI state serialization and settings persistence.

use rusty_drive::settings::Settings;
use rusty_drive::uistate::{
    AccountUi, Screen, SyncPhase, SyncState, SyncStatus, TrayStatus, UiState, tray_status,
};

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
        cli_freshness: Some(rusty_drive::version::CliFreshness::Outdated),
        cli_checking: true,
        sync: None,
        pair_busy: false,
        account: None,
        profile_image: Some("/home/me/.config/rusty-drive/avatar.png".into()),
        profile_image_version: 7,
    };
    let json = state.to_json();
    assert!(json.contains("\"screen\":\"login\""), "json: {json}");
    assert!(json.contains("\"login_url\""), "json: {json}");
    assert!(json.contains("\"cli_tested\":\"0.9.0\""), "json: {json}");
    assert!(
        json.contains("\"cli_freshness\":\"outdated\""),
        "json: {json}"
    );
    assert!(json.contains("\"pair_busy\":false"), "json: {json}");
    assert!(json.contains("\"cli_checking\":true"), "json: {json}");
    assert!(
        json.contains("\"profile_image\":\"/home/me/.config/rusty-drive/avatar.png\""),
        "json: {json}"
    );
    let parsed: UiState = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.screen, Screen::Login);
    assert_eq!(parsed.error.as_deref(), Some("boom"));
    assert!(parsed.busy);
    assert!(parsed.cli_checking);
    assert_eq!(parsed.profile_image, state.profile_image);
    assert_eq!(parsed.profile_image_version, 7);
    assert_eq!(
        parsed.cli_freshness,
        Some(rusty_drive::version::CliFreshness::Outdated)
    );
}

#[test]
fn tested_cli_constant_matches_the_pin_file() {
    let pinned = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../cli-tested.txt"),
    )
    .unwrap();
    assert_eq!(rusty_drive::version::CLI_TESTED_VERSION, pinned.trim());
}

#[test]
fn default_state_is_loading() {
    let state = UiState::default();
    assert_eq!(state.screen, Screen::Loading);
    assert!(!state.busy);
    assert!(state.error.is_none());
}

#[test]
fn account_roundtrips_in_ui_state() {
    let state = UiState {
        screen: Screen::Drive,
        account: Some(AccountUi {
            email: "me@proton.me".into(),
            display_name: Some("Me".into()),
            used_space: 100,
            max_space: 200,
            plan: "Proton Unlimited".into(),
            stale: false,
            updated_at: Some(1_700_000_000),
        }),
        ..UiState::default()
    };
    let json = state.to_json();
    assert!(json.contains("\"email\":\"me@proton.me\""), "json: {json}");
    assert!(json.contains("\"used_space\":100"), "json: {json}");
    assert!(
        json.contains("\"plan\":\"Proton Unlimited\""),
        "json: {json}"
    );
    assert!(json.contains("\"stale\":false"), "json: {json}");
    assert!(json.contains("\"updated_at\":1700000000"), "json: {json}");
    let parsed: UiState = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.account, state.account);
}

#[test]
fn missing_account_is_none_after_roundtrip() {
    let state = UiState {
        screen: Screen::Drive,
        ..UiState::default()
    };
    let parsed: UiState = serde_json::from_str(&state.to_json()).unwrap();
    assert_eq!(parsed.account, None);
}

#[test]
fn account_from_core_info_is_fresh() {
    let ui = AccountUi::from(rusty_drive_core::AccountInfo {
        email: "me@proton.me".into(),
        display_name: None,
        used_space: 1,
        max_space: 2,
        plan: "Proton Free".into(),
    });
    assert!(!ui.stale);
    assert_eq!(ui.updated_at, None);
    assert_eq!(ui.email, "me@proton.me");
}

#[test]
fn tray_status_maps_sync_state() {
    let state_with = |status: SyncStatus, phase: Option<SyncPhase>, detail: Option<&str>| UiState {
        sync: Some(SyncState {
            status,
            phase,
            last_result: detail.map(|d| d.into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let settled = |status: SyncStatus, detail: Option<&str>| UiState {
        sync: Some(SyncState {
            status,
            last_result: detail.map(|d| d.into()),
            settled: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    assert_eq!(tray_status(&UiState::default()), Some(TrayStatus::Inactive));
    let busy = UiState {
        busy: true,
        ..Default::default()
    };
    assert_eq!(
        tray_status(&busy),
        Some(TrayStatus::Active),
        "sign-in in progress shows the active icon"
    );
    assert_eq!(
        tray_status(&settled(SyncStatus::Running, Some("Up to date"))),
        Some(TrayStatus::Synchronized)
    );
    assert_eq!(
        tray_status(&state_with(
            SyncStatus::Running,
            None,
            Some("Applied 3 operations")
        )),
        Some(TrayStatus::Synchronizing)
    );
    assert_eq!(
        tray_status(&settled(SyncStatus::Running, Some("Applied 3 operations"))),
        Some(TrayStatus::Synchronized),
        "a verified settled batch shows synchronized even with the applied detail"
    );
    assert_eq!(
        tray_status(&state_with(
            SyncStatus::Syncing,
            Some(SyncPhase::Apply),
            Some("Applying… 2 operations so far")
        )),
        Some(TrayStatus::Synchronizing)
    );
    assert_eq!(
        tray_status(&state_with(
            SyncStatus::Syncing,
            Some(SyncPhase::Scan),
            Some("Scanning…")
        )),
        None,
        "a pure scan leaves the tray untouched"
    );
    assert_eq!(
        tray_status(&state_with(
            SyncStatus::Syncing,
            Some(SyncPhase::Apply),
            Some("Syncing…")
        )),
        Some(TrayStatus::Synchronizing),
        "a local-change pass shows the synchronizing icon immediately"
    );
    assert_eq!(
        tray_status(&state_with(
            SyncStatus::Offline,
            None,
            Some("Offline, will retry automatically")
        )),
        Some(TrayStatus::Offline)
    );
    assert_eq!(
        tray_status(&state_with(
            SyncStatus::Warning,
            None,
            Some("Last remote scan incomplete, retrying")
        )),
        Some(TrayStatus::Warning)
    );
    assert_eq!(
        tray_status(&state_with(SyncStatus::Error, None, Some("boom"))),
        Some(TrayStatus::Error)
    );
    assert_eq!(
        tray_status(&state_with(
            SyncStatus::Paused,
            None,
            Some("Local folder is missing. Recreate it to resume.")
        )),
        Some(TrayStatus::Paused)
    );
    assert_eq!(
        tray_status(&state_with(SyncStatus::Unconfigured, None, None)),
        Some(TrayStatus::Inactive)
    );
}

#[test]
fn paused_and_new_fields_serialize_and_deserialize_defaults() {
    let state = UiState {
        sync: Some(SyncState {
            status: SyncStatus::Paused,
            emptied: true,
            ..Default::default()
        }),
        pair_busy: true,
        ..Default::default()
    };
    let json = state.to_json();
    assert!(json.contains("\"status\":\"paused\""), "json: {json}");
    assert!(json.contains("\"emptied\":true"), "json: {json}");
    assert!(json.contains("\"pair_busy\":true"), "json: {json}");
    // Old JSON without the new fields still parses (serde defaults).
    let old = r#"{"screen":"drive","busy":false,"cli_tested":null,"cli_freshness":null,"error":null,"login_url":null,"cli_version":null,"cli_untested":false,"sync":{"status":"paused","local_root":null,"remote_root":null,"last_result":null,"settled":false,"autostart":false}}"#;
    let parsed: UiState = serde_json::from_str(old).unwrap();
    assert_eq!(parsed.screen, Screen::Drive);
    assert!(!parsed.pair_busy);
    assert!(!parsed.sync.unwrap().emptied);
    assert!(parsed.profile_image.is_none());
    assert_eq!(parsed.profile_image_version, 0);
}

#[test]
fn sync_state_serializes_snake_case_status_and_phase() {
    let state = UiState {
        sync: Some(SyncState {
            status: SyncStatus::Syncing,
            phase: Some(SyncPhase::Scan),
            ..Default::default()
        }),
        ..Default::default()
    };
    let json = state.to_json();
    assert!(json.contains("\"status\":\"syncing\""), "json: {json}");
    assert!(json.contains("\"phase\":\"scan\""), "json: {json}");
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
        local_root: Some("/home/test/Drive".into()),
        remote_root: Some("/my-files/Synced".into()),
        account_cache: None,
        profile_image: None,
    };
    rusty_drive::settings::save(&settings).unwrap();
    let loaded = rusty_drive::settings::load();
    assert_eq!(loaded.cli_path.as_deref(), Some("/usr/bin/proton-drive"));

    // Saving again (atomic rename over existing file) keeps working.
    rusty_drive::settings::save(&Settings::default()).unwrap();
    assert_eq!(rusty_drive::settings::load().cli_path, None);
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

    std::fs::create_dir_all(temp.path().join("rusty-drive")).unwrap();
    std::fs::write(temp.path().join("rusty-drive/config.json"), "{not json").unwrap();
    let loaded = rusty_drive::settings::load();
    assert_eq!(loaded.cli_path, None);
    assert_eq!(loaded.local_root, None);
}
