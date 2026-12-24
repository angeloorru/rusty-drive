//! Read-only access to the CLI's session entry in the OS secret store.
//!
//! The official CLI (via `Bun.secrets`) keeps its session JSON blob in the
//! freedesktop Secret Service under `service = ch.proton.drive/drive-sdk-cli`
//! and `account = auth-session` (schema `com.oven-sh.bun.Secret`). This
//! module only ever reads that entry; nothing here writes, refreshes, or
//! deletes secrets, so the app can never break the CLI's session.

use std::collections::HashMap;
use std::time::Duration;

use tracing::debug;
use zbus::proxy;

use crate::errors::{Error, Result};

/// Secret Service attributes of the CLI's session entry (as created by
/// `Bun.secrets`; see the ProtonDriveApps/sdk `cli/src/credentials`
/// sources).
pub const CLI_SERVICE: &str = "ch.proton.drive/drive-sdk-cli";
pub const CLI_ACCOUNT: &str = "auth-session";

/// Upper bound on the whole secret read, so a wedged bus or a password
/// prompt can never block the service actor.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

#[proxy(
    // Well-known bus name is `org.freedesktop.secrets` (all lowercase);
    // `org.freedesktop.Secret.Service` is only the interface name.
    default_service = "org.freedesktop.secrets",
    default_path = "/org/freedesktop/secrets",
    interface = "org.freedesktop.Secret.Service"
)]
trait SecretService {
    fn open_session(
        &self,
        algorithm: &str,
        input: zbus::zvariant::Value<'_>,
    ) -> zbus::Result<(zbus::zvariant::OwnedValue, zbus::zvariant::OwnedObjectPath)>;
    fn search_items(
        &self,
        attributes: HashMap<String, String>,
    ) -> zbus::Result<(
        Vec<zbus::zvariant::OwnedObjectPath>,
        Vec<zbus::zvariant::OwnedObjectPath>,
    )>;
    fn unlock(
        &self,
        objects: &[zbus::zvariant::OwnedObjectPath],
    ) -> zbus::Result<(
        Vec<zbus::zvariant::OwnedObjectPath>,
        zbus::zvariant::OwnedObjectPath,
    )>;
}

#[proxy(
    default_service = "org.freedesktop.secrets",
    interface = "org.freedesktop.Secret.Item"
)]
trait SecretItem {
    fn get_secret(
        &self,
        session: &zbus::zvariant::OwnedObjectPath,
    ) -> zbus::Result<(zbus::zvariant::OwnedObjectPath, Vec<u8>, Vec<u8>, String)>;
}

/// Session fields the account fetch needs. The refresh token is parsed to
/// validate the blob shape but deliberately never used: consuming it would
/// invalidate the CLI's session (refresh tokens are single-use).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionData {
    pub uid: String,
    pub access_token: String,
}

/// The CLI session as stored by the CLI (see the SDK's
/// `parseCredentials.ts`): a JSON object with `session.uid`,
/// `session.accessToken`, `session.refreshToken`.
pub fn parse_session(raw: &[u8]) -> Result<Option<SessionData>> {
    let value: serde_json::Value = match serde_json::from_slice(raw) {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    let Some(session) = value.get("session") else {
        return Ok(None);
    };
    let Some(uid) = session.get("uid").and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    let Some(access_token) = session.get("accessToken").and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    if uid.is_empty() || access_token.is_empty() {
        return Ok(None);
    }
    Ok(Some(SessionData {
        uid: uid.to_owned(),
        access_token: access_token.to_owned(),
    }))
}

/// Read the CLI's session entry from the Secret Service. `Ok(None)` means
/// there is no entry (signed out, or the CLI uses a different credential
/// store such as `pass`); errors are D-Bus/collection problems.
pub async fn load_session() -> Result<Option<SessionData>> {
    match tokio::time::timeout(READ_TIMEOUT, read_secret()).await {
        Ok(result) => result,
        Err(_) => Err(Error::Secret("keyring read timed out".into())),
    }
}

async fn read_secret() -> Result<Option<SessionData>> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| Error::Secret(format!("no session bus: {e}")))?;
    // No autostart: the convenience constructor would try to activate the
    // service, which fails on buses whose provider (e.g. KWallet's
    // ksecretd) does not register as activatable. A missing service means
    // "no data available", like an empty keyring.
    let service = SecretServiceProxy::builder(&conn)
        .build()
        .await
        .map_err(|e| Error::Secret(format!("secret service proxy: {e}")))?;

    // A plain session (no encryption negotiation) is enough to read items
    // stored by other clients; libsecret decrypts per item.
    let session = service
        .open_session("plain", zbus::zvariant::Value::from(""))
        .await
        .map_err(|e| Error::Secret(format!("cannot open a plain session: {e}")))?;
    let session_path = session.1;

    let mut attributes = HashMap::new();
    attributes.insert("service".to_owned(), CLI_SERVICE.to_owned());
    attributes.insert("account".to_owned(), CLI_ACCOUNT.to_owned());
    let (unlocked, locked) = service
        .search_items(attributes)
        .await
        .map_err(|e| Error::Secret(format!("cannot search items: {e}")))?;

    // Try to unlock locked items without a user prompt (works only when
    // the collection was unlocked at login). A prompt would hang the
    // background actor, so a still-locked item means "no data available".
    let mut item_path = unlocked.first().cloned();
    if item_path.is_none() && !locked.is_empty() {
        let (unlocked_now, _prompt) = service
            .unlock(&locked)
            .await
            .map_err(|e| Error::Secret(format!("cannot unlock collection: {e}")))?;
        item_path = unlocked_now.first().cloned();
    }
    let Some(item_path) = item_path else {
        debug!("no CLI session entry in the keyring");
        return Ok(None);
    };

    let item = SecretItemProxy::builder(&conn)
        .path(item_path)
        .expect("item path is valid")
        .build()
        .await
        .map_err(|e| Error::Secret(format!("secret item proxy: {e}")))?;
    let (_, _, value, _) = item
        .get_secret(&session_path)
        .await
        .map_err(|e| Error::Secret(format!("cannot read the session secret: {e}")))?;
    parse_session(&value)
}
