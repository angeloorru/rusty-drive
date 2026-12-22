//! Sync worker: reconciliation loop, polling cadence, and status updates.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::Sender;
use notify::Watcher;
use rusty_drive_core::{RemotePath, SubprocessCli};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use rusty_drive_sync::engine::{Engine, Outcome};
use rusty_drive_sync::model::ConflictPolicy;
use rusty_drive_sync::state::StateDb;

use super::Internal;
use crate::uistate::{SyncPhase, SyncStatus};

/// Status update from the sync loop.
#[derive(Debug, Clone)]
#[doc(hidden)]
pub struct SyncUpdate {
    pub status: SyncStatus,
    pub phase: Option<SyncPhase>,
    pub detail: Option<String>,
    /// True when the state is verified settled ("up to date"): the tray
    /// may show the synchronized icon even while the tooltip still
    /// reports what was just applied.
    pub settled: bool,
}

impl SyncUpdate {
    #[doc(hidden)]
    pub fn new(status: SyncStatus, detail: impl Into<String>, settled: bool) -> Self {
        Self {
            status,
            phase: None,
            detail: Some(detail.into()),
            settled,
        }
    }

    pub(super) fn with_phase(mut self, phase: SyncPhase) -> Self {
        self.phase = Some(phase);
        self
    }
}

/// Adaptive polling delays.
#[doc(hidden)]
pub const ACTIVE_INTERVAL: Duration = Duration::from_secs(30);
/// First settled idle poll interval. Clean idle passes double this up to
/// IDLE_MAX_INTERVAL: remote-side changes are only detected by polling
/// (no push API), so an idle app settles into one remote listing every
/// 5 minutes instead of spawning the CLI every couple of seconds.
#[doc(hidden)]
pub const IDLE_INTERVAL: Duration = Duration::from_secs(10);
/// Cap for the idle polling backoff.
#[doc(hidden)]
pub const IDLE_MAX_INTERVAL: Duration = Duration::from_secs(300);
/// After an applied pass: wait briefly for the debounced watcher echo of
/// writes (1 s quiet period), then run one confirm pass that
/// flips the tray back to "synchronized" as soon as the state settles.
#[doc(hidden)]
pub const SETTLE_INTERVAL: Duration = Duration::from_secs(2);
/// Offline retries: frequent enough to recover promptly, gentle enough
/// not to hammer an unreachable network.
#[doc(hidden)]
pub const OFFLINE_INTERVAL: Duration = Duration::from_secs(60);

#[doc(hidden)]
pub fn next_idle_interval(current: Duration) -> Duration {
    (current * 2).min(IDLE_MAX_INTERVAL)
}

/// Status update sent when a pass starts because of a local change
/// (watcher hint or manual "Sync now"): shows the synchronizing icon
/// immediately. Timer-driven poll scans do not send a start update so
/// idle polling stays invisible.
#[doc(hidden)]
pub fn pass_start_update(hint_wake: bool) -> SyncUpdate {
    if hint_wake {
        SyncUpdate::new(SyncStatus::Syncing, crate::uistate::SYNCING_DETAIL, false)
            .with_phase(SyncPhase::Apply)
    } else {
        SyncUpdate::new(SyncStatus::Syncing, crate::uistate::SCANNING_DETAIL, false)
            .with_phase(SyncPhase::Scan)
    }
}

/// Next polling delay + status update for one finished pass. Offline-class
/// failures (engine `Outcome::Offline`, or an offline error from the apply
/// phase) report status "offline" instead of "error".
#[doc(hidden)]
pub fn pass_outcome(
    result: rusty_drive_sync::Result<Outcome>,
    idle_delay: Duration,
) -> (Duration, SyncUpdate) {
    match result {
        // The scan finished partially: cannot claim up to date, warn and
        // retry soon.
        Ok(Outcome::Idle {
            incomplete: true, ..
        }) => (
            ACTIVE_INTERVAL,
            SyncUpdate::new(
                SyncStatus::Warning,
                "Last remote scan incomplete, retrying",
                false,
            ),
        ),
        // A potential remote deletion was just detected: re-scan shortly
        // so the confirmation completes quickly instead of waiting out
        // the full idle interval.
        Ok(Outcome::Idle {
            confirm_soon,
            incomplete: false,
        }) => (
            if confirm_soon {
                SETTLE_INTERVAL
            } else {
                idle_delay
            },
            SyncUpdate::new(SyncStatus::Running, crate::uistate::UP_TO_DATE_DETAIL, true),
        ),
        // A batch of remote-only ops (uploads, remote trashes) that
        // verified settles the state: no confirm pass, the tray flips
        // straight back to synchronized. Batches that touched the local
        // tree emit watcher echoes, so a confirm pass still runs.
        Ok(Outcome::Applied {
            ops,
            settled: true,
            local_writes: false,
        }) => (
            IDLE_INTERVAL,
            SyncUpdate::new(
                SyncStatus::Running,
                format!("Applied {ops} operations"),
                true,
            ),
        ),
        Ok(Outcome::Applied {
            ops,
            settled: _,
            local_writes: _,
        }) => (
            SETTLE_INTERVAL,
            SyncUpdate::new(
                SyncStatus::Running,
                format!("Applied {ops} operations"),
                false,
            )
            .with_phase(SyncPhase::Settle),
        ),
        Ok(Outcome::Offline) => (
            OFFLINE_INTERVAL,
            SyncUpdate::new(
                SyncStatus::Offline,
                "Offline, will retry automatically",
                false,
            ),
        ),
        Err(e) if e.is_offline() => (
            OFFLINE_INTERVAL,
            SyncUpdate::new(SyncStatus::Offline, e.to_string(), false),
        ),
        Err(e) => (
            ACTIVE_INTERVAL,
            SyncUpdate::new(SyncStatus::Error, e.to_string(), false),
        ),
    }
}

/// The sync loop: reconciliation passes on an adaptive timer, on watcher
/// hints (local file events), and on manual "Sync now" requests. One pass
/// at a time; failures are reported and retried on the next tick.
#[doc(hidden)]
pub async fn sync_loop(
    cli: Arc<SubprocessCli>,
    local_root: PathBuf,
    remote_root: RemotePath,
    updates: Sender<Internal>,
    watch_hint_tx: mpsc::UnboundedSender<()>,
    mut hints: mpsc::UnboundedReceiver<()>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let policy = ConflictPolicy::KeepBoth;
    // State lives outside the synced folder (XDG state dir). Migrate any
    // legacy baseline from inside the sync root once.
    let pdir = crate::xdg::pair_dir(&local_root.display().to_string(), remote_root.as_str());
    if let Err(e) = std::fs::create_dir_all(&pdir) {
        let _ = updates.send(Internal::Sync(SyncUpdate::new(
            SyncStatus::Error,
            format!("Cannot create state directory: {e}"),
            false,
        )));
        return;
    }
    let new_db = pdir.join("state.db");
    let legacy = local_root.join(".pdw-tmp").join("state.db");
    if legacy.exists() && !new_db.exists() {
        let _ = std::fs::rename(&legacy, &new_db);
    }
    // Legacy staging leftovers are incomplete downloads from interrupted
    // passes, safe to drop (the engine simply re-downloads them).
    let legacy_dir = local_root.join(".pdw-tmp");
    for sub in ["staging", "quarantine"] {
        let _ = std::fs::remove_dir_all(legacy_dir.join(sub));
    }
    let _ = std::fs::remove_dir(&legacy_dir); // only when now empty
    info!("sync: opening state db at {}", new_db.display());
    let db = match StateDb::open(&new_db) {
        Ok(db) => db,
        Err(e) => {
            let _ = updates.send(Internal::Sync(SyncUpdate::new(
                SyncStatus::Error,
                format!("Cannot open state database: {e}"),
                false,
            )));
            return;
        }
    };
    let staging = pdir.join("staging");
    let quarantine = pdir.join("quarantine");
    let mut engine = Engine::new(
        cli,
        local_root.clone(),
        remote_root,
        db,
        policy,
        staging,
        quarantine,
    );
    info!("sync: engine created");

    // Progress reports: the engine sends applied-op counts mid-pass; a
    // plain thread forwards them to the UI as status updates.
    let (prog_tx, prog_rx) = crossbeam_channel::unbounded::<usize>();
    engine.set_progress(prog_tx);
    let updates2 = updates.clone();
    let _progress_task = std::thread::spawn(move || {
        while let Ok(n) = prog_rx.recv() {
            let _ = updates2.send(Internal::Sync(
                SyncUpdate::new(
                    SyncStatus::Syncing,
                    format!("Applying… {n} operations so far"),
                    false,
                )
                .with_phase(SyncPhase::Apply),
            ));
        }
    });

    // Local watcher: any relevant filesystem event in the sync root is a
    // hint for a pass. Events are filtered (read-side access from own
    // scans must not re-trigger passes) and debounced: a burst of events
    // (e.g. copying a folder) yields one hint ~1 s after the last event.
    // Hints share the manual-hint channel, and the thread exits when the
    // sync loop drops its receiver.
    let watch_path = local_root.clone();
    let watch_hints = watch_hint_tx;
    let _watcher = std::thread::spawn(move || {
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<()>();
        let mut watcher: notify::RecommendedWatcher =
            match notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(event) = res {
                    if crate::watch::is_relevant_event(&event) {
                        let _ = ev_tx.send(());
                    }
                }
            }) {
                Ok(w) => w,
                Err(e) => {
                    warn!(error = %e, "cannot watch local folder");
                    return;
                }
            };
        if let Err(e) = watcher.watch(&watch_path, notify::RecursiveMode::Recursive) {
            warn!(error = %e, "cannot watch local folder");
        }
        let mut debouncer = crate::watch::Debouncer::new(crate::watch::QUIET_PERIOD);
        loop {
            match debouncer.wait(&ev_rx) {
                crate::watch::Wake::Idle => {
                    if watch_hints.is_closed() {
                        break;
                    }
                }
                crate::watch::Wake::Emit => {
                    if watch_hints.send(()).is_err() {
                        break;
                    }
                }
                crate::watch::Wake::Closed => break,
            }
        }
        // Dropping `watcher` removes the watches.
    });

    // Adaptive polling: passes that found work keep a short interval
    // (more work is likely); clean idle passes back off from 10 s,
    // doubling up to 5 minutes. Watcher hints (debounced) and manual
    // "Sync now" reset the idle backoff and trigger instant passes;
    // offline failures retry on their own cadence.
    let mut next_delay = ACTIVE_INTERVAL;
    let mut idle_delay = IDLE_INTERVAL;
    // Set by whichever select arm fires (the shutdown arm continues).
    let mut hint_wake;

    loop {
        tokio::select! {
            _ = tokio::time::sleep(next_delay) => {
                hint_wake = false;
            }
            _ = hints.recv() => {
                hint_wake = true;
            }
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
                continue;
            }
        }
        // Coalesce hints queued while the last pass ran (manual clicks, or
        // a debounced watcher hint for the engine's own writes): whatever
        // caused them is already on disk before the scan below starts.
        while hints.try_recv().is_ok() {}
        if hint_wake {
            idle_delay = IDLE_INTERVAL;
        }
        info!("sync: pass starting");
        // Only hint-driven passes announce their start: a timer poll is
        // invisible until it actually applies something.
        if hint_wake {
            let _ = updates.send(Internal::Sync(pass_start_update(true)));
        }
        let pass_start = std::time::Instant::now();
        let result = tokio::select! {
            result = engine.reconcile_once() => result,
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
                continue;
            }
        };
        debug!(
            secs = pass_start.elapsed().as_secs_f64(),
            "sync: pass duration"
        );
        if let Err(e) = &result {
            if e.is_offline() {
                info!(error = %e, "sync: offline");
            } else {
                warn!(error = %e, "sync pass failed");
            }
        }
        let clean_idle = matches!(
            &result,
            Ok(Outcome::Idle {
                confirm_soon: false,
                incomplete: false,
            })
        );
        let applied = matches!(&result, Ok(Outcome::Applied { .. }));
        let (delay, update) = pass_outcome(result, idle_delay);
        if clean_idle {
            idle_delay = next_idle_interval(idle_delay);
        }
        if applied {
            idle_delay = IDLE_INTERVAL;
        }
        next_delay = delay;
        let _ = updates.send(Internal::Sync(update));
    }
    debug!("sync loop ended");
}
