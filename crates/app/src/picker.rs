//! Native file picker through the freedesktop FileChooser portal: opens
//! the OS file dialog (KDE, GNOME, or the host dialog inside Flatpak)
//! instead of a Qt Quick fallback. Runs on its own thread with its own
//! runtime; the outcome is delivered over a channel and drained by the
//! controller on the Qt thread.

use std::collections::HashMap;
use std::time::Duration;

use crossbeam_channel::Sender;
use futures::StreamExt;
use zbus::zvariant::{Array, Signature, Value};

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
    /// The user's profile image (single image file).
    Image,
}

impl PickKind {
    /// Portal options for this kind: directory flag and dialog title.
    #[doc(hidden)]
    pub fn portal_options(self) -> (bool, &'static str) {
        match self {
            Self::Folder => (true, "Choose sync folder"),
            Self::File => (false, "Choose the CLI binary"),
            Self::Image => (false, "Choose profile image"),
        }
    }

    /// Optional portal option keys this kind sends. The single source
    /// of truth: `portal_open_options` adds them and
    /// `strip_rejected_options` removes them on retry, so a new kind
    /// cannot forget one side of the pair.
    #[doc(hidden)]
    pub fn optional_options(self) -> &'static [&'static str] {
        match self {
            Self::Folder => &["choices"],
            Self::Image => &["filters"],
            Self::File => &[],
        }
    }
}

/// Options map for the portal `OpenFile` call. Folder picks send an empty
/// `choices` list on purpose: the KDE backend routes "directory with no
/// choices" through a QFileDialog whose create-folder action is hidden by
/// design, while its own dialog (which the choices option forces) keeps
/// that action visible. An empty list adds no widgets to the dialog.
/// Image picks send a `filters` list so the dialog offers PNG and JPEG.
#[doc(hidden)]
pub fn portal_open_options(kind: PickKind) -> HashMap<&'static str, Value<'static>> {
    let (directory, _) = kind.portal_options();
    let mut options = HashMap::new();
    options.insert("directory", Value::from(directory));
    options.insert("multiple", Value::from(false));
    options.insert("modal", Value::from(false));
    if kind == PickKind::Folder {
        // An empty choices list keeps the KDE backend on its own dialog
        // (which keeps the create-folder action) instead of the QFileDialog
        // branch that hides it. The signature matches the pre-v4 form the
        // KDE backend still validates against; backends that expect the
        // newer form ignore a mismatching choices option rather than fail.
        let choice =
            Signature::try_from("(ssa(ss)s)").expect("static portal choice signature parses");
        options.insert("choices", Value::Array(Array::new(&choice)));
    }
    if kind == PickKind::Image {
        // FileChooser `filters`: a(sa(us)) -- (label, [(type, pattern)]),
        // type 0 = glob. zvariant derives the signature from these types.
        // Both lowercase and uppercase globs: validation accepts
        // .PNG/.JPG/.JPEG, and some backends match globs case-sensitively.
        let filters: Vec<(String, Vec<(u32, String)>)> = vec![(
            "Images".to_string(),
            vec![
                (0u32, "*.png".to_string()),
                (0u32, "*.jpg".to_string()),
                (0u32, "*.jpeg".to_string()),
                (0u32, "*.PNG".to_string()),
                (0u32, "*.JPG".to_string()),
                (0u32, "*.JPEG".to_string()),
            ],
        )];
        options.insert("filters", Value::from(filters));
    }
    options
}

/// Drop this kind's optional portal options after a backend rejected
/// them with `InvalidArgument`, so the caller can retry the `OpenFile`
/// call without them. Returns true when anything was removed.
#[doc(hidden)]
pub fn strip_rejected_options(
    kind: PickKind,
    options: &mut HashMap<&'static str, Value<'static>>,
) -> bool {
    let mut stripped = false;
    for key in kind.optional_options() {
        if options.remove(*key).is_some() {
            stripped = true;
        }
    }
    stripped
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

    let (_, title) = kind.portal_options();
    let mut options = portal_open_options(kind);
    let handle = match open_file(&chooser, title, &options).await {
        Ok(handle) => handle,
        // Backends disagree about the optional option signatures (folder
        // `choices`, image `filters`), and a rejecting backend fails the
        // whole call, so retry without them: the picker must open even if
        // the create-folder action or the image filters are lost.
        Err(e) if e.to_string().contains("InvalidArgument") => {
            if !strip_rejected_options(kind, &mut options) {
                return Err(format!("cannot open the system picker: {e}"));
            }
            open_file(&chooser, title, &options)
                .await
                .map_err(|e| format!("cannot open the system picker: {e}"))?
        }
        Err(e) => return Err(format!("cannot open the system picker: {e}")),
    };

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

/// One portal `OpenFile` call; returns the request handle path.
async fn open_file(
    chooser: &zbus::Proxy<'_>,
    title: &str,
    options: &HashMap<&'static str, Value<'static>>,
) -> zbus::Result<zbus::zvariant::OwnedObjectPath> {
    let (handle,): (zbus::zvariant::OwnedObjectPath,) =
        chooser.call("OpenFile", &("", title, options)).await?;
    Ok(handle)
}

/// First `file://` URI from the portal's `uris` result array.
#[doc(hidden)]
pub fn first_uri(results: &HashMap<String, zbus::zvariant::OwnedValue>) -> Option<String> {
    let raw = results.get("uris")?;
    let value: zbus::zvariant::Value = raw.clone().into();
    let uris: Vec<String> = value.try_into().ok()?;
    uris.into_iter().next()
}
