//! Best-effort probe for a Secret Service provider (libsecret backend).
//!
//! The CLI stores its session in the OS secret store by default; if no
//! provider is reachable, browser login will fail with a confusing D-Bus
//! error. The app probes first and shows a dedicated help view instead.

use tracing::debug;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringStatus {
    Available,
    Unavailable,
    Unknown(String),
}

/// Well-known name of the freedesktop Secret Service.
const SECRET_SERVICE: &str = "org.freedesktop.secrets";

pub async fn probe_secret_service() -> KeyringStatus {
    // An explicit credential-store override makes the keyring irrelevant
    // (the CLI would use `pass` or a file instead).
    if std::env::var_os("PROTON_DRIVE_CREDENTIALS_STORE").is_some() {
        return KeyringStatus::Available;
    }

    let conn = match zbus::Connection::session().await {
        Ok(conn) => conn,
        Err(e) => {
            debug!(error = %e, "no session bus");
            return KeyringStatus::Unavailable;
        }
    };

    let bus = match zbus::fdo::DBusProxy::new(&conn).await {
        Ok(bus) => bus,
        Err(e) => return KeyringStatus::Unknown(format!("d-bus proxy failed: {e}")),
    };

    match bus.list_names().await {
        Ok(names) if names.iter().any(|n| n.as_str() == SECRET_SERVICE) => KeyringStatus::Available,
        Ok(_) => KeyringStatus::Unavailable,
        Err(e) => KeyringStatus::Unknown(format!("cannot list bus names: {e}")),
    }
}
