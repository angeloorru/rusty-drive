//! Native file picker through the freedesktop FileChooser portal: opens
//! the OS file dialog (KDE, GNOME, or the host dialog inside Flatpak)
//! instead of a Qt Quick fallback. Runs on its own thread with its own
//! runtime; the outcome is delivered over a channel and drained by the
//! controller on the Qt thread.

use std::collections::HashMap;
use std::time::Duration;

use crossbeam_channel::Sender;
use futures::StreamExt;

/// Outcome of one pick: `Ok(Some(path))` picked a path, `Ok(None)` the
/// user cancelled, `Err(message)` the picker could not run.
pub type PickerResult = Result<Option<String>, String>;

/// How long the dialog may stay open (the user may leave it up while
/// deciding; ten minutes is generous but bounded).
const PICK_TIMEOUT: Duration = Duration::from_secs(600);

/// What the picker should ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickKind {
    /// A sync folder (directory mode).
    Folder,
    /// The official CLI binary (single-file mode).
    File,
}

impl PickKind {
    /// Portal options for this kind: directory flag and dialog title.
    #[doc(hidden)]
    pub fn portal_options(self) -> (bool, &'static str) {
        match self {
            Self::Folder => (true, "Choose sync folder"),
            Self::File => (false, "Choose the CLI binary"),
        }
    }
}

/// Open the OS picker for `kind` on a background thread and send the
/// outcome.
pub fn spawn(tx: Sender<PickerResult>, kind: PickKind) {
    std::thread::Builder::new()
        .name("rd-picker".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("picker runtime");
            let result = rt.block_on(pick(kind));
            let _ = tx.send(result);
        })
        .expect("picker thread");
}

async fn pick(kind: PickKind) -> PickerResult {
    match tokio::time::timeout(PICK_TIMEOUT, portal_pick(kind)).await {
        Ok(result) => result,
        Err(_) => Err("the picker timed out".into()),
    }
}

async fn portal_pick(kind: PickKind) -> PickerResult {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| format!("cannot reach the desktop session: {e}"))?;
    let chooser = zbus::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.FileChooser",
    )
    .await
    .map_err(|e| format!("cannot open the system picker: {e}"))?;

    let (directory, title) = kind.portal_options();
    let mut options = HashMap::<&str, zbus::zvariant::Value>::new();
    options.insert("directory", directory.into());
    options.insert("multiple", false.into());
    options.insert("modal", false.into());
    let (handle,): (zbus::zvariant::OwnedObjectPath,) = chooser
        .call("OpenFile", &("", title, options))
        .await
        .map_err(|e| format!("cannot open the system picker: {e}"))?;

    let request = zbus::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        handle,
        "org.freedesktop.portal.Request",
    )
    .await
    .map_err(|e| format!("cannot open the system picker: {e}"))?;

    let mut signals = request
        .receive_all_signals()
        .await
        .map_err(|e| format!("cannot open the system picker: {e}"))?;
    while let Some(msg) = signals.next().await {
        if msg.header().member().map(|m| m.as_str()) != Some("Response") {
            continue;
        }
        let Ok((code, results)) = msg
            .body()
            .deserialize::<(u32, HashMap<String, zbus::zvariant::OwnedValue>)>()
        else {
            continue;
        };
        return match code {
            // 0 = picked, 1 = cancelled, anything else = portal error.
            0 => Ok(Some(
                first_uri(&results)
                    .and_then(|uri| crate::url::file_url_to_path(&uri))
                    .ok_or_else(|| "the picker returned no usable path".to_string())?
                    .display()
                    .to_string(),
            )),
            1 => Ok(None),
            other => Err(format!("the picker failed ({other})")),
        };
    }
    Err("the picker closed unexpectedly".into())
}

/// First `file://` URI from the portal's `uris` result array.
#[doc(hidden)]
pub fn first_uri(results: &HashMap<String, zbus::zvariant::OwnedValue>) -> Option<String> {
    let raw = results.get("uris")?;
    let value: zbus::zvariant::Value = raw.clone().into();
    let uris: Vec<String> = value.try_into().ok()?;
    uris.into_iter().next()
}
