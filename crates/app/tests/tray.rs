use ksni::{MenuItem, Tray as _};

use rusty_drive::tray::*;
use rusty_drive::uistate::{SyncState, UiState};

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
    // The event channel is process-global: keep all pushes and the
    // drain in one test to avoid cross-test interference.
    let mut tray = state();
    for item in tray.menu() {
        if let MenuItem::Standard(s) = item {
            (s.activate)(&mut tray);
        }
    }
    tray.activate(0, 0);
    let mut events = drain_events();
    // The channel may hold leftover events from other tests in the
    // same process; keep only the tail we produced.
    let expected = vec![
        TrayEvent::ShowWindow,
        TrayEvent::OpenFolder,
        TrayEvent::SyncNow,
        TrayEvent::Quit,
        TrayEvent::Activated,
    ];
    let tail = events.split_off(events.len().saturating_sub(expected.len()));
    assert_eq!(tail, expected);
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

#[test]
fn tooltip_includes_pair_and_last_result() {
    let state = ui(Some(sync_state(
        rusty_drive::uistate::SyncStatus::Running,
        Some("Applied 2 operations"),
    )));
    assert_eq!(
        tooltip(&state),
        "Rusty Drive\n/home/test/Drive ⇄ /my-files\nApplied 2 operations"
    );
}

#[test]
fn tooltip_without_detail_keeps_pair_only() {
    let state = ui(Some(sync_state(
        rusty_drive::uistate::SyncStatus::Running,
        None,
    )));
    assert_eq!(tooltip(&state), "Rusty Drive\n/home/test/Drive ⇄ /my-files");
}

#[test]
fn tooltip_without_sync_says_not_signed_in() {
    assert_eq!(tooltip(&ui(None)), "Rusty Drive\nNot signed in");
}

#[test]
fn tooltip_splits_into_title_and_description() {
    let mut tray = state();
    tray.tooltip = tooltip(&ui(Some(sync_state(
        rusty_drive::uistate::SyncStatus::Running,
        Some("Up to date"),
    ))));
    let tip = tray.tool_tip();
    assert_eq!(tip.title, "Rusty Drive");
    assert!(tip.description.starts_with("/home/test/Drive ⇄ /my-files"));
}

#[test]
fn drain_events_without_service_returns_empty() {
    // Nothing has registered a channel yet: draining must be a no-op.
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
        handle.update(
            Some(rusty_drive::uistate::TrayStatus::Synchronized),
            "up to date".into(),
            false,
        );
        handle.notify_error("test error");
    }
    drop(handle);
}
