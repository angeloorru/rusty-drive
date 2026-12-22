//! Sync error notifications over org.freedesktop.Notifications,
//! replicating the parameters the old QSystemTrayIcon::showMessage call
//! produced: summary "Proton Drive sync error", Information icon,
//! 4000 ms timeout.

use std::collections::HashMap;

use zbus::zvariant::Value;

/// Show a "Proton Drive sync error" notification with `detail` as the
/// body. Runs on a detached thread (error transitions are rare); a
/// missing bus or notification daemon is silently ignored.
pub fn notify_error(detail: &str) {
    let body = detail.to_owned();
    let _ = std::thread::Builder::new()
        .name("pdw-notify".into())
        .spawn(move || send(&body));
}

fn send(body: &str) {
    use zbus::blocking::{Connection, Proxy};

    let Ok(conn) = Connection::session() else {
        return;
    };
    let Ok(proxy) = Proxy::new(
        &conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    ) else {
        return;
    };
    let hints: HashMap<&str, Value> = HashMap::from([("urgency", Value::U8(1))]);
    let result: Result<u32, _> = proxy.call(
        "Notify",
        &(
            "proton-drive-gui",
            0u32,
            "dialog-information",
            "Proton Drive sync error",
            body,
            Vec::<&str>::new(),
            hints,
            4000i32,
        ),
    );
    if let Err(e) = result {
        tracing::debug!(error = %e, "tray: error notification failed");
    }
}
