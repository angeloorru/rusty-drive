//! The sync pair lifecycle: configuring the local <-> remote pair,
//! starting and stopping the sync loop thread, and clearing per-pair
//! state when the pair changes. The loop itself lives in
//! [`super::sync`].

use std::collections::HashSet;
use std::sync::Arc;

use rusty_drive_core::{DriveCli, RemotePath, SubprocessCli};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use rusty_drive_sync::state::StateDb;

use crate::uistate::{SyncState, SyncStatus};

use super::sync::{Hint, sync_loop};
use super::{Internal, Service, exclusions, user_facing_core_error};

impl Service {
    pub(crate) fn on_sync_loop_exited(&mut self, generation: u64) {
        if generation != self.sync_gen {
            debug!(
                generation,
                current = self.sync_gen,
                "ignoring stale sync loop exit"
            );
            return;
        }
        debug!("sync loop exited; clearing hints channel");
        self.sync_hints = None;
        self.sync_shutdown = None;
        if let Some(thread) = self.sync_loop.take() {
            // The loop thread is on its way out; reap it off the actor
            // thread instead of blocking the actor on join.
            let _ = std::thread::Builder::new()
                .name("rd-sync-join".into())
                .spawn(move || {
                    let _ = thread.join();
                });
        }
    }

    // ---- sync engine lifecycle ----

    #[doc(hidden)]
    pub async fn set_pair(&mut self, local: &str, remote: &str) {
        self.state.pair_busy = true;
        self.state.error = None;
        self.publish_current();
        let result = self.apply_pair(local, remote).await;
        if let Err(message) = result {
            self.state.error = Some(message);
        }
        self.state.pair_busy = false;
        self.publish_current();
    }

    /// Inner of [`Self::set_pair`]: all fallible checks and mutations,
    /// returning a user-facing error message instead of publishing.
    async fn apply_pair(&mut self, local: &str, remote: &str) -> Result<(), String> {
        // The setup UI passes a plain path, but accept file:// URLs too
        // (older UI builds sent the raw folder-dialog URL). Create the
        // folder, canonicalize it once, and use the normalized values for
        // settings, pair hashing, and the sync loop.
        let local_path = crate::url::to_path_or_raw(local);
        if let Err(e) = std::fs::create_dir_all(&local_path) {
            return Err(format!("Cannot use local folder: {e}"));
        }
        let local_path = std::fs::canonicalize(&local_path)
            .or_else(|_| std::path::absolute(&local_path))
            .unwrap_or(local_path);
        let local_key = local_path.display().to_string();
        let remote_path =
            RemotePath::parse(remote).map_err(|_| format!("Invalid remote folder: {remote}"))?;
        let remote_key = remote_path.as_str().to_owned();
        let Some(cli) = self.cli.clone() else {
            return Err("CLI not ready".into());
        };
        // Syncing the whole drive root (/my-files) is allowed: the engine's
        // safety gates (no deletions on initial sync, complete-scan-gated
        // deletes, trash-only) make it safe, this is the MEGA-like mode.
        match cli.info(&remote_path).await {
            Ok(_) => {}
            // A missing folder is expected on first setup: create it.
            Err(e) if e.kind() == Some(rusty_drive_core::CliErrorKind::NotFound) => {
                let Some(parent) = remote_path.parent() else {
                    return Err("invalid remote folder".into());
                };
                let name = remote_path.file_name().unwrap_or_else(|| "Synced".into());
                if let Err(create_err) = cli.create_folder(&parent, &name).await {
                    warn!(error = %create_err, "cannot create remote folder");
                    return Err(format!(
                        "cannot create remote folder: {}",
                        user_facing_core_error(&create_err)
                    ));
                }
                debug!(path = %remote_path, "created remote sync folder");
            }
            Err(e) => {
                warn!(error = %e, "remote folder probe failed");
                return Err(format!(
                    "remote folder not reachable: {}",
                    user_facing_core_error(&e)
                ));
            }
        }

        let pair_changed = self.settings.local_root.as_deref() != Some(local_key.as_str())
            || self.settings.remote_root.as_deref() != Some(remote_key.as_str());
        self.stop_sync_loop().await;
        if pair_changed {
            // A different pair means a different tree: drop the old
            // baseline so the first pass is an initial (no-delete) sync.
            reset_pair_state(&local_key, &remote_key)?;
        }
        let mut new_settings = self.settings.clone();
        new_settings.local_root = Some(local_key.clone());
        new_settings.remote_root = Some(remote_key.clone());
        // (Re)configuring the pair starts a fresh sync: a persisted pause
        // from the previous pair does not carry over.
        new_settings.paused = false;
        crate::settings::save(&new_settings).map_err(|e| format!("Cannot save settings: {e}"))?;
        self.settings = new_settings;
        self.state.error = None;
        self.start_sync_loop(cli, &local_key, &remote_key).await;
        Ok(())
    }

    #[doc(hidden)]
    pub async fn start_sync_loop(&mut self, cli: Arc<SubprocessCli>, local: &str, remote: &str) {
        self.stop_sync_loop().await;
        info!(local = %local, remote = %remote, "starting sync loop");
        let local_path = crate::url::to_path_or_raw(local);
        let local_key = local_path.display().to_string();
        let Ok(remote_path) = RemotePath::parse(remote) else {
            self.set_error(format!("Invalid remote folder: {remote}"));
            return;
        };
        let remote_key = remote_path.as_str().to_owned();
        self.sync_gen = self.sync_gen.wrapping_add(1);
        let generation = self.sync_gen;
        let (hint_tx, hint_rx) = mpsc::unbounded_channel::<Hint>();
        // Debounced watcher hints share the manual-hint channel; the
        // initial startup hint below bypasses the debouncer.
        let watch_hint_tx = hint_tx.clone();
        let updates = self.internal_tx.clone();
        let updates_for_exit = self.internal_tx.clone();
        let excluded = exclusions::pair_excluded_from_db(&local_key, &remote_key);
        // A persisted user pause starts the new loop paused: the initial
        // hint below is Pause instead of Sync and the loop reports the
        // paused state before ever running a pass.
        let start_paused = self.settings.paused;
        let mut state = self.sync.clone();
        state.status = if start_paused {
            SyncStatus::Paused
        } else {
            SyncStatus::Running
        };
        state.phase = None;
        state.local_root = Some(local_key);
        state.remote_root = Some(remote_key);
        state.last_result = if start_paused {
            Some(crate::uistate::PAUSED_DETAIL.into())
        } else {
            None
        };
        state.settled = false;
        state.emptied = false;
        state.user_paused = start_paused;
        state.excluded = excluded;
        self.sync = state;
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        // The engine owns a SQLite connection (not Send), so it runs on a
        // dedicated thread with its own single-threaded runtime instead of
        // a tokio::spawn task.
        let thread = std::thread::Builder::new()
            .name("rd-sync".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("sync runtime");
                rt.block_on(sync_loop(
                    cli,
                    local_path,
                    remote_path,
                    updates,
                    generation,
                    watch_hint_tx,
                    hint_rx,
                    shutdown_rx,
                ));
                // Tell the actor the loop is gone (early init failure or
                // shutdown) so it never keeps a dead hints channel.
                let _ = updates_for_exit.send(Internal::LoopExited { generation });
            })
            .expect("sync thread");
        self.sync_loop = Some(thread);
        self.sync_hints = Some(hint_tx.clone());
        self.sync_shutdown = Some(shutdown_tx);
        // First pass runs immediately (the loop otherwise waits for the
        // timer or a watcher event); a persisted pause suppresses it.
        let _ = hint_tx.send(if start_paused {
            Hint::Pause
        } else {
            Hint::Sync
        });
        self.publish_current();
    }

    #[doc(hidden)]
    pub async fn stop_sync_loop(&mut self) {
        if let Some(shutdown) = self.sync_shutdown.take() {
            let _ = shutdown.send(true);
        }
        self.sync_hints = None;
        let thread = self.sync_loop.take();
        // Reset the displayed sync state to unconfigured while keeping the
        // autostart probe result: a stopped loop must never leave a stale
        // Running status behind.
        let autostart = self.sync.autostart;
        self.sync = SyncState {
            autostart,
            ..SyncState::default()
        };
        let Some(thread) = thread else {
            return;
        };
        // Join on a helper thread so the actor runtime is not blocked while
        // the in-flight pass is cancelled and the sync thread exits.
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = thread.join();
            let _ = done_tx.send(());
        });
        let _ = done_rx.await;
    }
}

/// Clear the per-pair baseline state for a freshly switched pair.
fn reset_pair_state(local: &str, remote: &str) -> Result<(), String> {
    let pdir = crate::xdg::pair_dir(local, remote);
    std::fs::create_dir_all(&pdir).map_err(|e| format!("Cannot create state directory: {e}"))?;
    let mut db = StateDb::open(&pdir.join("state.db"))
        .map_err(|e| format!("Cannot open state database: {e}"))?;
    db.clear()
        .map_err(|e| format!("Cannot reset sync state: {e}"))?;
    // A different pair means a different tree: the old exclusion paths
    // are void. Restore-from-cloud goes through `clear()` alone, which
    // deliberately keeps exclusions.
    db.set_exclusions(&HashSet::new())
        .map_err(|e| format!("Cannot reset exclusions: {e}"))?;
    db.delete_meta(rusty_drive_sync::state::APPLIED_EXCLUSIONS_KEY)
        .map_err(|e| format!("Cannot reset exclusions: {e}"))?;
    Ok(())
}
