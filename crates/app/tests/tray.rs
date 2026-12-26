use ksni::{MenuItem, Tray as _};

use rusty_drive::tray::*;
use rusty_drive::uistate::{SyncState, UiState};

/// The tray event channel is process-global: serialize every test that
/// pushes or drains it so events never bleed across tests.
static EVENT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn state() -> TrayState {
    TrayState::default()
}

#[test]
fn menu_labels_match_previous_cpp_menu() {
    let menu = state().menu();
    let labels: Vec<String> = menu
        .iter()
        .map(|item| match item {
            MenuItem::Standard(s) => s.label.clone(),
            MenuItem::Separator => "<separator>".into(),
            _ => panic!("unexpected menu item"),
        })
        .collect();
    assert_eq!(
        labels,
        vec![
            "Show window",
            "Open synced folder",
            "Sync now",
            "<separator>",
            "Quit"
        ]
    );
}

#[test]
fn menu_and_activate_push_expected_events() {
    let _lock = EVENT_LOCK.lock().unwrap();
    drain_events(); // clean slate
    let mut tray = state();
    for item in tray.menu() {
        if let MenuItem::Standard(s) = item {
            (s.activate)(&mut tray);
        }
    }
    tray.activate(0, 0);
    let events = drain_events();
    assert_eq!(
        events,
        vec![
            TrayEvent::ShowWindow,
            TrayEvent::OpenFolder,
            TrayEvent::SyncNow,
            TrayEvent::Quit,
            TrayEvent::Activated,
        ]
    );
}

#[test]
fn menu_hides_pause_without_a_sync_pair() {
    // Default state: no pair configured, so no pause/resume entry; the
    // rest of the menu is unchanged.
    let menu = state().menu();
    let labels: Vec<String> = menu
        .iter()
        .map(|item| match item {
            MenuItem::Standard(s) => s.label.clone(),
            MenuItem::Separator => "<separator>".into(),
            _ => panic!("unexpected menu item"),
        })
        .collect();
    assert!(!labels.contains(&"Pause sync".to_owned()));
    assert!(!labels.contains(&"Resume sync".to_owned()));
}

#[test]
fn menu_shows_pause_when_active_and_resume_when_paused() {
    let mut tray = state();
    tray.sync_active = true;
    assert!(
        menu_items(&tray)
            .iter()
            .any(|(label, enabled)| label == "Pause sync" && *enabled)
    );
    tray.paused = true;
    let items = menu_items(&tray);
    assert!(
        items
            .iter()
            .any(|(label, enabled)| label == "Resume sync" && *enabled)
    );
    assert!(!items.iter().any(|(label, _)| label == "Pause sync"));
    // "Sync now" is grayed out while paused.
    assert!(
        items
            .iter()
            .any(|(label, enabled)| label == "Sync now" && !enabled)
    );
}

/// (label, enabled) pairs for the current menu.
fn menu_items(tray: &TrayState) -> Vec<(String, bool)> {
    tray.menu()
        .iter()
        .map(|item| match item {
            MenuItem::Standard(s) => (s.label.clone(), s.enabled),
            MenuItem::Separator => ("<separator>".into(), true),
            _ => panic!("unexpected menu item"),
        })
        .collect()
}

#[test]
fn pause_and_resume_menu_items_push_events() {
    let _lock = EVENT_LOCK.lock().unwrap();
    drain_events(); // clean slate
    let mut tray = state();
    tray.sync_active = true;
    let pause_item = tray
        .menu()
        .into_iter()
        .find_map(|item| match item {
            MenuItem::Standard(s) if s.label == "Pause sync" => Some(s),
            _ => None,
        })
        .expect("pause item present");
    (pause_item.activate)(&mut tray);
    tray.paused = true;
    let resume_item = tray
        .menu()
        .into_iter()
        .find_map(|item| match item {
            MenuItem::Standard(s) if s.label == "Resume sync" => Some(s),
            _ => None,
        })
        .expect("resume item present");
    (resume_item.activate)(&mut tray);
    let events = drain_events();
    assert_eq!(events, vec![TrayEvent::Pause, TrayEvent::Resume]);
}

fn sync_state(status: rusty_drive::uistate::SyncStatus, detail: Option<&str>) -> SyncState {
    SyncState {
        status,
        last_result: detail.map(|d| d.into()),
        local_root: Some("/home/test/Drive".into()),
        remote_root: Some("/my-files".into()),
        ..Default::default()
    }
}

fn ui(sync: Option<SyncState>) -> UiState {
    UiState {
        sync,
        ..Default::default()
    }
}

/// The tooltip's first line, built from the same compile-time constant
/// the production code embeds, so a version bump in Cargo.toml never
/// breaks these tests.
fn tooltip_title() -> String {
    format!("Rusty Drive {}", env!("CARGO_PKG_VERSION"))
}

#[test]
fn tooltip_shows_version_and_last_result() {
    let state = ui(Some(sync_state(
        rusty_drive::uistate::SyncStatus::Running,
        Some("Applied 2 operations"),
    )));
    assert_eq!(
        tooltip(&state),
        format!("{}\nApplied 2 operations", tooltip_title())
    );
}

#[test]
fn tooltip_without_detail_falls_back_to_syncing() {
    let state = ui(Some(sync_state(
        rusty_drive::uistate::SyncStatus::Running,
        None,
    )));
    assert_eq!(tooltip(&state), format!("{}\nSyncing", tooltip_title()));
}

#[test]
fn tooltip_without_sync_says_not_signed_in() {
    assert_eq!(
        tooltip(&ui(None)),
        format!("{}\nNot signed in", tooltip_title())
    );
}

#[test]
fn tooltip_splits_into_title_and_description() {
    let mut tray = state();
    tray.tooltip = tooltip(&ui(Some(sync_state(
        rusty_drive::uistate::SyncStatus::Running,
        Some("Up to date"),
    ))));
    let tip = tray.tool_tip();
    assert_eq!(tip.title, tooltip_title());
    assert_eq!(tip.description, "Up to date");
}

#[test]
fn drain_events_without_service_returns_empty() {
    // Nothing has registered a channel yet: draining must be a no-op.
    let _lock = EVENT_LOCK.lock().unwrap();
    drain_events();
    let events = drain_events();
    assert!(events.is_empty());
}

#[test]
fn spawn_and_update_best_effort() {
    // The outcome depends on the environment (session bus + SNI watcher):
    // either the service starts and accepts updates, or it reports
    // unavailable. Both paths must terminate promptly.
    let handle = spawn();
    if handle.available {
        handle.update(TrayUpdate {
            status: Some(rusty_drive::uistate::TrayStatus::Synchronized),
            tooltip: "up to date".into(),
            dark: false,
            paused: false,
            sync_active: true,
        });
        handle.notify_error("test error");
    }
    drop(handle);
}
