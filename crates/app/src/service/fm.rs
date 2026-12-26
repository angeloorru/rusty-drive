//! DBus status service for file manager overlay emblems (Dolphin, and
//! later other file managers): exposes the sync state of local paths so
//! an out-of-process plugin can badge files and folders at the
//! bottom-right of their icon.
//!
//! Phase 1: the engine reports one global sync state, so every path
//! under the sync root currently shares it. The interface already
//! answers per path, so finer per-path states can be added later
//! without changing the contract.
//!
//! State mapping (global app status to overlay state):
//!
//! | App status            | Overlay     |
//! |-----------------------|-------------|
//! | Running, settled      | synced      |
//! | Running, not settled  | syncing     |
//! | Syncing (pass)        | syncing     |
//! | Offline               | syncing     |
//! | Error / Warning       | not-synced  |
//! | Paused                | synced      |
//! | Unconfigured, signed out | no overlays |

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::mpsc::UnboundedReceiver;
use tracing::{debug, warn};
use zbus::interface;
use zbus::object_server::SignalEmitter;

use crate::uistate::{SyncState, SyncStatus, UiState};

/// DBus well-known name of the app (matches the desktop file id); the
/// file manager plugin watches it to know when the app is running.
pub const FM_SERVICE_NAME: &str = "io.github.angeloorru.rusty-drive";
/// Object path of the status service.
pub const FM_OBJECT_PATH: &str = "/FmStatus";
/// Interface name of the status service.
pub const FM_INTERFACE: &str = "io.github.angeloorru.rustydrive.FmStatus";

/// Wire strings for the three file-manager emblem states.
pub const STATE_SYNCED: &str = "synced";
pub const STATE_SYNCING: &str = "syncing";
pub const STATE_NOT_SYNCED: &str = "not-synced";

/// Overlay state of a path, as far as the engine can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FmState {
    Synced,
    Syncing,
    NotSynced,
}

impl FmState {
    /// DBus wire string for this state.
    pub fn as_str(self) -> &'static str {
        match self {
            FmState::Synced => STATE_SYNCED,
            FmState::Syncing => STATE_SYNCING,
            FmState::NotSynced => STATE_NOT_SYNCED,
        }
    }

    /// Derive the overlay state from a sync snapshot. None means "no
    /// overlays": nothing configured or signed out.
    fn derive(sync: Option<&SyncState>) -> Option<FmState> {
        let sync = sync?;
        sync.local_root.as_ref()?;
        match sync.status {
            SyncStatus::Unconfigured => None,
            SyncStatus::Running => Some(if sync.settled {
                FmState::Synced
            } else {
                FmState::Syncing
            }),
            SyncStatus::Syncing => Some(FmState::Syncing),
            // Nothing is known to be broken; badges stay neutral while
            // paused instead of claiming a stuck sync.
            SyncStatus::Paused => Some(FmState::Synced),
            // Offline reads as "waiting to finish" rather than "wrong
            // on disk".
            SyncStatus::Offline => Some(FmState::Syncing),
            SyncStatus::Error | SyncStatus::Warning => Some(FmState::NotSynced),
        }
    }
}

/// Snapshot of the UI state the FM service mirrors. Published state
/// events carry this from the service actor to the FM task.
#[derive(Debug, Clone, Default)]
pub struct FmSnapshot {
    pub sync: Option<SyncState>,
}

impl FmSnapshot {
    pub fn from_ui(ui: &UiState) -> Self {
        Self {
            sync: ui.sync.clone(),
        }
    }
}

/// Bus-independent model of what the status service reports: the sync
/// roots and the shared overlay state. The zbus glue reads it on every
/// method call and diffs snapshots to emit `StatusChanged`.
#[derive(Debug, Default)]
pub struct FmModel {
    roots: Vec<String>,
    state: Option<FmState>,
}

impl FmModel {
    /// Apply a published snapshot; returns (path, state) pairs the
    /// plugin should refresh. An empty state string means "no overlay".
    pub fn apply(&mut self, snap: &FmSnapshot) -> Vec<(String, String)> {
        let new_roots = snap
            .sync
            .as_ref()
            .and_then(|s| s.local_root.as_deref())
            .map(|r| vec![r.to_owned()])
            .unwrap_or_default();
        let new_state = FmState::derive(snap.sync.as_ref());
        let roots_changed = new_roots != self.roots;
        let state_changed = new_state != self.state;
        if !roots_changed && !state_changed {
            return Vec::new();
        }
        let state_str = new_state.map(FmState::as_str).unwrap_or("");
        let mut changes = Vec::new();
        // Roots that went away lose their overlay.
        for old in &self.roots {
            if !new_roots.contains(old) {
                changes.push((old.clone(), String::new()));
            }
        }
        // New roots need their initial state; existing roots only when
        // the state itself changed.
        for root in &new_roots {
            if state_changed || !self.roots.contains(root) {
                changes.push((root.clone(), state_str.to_owned()));
            }
        }
        self.roots = new_roots;
        self.state = new_state;
        changes
    }

    /// Absolute paths of the sync roots.
    pub fn sync_roots(&self) -> Vec<String> {
        self.roots.clone()
    }

    /// Overlay state for an absolute local path; None when the path is
    /// outside every sync root (no overlay) or nothing is configured.
    pub fn status_for(&self, path: &str) -> Option<&'static str> {
        let state = self.state?;
        self.roots
            .iter()
            .any(|root| under_root(root, path))
            .then(|| state.as_str())
    }
}

/// True when `path` is `root` or inside it (component-aware, so
/// `/a/drive2` is not inside `/a/drive`).
fn under_root(root: &str, path: &str) -> bool {
    let p = Path::new(path);
    let r = Path::new(root);
    p == r || p.starts_with(r)
}

/// The served interface. Shared with the run task through an
/// `Arc<Mutex<FmModel>>` so method calls see the latest snapshot.
pub struct FmStatusIface {
    #[doc(hidden)]
    pub model: Arc<Mutex<FmModel>>,
}

#[interface(name = "io.github.angeloorru.rustydrive.FmStatus")]
impl FmStatusIface {
    /// Absolute paths of the current sync roots.
    pub async fn sync_roots(&self) -> Vec<String> {
        lock(&self.model).sync_roots()
    }

    /// State string per requested absolute path. Paths outside every
    /// sync root are omitted (the plugin then shows no overlay).
    pub async fn status_for_paths(&self, paths: Vec<String>) -> HashMap<String, String> {
        let model = lock(&self.model);
        paths
            .into_iter()
            .filter_map(|p| model.status_for(&p).map(|s| (p, s.to_owned())))
            .collect()
    }

    #[zbus(signal)]
    async fn status_changed(
        emitter: &SignalEmitter<'_>,
        path: &str,
        state: &str,
    ) -> zbus::Result<()>;
}

fn lock(model: &Arc<Mutex<FmModel>>) -> MutexGuard<'_, FmModel> {
    model.lock().unwrap_or_else(|e| e.into_inner())
}

/// Own the FM DBus service for the app's lifetime: request the
/// well-known name, serve the interface, and forward snapshot
/// applications as `StatusChanged` emissions. Returns without doing
/// anything when no session bus is available (headless CI, some
/// minimal sessions): overlays are a nice-to-have, never a reason to
/// fail.
pub async fn run(model: Arc<Mutex<FmModel>>, mut rx: UnboundedReceiver<FmSnapshot>) {
    let connect = async {
        let session = zbus::connection::Builder::session()?;
        let builder = session.name(FM_SERVICE_NAME)?.serve_at(
            FM_OBJECT_PATH,
            FmStatusIface {
                model: model.clone(),
            },
        )?;
        builder.build().await
    };
    let connection = match connect.await {
        Ok(connection) => connection,
        Err(e) => {
            warn!(error = %e, "file manager overlay service disabled (cannot register on the session bus)");
            return;
        }
    };
    debug!("file manager overlay service registered on the session bus");
    let object_server = connection.object_server().clone();
    while let Some(snap) = rx.recv().await {
        let changes = lock(&model).apply(&snap);
        for (path, state) in changes {
            let Ok(iface_ref) = object_server
                .interface::<_, FmStatusIface>(FM_OBJECT_PATH)
                .await
            else {
                continue;
            };
            if let Err(e) =
                FmStatusIface::status_changed(iface_ref.signal_emitter(), &path, &state).await
            {
                warn!(error = %e, path, state, "cannot emit StatusChanged");
            }
        }
    }
}
