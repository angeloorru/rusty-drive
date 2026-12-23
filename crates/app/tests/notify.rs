//! Error notification: detached thread, silently ignored when no session
//! bus or notification daemon is reachable.

use std::path::Path;
use std::sync::Mutex;

use rusty_drive::tray::notify;

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn notify_without_session_bus_is_silently_ignored() {
    let _lock = ENV_LOCK.lock().unwrap();
    let saved = std::env::var_os("DBUS_SESSION_BUS_ADDRESS");
    // SAFETY: serialized by ENV_LOCK in this test binary.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent") };
    // The send runs on a detached thread: give it a moment and verify
    // nothing panicked or blocked the caller.
    notify::notify_error("boom");
    std::thread::sleep(std::time::Duration::from_millis(100));
    match saved {
        Some(v) => unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", v) },
        None => unsafe { std::env::remove_var("DBUS_SESSION_BUS_ADDRESS") },
    }
    let _ = Path::new("");
}
