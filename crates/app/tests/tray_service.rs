//! Opener tests via a fake `xdg-open` on PATH, plus the tray service
//! smoke paths (spawn/update/notification), which need no display.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use rusty_drive::uistate::TrayStatus;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn open_path_uses_xdg_open() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let marker = temp.path().join("opened.txt");
    let target = temp.path().join("target.txt");
    std::fs::write(&target, b"x").unwrap();

    let fake = temp.path().join("xdg-open");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\nprintf '%s' \"$1\" > '{}'\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

    let old = std::env::var_os("PATH");
    let mut paths = vec![temp.path().to_path_buf()];
    if let Some(old) = &old {
        paths.extend(std::env::split_paths(old));
    }
    // SAFETY: serialized by ENV_LOCK.
    unsafe {
        std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
    }
    rusty_drive::opener::open_path(&target);
    match old {
        Some(v) => unsafe { std::env::set_var("PATH", v) },
        None => unsafe { std::env::remove_var("PATH") },
    }

    // The spawned handler is asynchronous: wait for its marker while the
    // temp dir is still alive.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut opened = String::new();
    while std::time::Instant::now() < deadline {
        opened = std::fs::read_to_string(&marker).unwrap_or_default();
        if !opened.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(opened.ends_with("target.txt"), "opened: {opened:?}");
}

#[test]
fn tray_service_spawns_and_accepts_updates() {
    let handle = rusty_drive::tray::spawn();
    // Updates are no-ops whether or not the service came up; they must
    // never panic, with and without a status change.
    handle.update(rusty_drive::tray::TrayUpdate {
        status: Some(TrayStatus::Active),
        tooltip: "Rusty Drive".into(),
        dark: false,
        paused: false,
        sync_active: true,
    });
    handle.update(rusty_drive::tray::TrayUpdate {
        status: None,
        tooltip: "Proton Drive\ntest".into(),
        dark: true,
        paused: false,
        sync_active: false,
    });
    handle.update(rusty_drive::tray::TrayUpdate {
        status: Some(TrayStatus::Offline),
        tooltip: "Rusty Drive".into(),
        dark: true,
        paused: false,
        sync_active: true,
    });
    handle.notify_error("boom");
    // read_dark must return promptly either way.
    let _ = rusty_drive::tray::portal::read_dark();
}

#[test]
fn notify_error_is_non_blocking_without_bus() {
    let _lock = ENV_LOCK.lock().unwrap();
    let old = std::env::var_os("DBUS_SESSION_BUS_ADDRESS");
    // SAFETY: serialized by ENV_LOCK.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") };
    let start = std::time::Instant::now();
    rusty_drive::tray::notify::notify_error("detail");
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "notify must not block: {elapsed:?}"
    );
    match old {
        Some(v) => unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", v) },
        None => unsafe { std::env::remove_var("DBUS_SESSION_BUS_ADDRESS") },
    }
    let _ = Path::new("");
}

#[test]
fn watch_dark_without_bus_stores_initial_read_and_exits() {
    let _lock = ENV_LOCK.lock().unwrap();
    let old = std::env::var_os("DBUS_SESSION_BUS_ADDRESS");
    // SAFETY: serialized by ENV_LOCK.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") };
    // Start from the opposite of the fallback read so the watcher's
    // initial store is observable, then wait for the thread to run.
    let cell = Arc::new(AtomicBool::new(!rusty_drive::tray::portal::read_dark()));
    rusty_drive::tray::portal::watch_dark(cell.clone());
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        cell.load(Ordering::Relaxed),
        rusty_drive::tray::portal::read_dark()
    );
    match old {
        Some(v) => unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", v) },
        None => unsafe { std::env::remove_var("DBUS_SESSION_BUS_ADDRESS") },
    }
}

#[test]
fn tray_spawn_without_bus_yields_noop_handle() {
    let _lock = ENV_LOCK.lock().unwrap();
    let old = std::env::var_os("DBUS_SESSION_BUS_ADDRESS");
    // SAFETY: serialized by ENV_LOCK.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") };
    let handle = rusty_drive::tray::spawn();
    // The service failed to start: the handle reports unavailable and
    // updates are silent no-ops.
    assert!(!handle.available);
    handle.update(rusty_drive::tray::TrayUpdate {
        status: Some(TrayStatus::Active),
        tooltip: "Rusty Drive".into(),
        dark: false,
        paused: false,
        sync_active: true,
    });
    handle.notify_error("detail");
    match old {
        Some(v) => unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", v) },
        None => unsafe { std::env::remove_var("DBUS_SESSION_BUS_ADDRESS") },
    }
}
