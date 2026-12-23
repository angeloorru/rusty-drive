//! Single-instance lock tests: a held lock is distinguished from an I/O
//! error, and the fallback directory is only used when the primary one is
//! unusable.

use rusty_drive::instance::{InstanceLock, take_instance_lock_in, try_lock};

#[test]
fn held_lock_is_distinguished_from_acquired() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("rusty-drive.lock");
    let first = try_lock(&path).unwrap().expect("first lock acquired");
    // A second open file description in the same process conflicts with
    // the exclusive lock.
    assert!(try_lock(&path).unwrap().is_none(), "lock is held");
    drop(first);
    assert!(try_lock(&path).unwrap().is_some(), "lock released");
}

#[test]
fn io_error_is_reported_separately() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing-dir").join("rusty-drive.lock");
    assert!(try_lock(&missing).is_err(), "I/O error, not Held");
}

#[test]
fn take_instance_lock_in_returns_locked_and_held() {
    let dir = tempfile::tempdir().unwrap();
    let fallback = tempfile::tempdir().unwrap();
    let lock = take_instance_lock_in(dir.path(), fallback.path());
    assert!(matches!(lock, InstanceLock::Locked(_)));
    let InstanceLock::Locked(file) = lock else {
        unreachable!();
    };
    assert!(matches!(
        take_instance_lock_in(dir.path(), fallback.path()),
        InstanceLock::Held
    ));
    drop(file);
    assert!(matches!(
        take_instance_lock_in(dir.path(), fallback.path()),
        InstanceLock::Locked(_)
    ));
}

#[test]
fn unusable_primary_dir_falls_back_to_temp() {
    let temp = tempfile::tempdir().unwrap();
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"not a dir").unwrap();
    let fallback = temp.path().join("fallback");
    std::fs::create_dir_all(&fallback).unwrap();
    let lock = take_instance_lock_in(&blocker, &fallback);
    assert!(
        matches!(lock, InstanceLock::Locked(_)),
        "fallback lock acquired: {lock:?}"
    );
    assert!(fallback.join("rusty-drive.lock").exists());

    // Both unusable: IoError instead of blocking startup.
    let fallback_blocker = temp.path().join("fallback-blocker");
    std::fs::write(&fallback_blocker, b"not a dir").unwrap();
    assert!(matches!(
        take_instance_lock_in(&blocker, &fallback_blocker),
        InstanceLock::IoError(_)
    ));
}

#[test]
fn unusable_primary_with_held_fallback_reports_held() {
    let temp = tempfile::tempdir().unwrap();
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"not a dir").unwrap();
    let fallback = temp.path().join("fallback");
    std::fs::create_dir_all(&fallback).unwrap();
    // Hold the fallback lock first, then make the primary unusable.
    let held = take_instance_lock_in(&fallback, &fallback);
    assert!(matches!(held, InstanceLock::Locked(_)));
    assert!(matches!(
        take_instance_lock_in(&blocker, &fallback),
        InstanceLock::Held
    ));
}

#[test]
fn unusable_primary_with_same_fallback_reports_io_error() {
    let temp = tempfile::tempdir().unwrap();
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"not a dir").unwrap();
    assert!(matches!(
        take_instance_lock_in(&blocker, &blocker),
        InstanceLock::IoError(_)
    ));
}

#[test]
fn take_instance_lock_uses_xdg_runtime_dir() {
    // Serialize: only this test in the binary touches XDG_RUNTIME_DIR.
    let temp = tempfile::tempdir().unwrap();
    let saved = std::env::var_os("XDG_RUNTIME_DIR");
    // SAFETY: no other test in this binary mutates the environment.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", temp.path()) };
    let lock = rusty_drive::instance::take_instance_lock();
    let is_locked = matches!(lock, rusty_drive::instance::InstanceLock::Locked(_));
    match saved {
        Some(v) => unsafe { std::env::set_var("XDG_RUNTIME_DIR", v) },
        None => unsafe { std::env::remove_var("XDG_RUNTIME_DIR") },
    }
    assert!(is_locked, "runtime dir lock acquired: {lock:?}");
}
