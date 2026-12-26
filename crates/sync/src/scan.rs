//! Tree scans: the complete local tree and the complete remote tree.
//!
//! The planner only ever sees **complete** scans; a partial remote scan
//! must never be handed to it (its `complete_scan` gate is the backstop).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusty_drive_core::{CliErrorKind, DriveCli, NodeType, RemotePath};
use tracing::{debug, warn};

use crate::model::{LocalStat, RelPath, RemoteStat};

/// Internal state directory name inside the local root (never synced).
pub const INTERNAL_DIR: &str = ".pdw-tmp";

/// Result of a complete local scan: the synced tree plus the entries the
/// scanner skipped (symlinks, special files, temp siblings). Skipped paths
/// must never be mistaken for local deletions.
pub struct LocalScan {
    /// Complete local tree (rel path -> stat).
    pub tree: HashMap<RelPath, LocalStat>,
    /// Local rel paths present on disk but not synced (skipped entries).
    /// A baseline row at one of these paths is treated as locally present
    /// and unchanged.
    pub skipped: HashSet<RelPath>,
}

/// True for the executor's atomic-rename temp siblings
/// (`.name.pdw-tmp-pid-id`): crashed passes may leave them behind, and they
/// must never sync.
fn is_pdw_tmp_sibling(name: &str) -> bool {
    name.strip_prefix('.')
        .and_then(|rest| rest.split_once(".pdw-tmp-"))
        .is_some_and(|(prefix, suffix)| !prefix.is_empty() && !suffix.is_empty())
}

/// True for editor swap/lock files (Kate's `.name.kate-swp`, vim
/// `.swp`/`.swo`, LibreOffice's `.~lock.name#`, emacs `.#` locks and
/// `#...#` autosaves, glib atomic-write streams) and other in-progress
/// temporaries (partial browser downloads, `.fuse_hidden` and `.nfs`
/// leftovers). They exist only while a file is being edited or written:
/// syncing them churns the cloud and wakes a pass on every keystroke.
/// The real file's save is the event worth syncing.
///
/// Deliberately absent: `~` backups (users rename files to `name~` on
/// purpose and expect the backup to sync, not the cloud copy to be
/// trashed). Callers apply this to regular files only, never to
/// directories.
#[doc(hidden)]
pub fn is_editor_temp(name: &str) -> bool {
    name.ends_with(".kate-swp")
        || name.ends_with(".swp")
        || name.ends_with(".swo")
        || name.starts_with(".#")
        || name.starts_with(".~lock.")
        || (name.starts_with('#') && name.ends_with('#') && name.len() > 1)
        || name.starts_with(".goutputstream-")
        || name.starts_with(".fuse_hidden")
        || name.starts_with(".nfs")
        || name.ends_with(".part")
        || name.ends_with(".crdownload")
        || name.ends_with(".download")
}

fn scan_error(path: &Path, e: std::io::Error) -> std::io::Error {
    std::io::Error::new(
        e.kind(),
        format!("scanning local folder: {}: {e}", path.display()),
    )
}

/// Recursively scan the local root. Symlinks are not followed. Any entry
/// error aborts the whole scan (a partial map must never be planned as
/// deletions); the error carries the path that failed. Excluded paths are
/// never listed or descended into; they land in `skipped` so the planner
/// treats their baseline rows as locally present and unchanged.
pub fn scan_local(
    root: &Path,
    exclusions: &HashSet<RelPath>,
) -> std::io::Result<LocalScan> {
    let mut out = HashMap::new();
    let mut skipped = HashSet::new();
    let mut stack: Vec<(PathBuf, RelPath)> = vec![(root.to_path_buf(), Vec::new())];
    while let Some((dir, rel)) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| scan_error(&dir, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| scan_error(&dir, e))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                debug!(path = %entry.path().display(), "skipping non-UTF-8 name");
                continue;
            };
            if rel.is_empty() && (name == INTERNAL_DIR || is_pdw_tmp_sibling(name)) {
                continue; // the state dir or a leftover atomic-write temp
            }
            if is_pdw_tmp_sibling(name) {
                let mut rel_child = rel.clone();
                rel_child.push(name.to_owned());
                skipped.insert(rel_child);
                continue;
            }
            let mut rel_child = rel.clone();
            rel_child.push(name.to_owned());
            if exclusions.contains(&rel_child) {
                // Excluded: frozen in place, invisible to the planner.
                skipped.insert(rel_child);
                continue;
            }
            let meta = entry.metadata().map_err(|e| scan_error(&entry.path(), e))?;
            if meta.is_dir() {
                // Directories are never editor temps (a folder named
                // `assets.part` is a real folder).
                out.insert(
                    rel_child.clone(),
                    LocalStat {
                        is_dir: true,
                        size: 0,
                        mtime_ms: mtime_ms(&meta),
                    },
                );
                stack.push((entry.path(), rel_child));
            } else if meta.is_file() {
                if is_editor_temp(name) {
                    skipped.insert(rel_child);
                    continue;
                }
                out.insert(
                    rel_child,
                    LocalStat {
                        is_dir: false,
                        size: meta.len(),
                        mtime_ms: mtime_ms(&meta),
                    },
                );
            } else {
                debug!(path = %entry.path().display(), "skipping special file");
                skipped.insert(rel_child);
            }
        }
    }
    Ok(LocalScan { tree: out, skipped })
}

/// The result of a remote tree scan.
pub struct RemoteScan {
    /// Remote tree flattened to rel paths (local-name space).
    pub tree: HashMap<RelPath, RemoteStat>,
    /// True when the scan covered the whole remote subtree. A false value
    /// must stop the planner from planning deletes or moves.
    pub complete: bool,
    /// True when the scan was cut short by an offline-class CLI failure
    /// (network unreachable). The tree is partial: offline means "cannot
    /// tell", never "remote is empty".
    pub offline: bool,
}

/// Recursively scan the remote subtree rooted at `remote_root`.
///
/// Listing goes out in breadth-first waves with bounded concurrency: each
/// `list` is a fresh CLI process (~2 s), so scanning large trees serially
/// would take many minutes. All futures are polled in this task (no
/// tokio::spawn, spawned tasks proved unreliable on the app's
/// single-threaded sync runtime).
///
/// Undecryptable names (no `name`) and unsupported node kinds (albums,
/// photos, Docs/Sheets) are skipped with a warning, they are never
/// downloaded and never deleted. Excluded paths are never listed (excluded
/// folders are not descended into) and never appear in the tree.
pub async fn scan_remote<C: DriveCli + Clone>(
    cli: &C,
    remote_root: &RemotePath,
    exclusions: &HashSet<RelPath>,
) -> crate::Result<RemoteScan> {
    use futures::stream::{FuturesUnordered, StreamExt};

    const CONCURRENCY: usize = 4;

    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(CONCURRENCY));
    let mut tree = HashMap::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut frontier: Vec<(RemotePath, RelPath)> = vec![(remote_root.clone(), Vec::new())];
    let mut dirs_scanned: usize = 0;

    while !frontier.is_empty() {
        let mut futures: FuturesUnordered<_> = frontier
            .drain(..)
            .map(|(dir, rel)| {
                let cli = cli.clone();
                let permit = sem.clone().acquire_owned();
                async move {
                    // The semaphore bounds the number of concurrent CLI
                    // processes across the whole wave. Retries happen
                    // inside this future so they keep their permit and run
                    // concurrently with the other listings.
                    let _permit = permit.await;
                    for attempt in 0..4u64 {
                        match cli.list(&dir).await {
                            Ok(children) => return (dir, rel, Ok(children)),
                            Err(e) if e.kind() == Some(CliErrorKind::Throttled) && attempt < 3 => {
                                warn!(
                                    error = %e,
                                    dir = %dir,
                                    attempt = attempt + 1,
                                    "throttled listing, retrying"
                                );
                                tokio::time::sleep(std::time::Duration::from_secs(
                                    2 * (attempt + 1),
                                ))
                                .await;
                            }
                            Err(e) => return (dir, rel, Err(e)),
                        }
                    }
                    unreachable!()
                }
            })
            .collect();
        let mut next_frontier: Vec<(RemotePath, RelPath)> = Vec::new();
        let mut failure = false;
        let mut offline = false;
        while let Some((dir, rel, children)) = futures.next().await {
            dirs_scanned += 1;
            if dirs_scanned % 50 == 0 {
                tracing::info!(
                    dirs = dirs_scanned,
                    nodes = tree.len(),
                    "remote scan progress"
                );
            }
            let children = match children {
                Ok(children) => children,
                Err(e) => {
                    // Any failure makes the scan incomplete, the planner
                    // must not plan deletes or moves from it. Keep draining
                    // the wave so in-flight listings are not dropped.
                    warn!(error = %e, dir = %dir, "remote scan incomplete");
                    failure = true;
                    offline |= e.is_offline();
                    continue;
                }
            };
            for mut node in children {
                if !matches!(node.node_type, NodeType::File | NodeType::Folder) {
                    debug!(uid = %node.uid, "skipping unsupported node kind");
                    continue;
                }
                if node.is_proton_doc() {
                    // Cloud-native Docs/Sheets: no downloadable content,
                    // a download would produce no file and fail the pass.
                    debug!(uid = %node.uid, "skipping proton doc/sheet");
                    continue;
                }
                let Some(name) = node.name.take() else {
                    warn!(uid = %node.uid, "skipping undecryptable node");
                    continue;
                };
                // Names that cannot map to a single local path component
                // (or that would abort path joins) are skipped: they simply
                // never sync. The reserved internal dir name is skipped at
                // the remote root so it cannot collide with our state dir.
                if name.is_empty()
                    || name == "."
                    || name == ".."
                    || name.contains('/')
                    || name.contains('\\')
                    || (rel.is_empty() && name == INTERNAL_DIR)
                {
                    warn!(uid = %node.uid, name = %name, "skipping remote node with unsyncable name");
                    continue;
                }
                if !visited.insert(node.uid.clone()) {
                    continue; // cycle guard
                }
                let mut rel_child = rel.clone();
                rel_child.push(name.clone());
                if is_editor_temp(&name) {
                    // Symmetric with the local scan: a remote `.part` or
                    // swap file never downloads, and never needs a local
                    // counterpart.
                    debug!(rel = ?rel_child, "skipping editor-temp remote node");
                    continue;
                }
                if exclusions.contains(&rel_child) {
                    debug!(rel = ?rel_child, "skipping excluded remote node");
                    continue; // never listed further, never in the tree
                }
                let stat = RemoteStat::from_owned_node(node);
                if stat.is_dir {
                    let child_dir = dir.join(&name)?;
                    next_frontier.push((child_dir, rel_child.clone()));
                }
                tree.insert(rel_child, stat);
            }
        }
        if failure {
            return Ok(RemoteScan {
                tree,
                complete: false,
                offline,
            });
        }
        frontier = next_frontier;
    }

    Ok(RemoteScan {
        tree,
        complete: true,
        offline: false,
    })
}

pub(crate) fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    meta.mtime() * 1000 + meta.mtime_nsec() / 1_000_000
}
