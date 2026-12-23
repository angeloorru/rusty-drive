//! xdg-open spawn paths. No real handler ever runs: a fake `xdg-open`
//! script stands in for the desktop handler, so no window or browser pops
//! up during tests.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;

use rusty_drive::opener;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn write_fake_handler(dir: &Path, exit_code: i32) {
    let path = dir.join("xdg-open");
    std::fs::write(&path, format!("#!/bin/sh\nexit {exit_code}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn missing_handler_logs_spawn_failure() {
    let _lock = ENV_LOCK.lock().unwrap();
    let saved = std::env::var_os("PATH");
    // An empty PATH makes xdg-open unresolvable: the spawn fails and the
    // failure is logged instead of panicking.
    // SAFETY: serialized by ENV_LOCK in this test binary.
    unsafe { std::env::set_var("PATH", "") };
    opener::open_target(std::ffi::OsStr::new("file:///tmp/nope"));
    match saved {
        Some(v) => unsafe { std::env::set_var("PATH", v) },
        None => unsafe { std::env::remove_var("PATH") },
    }
}

#[test]
fn spawn_succeeds_and_reaper_handles_both_exit_kinds() {
    let _lock = ENV_LOCK.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("a.txt");
    std::fs::write(&file, b"x").unwrap();
    let saved = std::env::var_os("PATH");
    // SAFETY: serialized by ENV_LOCK in this test binary.
    unsafe { std::env::set_var("PATH", temp.path()) };

    // A failing handler: the reaper logs the non-success exit.
    write_fake_handler(temp.path(), 3);
    opener::open_path(&file);
    std::thread::sleep(std::time::Duration::from_millis(200));

    // A succeeding handler: the reaper stays silent.
    write_fake_handler(temp.path(), 0);
    opener::open_path(&file);
    std::thread::sleep(std::time::Duration::from_millis(200));

    match saved {
        Some(v) => unsafe { std::env::set_var("PATH", v) },
        None => unsafe { std::env::remove_var("PATH") },
    }
}
