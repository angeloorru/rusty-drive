//! Local-folder watcher policy: which notify events mean a local change,
//! and the trailing-edge debounce that turns a burst into one sync hint.

use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError};
use notify::{Event, EventKind};

/// Quiet period after the last relevant event before one sync hint is
/// sent. Half a second is enough to collapse copy bursts (events stream
/// continuously while a copy runs) and keeps the reaction snappy.
pub const QUIET_PERIOD: Duration = Duration::from_millis(500);

/// True when a raw notify event can mean a local change worth syncing.
///
/// Accepted: Create / Remove / Modify (data, name/rename, metadata, mtime
/// changes drive the planner). Dropped: read-side access (Open/Read/
/// Close(Read)), `scan_local` opens every directory, which inotify
/// reports as Access(Open); treating those as changes makes every pass
/// re-trigger itself. Access(Close(Write)) is also dropped: editors like
/// LibreOffice open documents with write access even when nothing is
/// written, so closing an unmodified file fires it, while every actual
/// write already fires Modify (and new/atomic saves fire Create or
/// Rename). Known tradeoff: mmap-based writers (MAP_SHARED without
/// msync) emit only Close(Write); their changes wait for the timer poll
/// (up to the idle backoff) instead of an instant pass. A Flag::Rescan
/// (events were lost) is always relevant.
///
/// Editor swap/lock files (`.name.kate-swp` and friends) are dropped
/// unless the event also touches a real path: they change on every
/// keystroke while the user is editing, and a sync pass must wait for the
/// actual save of the real file.
pub fn is_relevant_event(event: &Event) -> bool {
    if event.need_rescan() {
        return true;
    }
    if !event.paths.is_empty()
        && event.paths.iter().all(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(rusty_drive_sync::scan::is_editor_temp)
        })
    {
        return false;
    }
    matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_)
    )
}

/// True when an event from a watched parent directory indicates the
/// missing sync root itself reappeared (created or renamed into place),
/// or the watcher lost events and may have missed it. Events on sibling
/// files (a theme switch rewrites `~/.gtkrc-2.0`, shells write history
/// files) must not wake the paused loop: they would start an announced
/// pass that flashes the synchronizing icon and ends right back in
/// "paused".
pub fn is_root_recreation_event(event: &Event, root: &std::path::Path) -> bool {
    event.need_rescan() || event.paths.iter().any(|p| p == root)
}

/// True when every path of the event lies under an excluded rel path
/// (relative to the sync root). Events under excluded subtrees are pure
/// noise: the engine prunes those paths from its scans, so a pass would
/// find nothing; the loop should not even wake. Paths outside the root
/// are never covered (the parent-watch logic handles those separately).
pub fn event_fully_excluded(
    event: &Event,
    root: &std::path::Path,
    exclusions: &std::collections::HashSet<Vec<String>>,
) -> bool {
    if exclusions.is_empty() || event.paths.is_empty() {
        return false;
    }
    let covered = |path: &std::path::Path| {
        let rel: Vec<String> = path
            .strip_prefix(root)
            .map(|r| {
                r.components()
                    .filter_map(|c| c.as_os_str().to_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if rel.is_empty() {
            return false; // outside the root: not covered by exclusions
        }
        exclusions.contains(&rel) || (1..rel.len()).any(|i| exclusions.contains(&rel[..i].to_vec()))
    };
    event.paths.iter().all(|p| covered(p.as_path()))
}

/// Result of one [`Debouncer::wait`] step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// Nothing to emit (no event this step, or an event arrived and the
    /// quiet period restarted).
    Idle,
    /// A full quiet period elapsed after the last event: emit one hint.
    Emit,
    /// The event sender hung up; the caller should stop.
    Closed,
}

/// Trailing-edge debouncer: collapses a burst of events into one hint
/// emitted `quiet` after the last event of the burst.
pub struct Debouncer {
    quiet: Duration,
    pending: bool,
}

impl Debouncer {
    pub fn new(quiet: Duration) -> Self {
        Self {
            quiet,
            pending: false,
        }
    }

    /// Blocking step for a std thread: wait up to `quiet` for the next event.
    pub fn wait(&mut self, events: &Receiver<()>) -> Wake {
        match events.recv_timeout(self.quiet) {
            Ok(()) => {
                self.pending = true;
                Wake::Idle
            }
            Err(RecvTimeoutError::Timeout) => {
                if self.pending {
                    self.pending = false;
                    Wake::Emit
                } else {
                    Wake::Idle
                }
            }
            Err(RecvTimeoutError::Disconnected) => Wake::Closed,
        }
    }
}
