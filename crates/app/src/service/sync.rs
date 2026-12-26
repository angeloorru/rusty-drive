//! Sync worker: reconciliation loop, polling cadence, and status updates.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use notify::Watcher;
use rusty_drive_core::{RemotePath, SubprocessCli};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use rusty_drive_sync::engine::{Engine, Outcome};
use rusty_drive_sync::model::{ConflictPolicy, RelPath};
use rusty_drive_sync::state::StateDb;

use super::Internal;
use crate::uistate::{SyncPhase, SyncStatus};

/// Recovery/refresh request routed to the sync loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub enum Hint {
    /// Watcher event or manual "Sync now": run a pass now.
    Sync,
    /// Reset the baseline so the next pass re-downloads from the cloud.
    RestoreFromCloud,
    /// Explicit user confirmation that the local deletion was intended.
    ConfirmLocalDeletion,
    /// User paused sync from the tray menu: stop running passes until a
    /// [`Hint::Resume`] arrives.
    Pause,
    /// User resumed sync: run a pass right away.
    Resume,
}

/// Status update from the sync loop.
#[derive(Debug, Clone)]
#[doc(hidden)]
pub struct SyncUpdate {
    /// Generation of the sync loop that produced this update; stale
    /// updates from a previous loop are dropped by the service.
    pub generation: u64,
    pub status: SyncStatus,
    pub phase: Option<SyncPhase>,
    pub detail: Option<String>,
    /// True when the state is verified settled ("up to date"): the tray
    /// may show the synchronized icon even while the tooltip still
    /// reports what was just applied.
    pub settled: bool,
    /// The local folder scanned empty while the baseline was non-empty.
    pub emptied: bool,
    /// The pass failed because the CLI binary could not be launched.
    pub cli_missing: bool,
}

impl SyncUpdate {
    #[doc(hidden)]
    pub fn new(status: SyncStatus, detail: impl Into<String>, settled: bool) -> Self {
        Self {
            generation: 0,
            status,
            phase: None,
            detail: Some(detail.into()),
            settled,
            emptied: false,
            cli_missing: false,
        }
    }

    pub(super) fn with_phase(mut self, phase: SyncPhase) -> Self {
        self.phase = Some(phase);
        self
    }

    #[doc(hidden)]
    pub fn with_gen(mut self, generation: u64) -> Self {
        self.generation = generation;
        self
    }

    pub(super) fn with_emptied(mut self, emptied: bool) -> Self {
        self.emptied = emptied;
        self
    }

    /// The paused report the loop sends when it processes a pause hint.
    #[doc(hidden)]
    pub fn user_paused() -> Self {
        Self::new(
            SyncStatus::Paused,
            crate::uistate::PAUSED_DETAIL,
            false,
        )
    }

    pub(super) fn with_cli_missing(mut self, cli_missing: bool) -> Self {
        self.cli_missing = cli_missing;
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

/// Short, friendly sentence for a sync failure shown in the UI; the full
/// error is logged instead of shown. Compact status-line wording for the
/// drive screen and tray tooltip, deliberately separate from
/// `user_facing_core_error` in the service module, which uses full
/// sentences on the login/setup screens.
#[doc(hidden)]
pub fn user_facing_error(e: &rusty_drive_sync::Error) -> String {
    use rusty_drive_core::{CliErrorKind, Error as CoreError};
    use rusty_drive_sync::Error as SyncError;
    match e {
        SyncError::LocalRootMissing => "Local folder is missing. Recreate it to resume.".into(),
        SyncError::Conflict(_) => "Conflicting changes detected; resolve them and retry.".into(),
        SyncError::Io(_) => "Cannot access files on this computer.".into(),
        SyncError::Core(CoreError::Launch(_)) => "The CLI client could not be started.".into(),
        SyncError::Core(CoreError::Timeout) => "Offline, will retry automatically".into(),
        SyncError::Core(CoreError::CliFailed { kind, .. }) => match kind {
            CliErrorKind::Offline => "Offline, will retry automatically".into(),
            CliErrorKind::NotAuthenticated => "Sign-in expired; sign in again.".into(),
            CliErrorKind::Throttled => "The service is busy; retrying automatically.".into(),
            CliErrorKind::Quota => "Storage quota exceeded.".into(),
            CliErrorKind::NotFound => "An item could not be found; retrying automatically.".into(),
            CliErrorKind::Keyring => "System keyring unavailable.".into(),
            CliErrorKind::Generic => "Sync error, retrying automatically".into(),
        },
        _ => "Sync error, retrying automatically".into(),
    }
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
/// phase) report status "offline" instead of "error". `None` means the
/// loop must stop polling until a hint arrives (local folder missing).
#[doc(hidden)]
pub fn pass_outcome(
    result: rusty_drive_sync::Result<Outcome>,
    idle_delay: Duration,
) -> (Option<Duration>, SyncUpdate) {
    match result {
        // The scan finished partially: cannot claim up to date, warn and
        // retry soon.
        Ok(Outcome::Idle {
            incomplete: true, ..
        }) => (
            Some(ACTIVE_INTERVAL),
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
            Some(if confirm_soon {
                SETTLE_INTERVAL
            } else {
                idle_delay
            }),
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
            Some(IDLE_INTERVAL),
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
            Some(SETTLE_INTERVAL),
            SyncUpdate::new(
                SyncStatus::Running,
                format!("Applied {ops} operations"),
                false,
            )
            .with_phase(SyncPhase::Settle),
        ),
        Ok(Outcome::Offline) => (
            Some(OFFLINE_INTERVAL),
            SyncUpdate::new(
                SyncStatus::Offline,
                "Offline, will retry automatically",
                false,
            ),
        ),
        // The local folder scanned empty with a non-empty baseline: never
        // mirror this as a mass remote deletion. Pause and ask the user
        // (restore from cloud or confirm); keep a gentle harmless retry so
        // the state stays consistent.
        Ok(Outcome::LocalEmptied) => (
            Some(ACTIVE_INTERVAL),
            SyncUpdate::new(
                SyncStatus::Paused,
                "Local folder is empty: restore from cloud or confirm deletion",
                false,
            )
            .with_emptied(true),
        ),
        // A move or deletion of a folder containing an excluded subtree
        // was refused: applying it would move or delete the excluded
        // content too. Pause and tell the user what to re-include.
        Ok(Outcome::ExclusionAncestor { rel }) => (
            Some(ACTIVE_INTERVAL),
            SyncUpdate::new(
                SyncStatus::Paused,
                format!(
                    "\"{}\" contains excluded folders or files: re-include them first",
                    rel.join("/")
                ),
                false,
            ),
        ),
        Err(e) if e.is_offline() => {
            info!(error = %e, "sync: offline");
            (
                Some(OFFLINE_INTERVAL),
                SyncUpdate::new(
                    SyncStatus::Offline,
                    "Offline, will retry automatically",
                    false,
                ),
            )
        }
        Err(e) if matches!(&e, rusty_drive_sync::Error::LocalRootMissing) => {
            info!("sync: local folder missing; pausing until it is recreated");
            (
                None,
                SyncUpdate::new(
                    SyncStatus::Paused,
                    "Local folder is missing. Recreate it to resume.",
                    false,
                ),
            )
        }
        Err(e) => {
            let cli_missing = matches!(
                &e,
                rusty_drive_sync::Error::Core(rusty_drive_core::Error::Launch(_))
            );
            warn!(error = %e, "sync pass failed");
            (
                Some(ACTIVE_INTERVAL),
                SyncUpdate::new(SyncStatus::Error, user_facing_error(&e), false)
                    .with_cli_missing(cli_missing),
            )
        }
    }
}

fn send_update(updates: &mpsc::UnboundedSender<Internal>, generation: u64, update: SyncUpdate) {
    let _ = updates.send(Internal::Sync(update.with_gen(generation)));
}

/// Apply one queued hint, honoring the user-pause state; returns true
/// when a pass should run right away. While user-paused only
/// [`Hint::Resume`] is meaningful: watcher and manual sync hints are
/// ignored. The paused transition reports itself to the UI here, so the
/// tray flips to the paused icon the moment the loop sees the hint.
fn process_hint(
    engine: &mut Engine<Arc<SubprocessCli>>,
    hint: Hint,
    user_paused: &mut bool,
    updates: &mpsc::UnboundedSender<Internal>,
    generation: u64,
) -> bool {
    if *user_paused {
        if hint != Hint::Resume {
            return false;
        }
        *user_paused = false;
        return true;
    }
    match hint {
        Hint::Pause => {
            *user_paused = true;
            send_update(updates, generation, SyncUpdate::user_paused());
            false
        }
        // A duplicate resume while already running is a harmless pass.
        Hint::Resume | Hint::Sync => true,
        Hint::RestoreFromCloud => {
            debug!("sync: restoring from cloud (resetting baseline)");
            if let Err(e) = engine.db.clear() {
                warn!(error = %e, "sync: cannot clear baseline for restore");
            }
            true
        }
        Hint::ConfirmLocalDeletion => {
            debug!("sync: local deletion confirmed by user");
            engine.allow_local_emptied_deletions();
            true
        }
    }
}

/// Sleep for `delay`, or forever when `None` (paused loop waiting for a
/// hint).
async fn sleep_opt(delay: Option<Duration>) {
    match delay {
        Some(d) => tokio::time::sleep(d).await,
        None => std::future::pending::<()>().await,
    }
}

/// Which path the watcher currently covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchMode {
    None,
    Root,
    Parent,
}

/// Watch the root recursively when it exists; otherwise watch its parent
/// non-recursively so recreating the folder wakes a paused loop.
fn arm_watch(
    watcher: &mut notify::RecommendedWatcher,
    root: &std::path::Path,
    mode: &mut WatchMode,
) {
    let want = if root.exists() {
        WatchMode::Root
    } else {
        WatchMode::Parent
    };
    if *mode == want {
        return;
    }
    let parent = root.parent();
    match want {
        WatchMode::Root => match watcher.watch(root, notify::RecursiveMode::Recursive) {
            Ok(()) => {
                if *mode == WatchMode::Parent {
                    if let Some(parent) = parent {
                        let _ = watcher.unwatch(parent);
                    }
                }
                *mode = WatchMode::Root;
            }
            Err(e) => warn!(error = %e, path = %root.display(), "cannot watch local folder"),
        },
        WatchMode::Parent => {
            let Some(parent) = parent else { return };
            match watcher.watch(parent, notify::RecursiveMode::NonRecursive) {
                Ok(()) => {
                    if *mode == WatchMode::Root {
                        let _ = watcher.unwatch(root);
                    }
                    *mode = WatchMode::Parent;
                }
                Err(e) => warn!(
                    error = %e,
                    path = %parent.display(),
                    "cannot watch local folder parent"
                ),
            }
        }
        WatchMode::None => {}
    }
}

/// The sync loop: reconciliation passes on an adaptive timer, on watcher
/// hints (local file events), and on manual "Sync now" requests. One pass
/// at a time; failures are reported and retried on the next tick.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub async fn sync_loop(
    cli: Arc<SubprocessCli>,
    local_root: PathBuf,
    remote_root: RemotePath,
    updates: mpsc::UnboundedSender<Internal>,
    generation: u64,
    watch_hint_tx: mpsc::UnboundedSender<Hint>,
    mut hints: mpsc::UnboundedReceiver<Hint>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let policy = ConflictPolicy::KeepBoth;
    // State lives outside the synced folder (XDG state dir). Migrate any
    // legacy baseline from inside the sync root once.
    let pdir = crate::xdg::pair_dir(&local_root.display().to_string(), remote_root.as_str());
    if let Err(e) = std::fs::create_dir_all(&pdir) {
        send_update(
            &updates,
            generation,
            SyncUpdate::new(
                SyncStatus::Error,
                format!("Cannot create state directory: {e}"),
                false,
            ),
        );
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
            send_update(
                &updates,
                generation,
                SyncUpdate::new(
                    SyncStatus::Error,
                    format!("Cannot open state database: {e}"),
                    false,
                ),
            );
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
            send_update(
                &updates2,
                generation,
                SyncUpdate::new(
                    SyncStatus::Syncing,
                    format!("Applying… {n} operations so far"),
                    false,
                )
                .with_phase(SyncPhase::Apply),
            );
        }
    });

    // Local watcher: any relevant filesystem event in the sync root (or in
    // its parent while the root is missing) is a hint for a pass. Events
    // are filtered (read-side access from own scans must not re-trigger
    // passes) and debounced: a burst of events (e.g. copying a folder)
    // yields one hint ~1 s after the last event. Hints share the
    // manual-hint channel, and the thread exits when the sync loop drops
    // its receiver.
    let watch_path = local_root.clone();
    let watch_hints = watch_hint_tx;
    // Exclusion set shared with the pass loop: updated after every pass;
    // events under excluded paths never wake the loop.
    let excluded_paths: Arc<std::sync::RwLock<HashSet<RelPath>>> =
        Arc::new(std::sync::RwLock::new(HashSet::new()));
    // Seed with the persisted set so events under excluded paths are
    // filtered from the very first watcher event (the loop refreshes it
    // after every pass).
    if let Ok(set) = engine.db.exclusions() {
        *excluded_paths.write().expect("exclusions lock poisoned") = set;
    }
    // True while the root is missing and the watcher covers its parent;
    // then only an event on the root path itself may wake the loop.
    let parent_watch = Arc::new(AtomicBool::new(false));
    let watcher_exclusions = excluded_paths.clone();
    let _watcher = std::thread::spawn(move || {
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<()>();
        let watch_root = watch_path.clone();
        let parent_flag = parent_watch.clone();
        let mut watcher: notify::RecommendedWatcher =
            match notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(event) = res {
                    if !crate::watch::is_relevant_event(&event) {
                        return;
                    }
                    if crate::watch::event_fully_excluded(
                        &event,
                        &watch_root,
                        &watcher_exclusions.read().expect("exclusions lock poisoned"),
                    ) {
                        return; // noise under an excluded subtree
                    }
                    // A missing root makes the watcher cover its parent,
                    // and every sibling write there (a theme switch
                    // rewrites ~/.gtkrc-2.0) would wake the paused loop
                    // and flash the synchronizing icon. Only the root
                    // itself reappearing is a real hint.
                    if parent_flag.load(Ordering::Relaxed)
                        && !crate::watch::is_root_recreation_event(&event, &watch_root)
                    {
                        return;
                    }
                    let _ = ev_tx.send(());
                }
            }) {
                Ok(w) => w,
                Err(e) => {
                    warn!(error = %e, "cannot watch local folder");
                    return;
                }
            };
        let mut mode = WatchMode::None;
        arm_watch(&mut watcher, &watch_path, &mut mode);
        parent_watch.store(mode == WatchMode::Parent, Ordering::Relaxed);
        let mut debouncer = crate::watch::Debouncer::new(crate::watch::QUIET_PERIOD);
        loop {
            match debouncer.wait(&ev_rx) {
                crate::watch::Wake::Idle => {
                    if watch_hints.is_closed() {
                        break;
                    }
                    // Re-check the root: a parent watch event (or the
                    // periodic timeout) means the folder may now exist.
                    arm_watch(&mut watcher, &watch_path, &mut mode);
                    parent_watch.store(mode == WatchMode::Parent, Ordering::Relaxed);
                }
                crate::watch::Wake::Emit => {
                    arm_watch(&mut watcher, &watch_path, &mut mode);
                    parent_watch.store(mode == WatchMode::Parent, Ordering::Relaxed);
                    if watch_hints.send(Hint::Sync).is_err() {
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
    // offline failures retry on their own cadence; a missing local folder
    // stops polling altogether until a hint arrives. User pause makes the
    // loop sleep with no timer at all: only a resume hint (or shutdown)
    // wakes it.
    let mut next_delay: Option<Duration> = Some(ACTIVE_INTERVAL);
    let mut idle_delay = IDLE_INTERVAL;
    let mut user_paused = false;

    loop {
        // Set by whichever select arm fires (the shutdown arm continues).
        let mut hint_wake;
        tokio::select! {
            _ = sleep_opt(if user_paused { None } else { next_delay }) => {
                hint_wake = false;
            }
            hint = hints.recv() => {
                match hint {
                    Some(hint) => {
                        if !process_hint(&mut engine, hint, &mut user_paused, &updates, generation)
                        {
                            continue;
                        }
                        hint_wake = true;
                    }
                    None => break,
                }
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
        // caused them is already on disk before the scan below starts. A
        // pause clicked mid-pass lands here, before the pass below, so
        // the paused state never flickers back to synchronizing.
        while let Ok(hint) = hints.try_recv() {
            if process_hint(&mut engine, hint, &mut user_paused, &updates, generation) {
                hint_wake = true;
            }
        }
        // The batch is ordered: a pause anywhere in it cancels the pass
        // (even after an earlier wake request), a resume after it
        // re-arms the pass (process_hint returned true).
        if user_paused {
            hint_wake = false;
        }
        if hint_wake {
            idle_delay = IDLE_INTERVAL;
        }
        info!("sync: pass starting");
        // Only hint-driven passes announce their start: a timer poll is
        // invisible until it actually applies something.
        if hint_wake {
            send_update(&updates, generation, pass_start_update(true));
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
        let clean_idle = matches!(
            &result,
            Ok(Outcome::Idle {
                confirm_soon: false,
                incomplete: false,
            })
        );
        let applied = matches!(&result, Ok(Outcome::Applied { .. }));
        // Keep the watcher's exclusion filter fresh: it lags at most one
        // pass behind the engine.
        if let Ok(exclusions) = engine.db.exclusions() {
            *excluded_paths.write().expect("exclusions lock poisoned") = exclusions;
        }
        let (delay, update) = pass_outcome(result, idle_delay);
        if clean_idle {
            idle_delay = next_idle_interval(idle_delay);
        }
        if applied {
            idle_delay = IDLE_INTERVAL;
        }
        next_delay = delay;
        send_update(&updates, generation, update);
    }
    debug!("sync loop ended");
}
