//! Tree scans: the complete local tree and the complete remote tree.
//!
//! The planner only ever sees **complete** scans; a partial remote scan
//! must never be handed to it (its `complete_scan` gate is the backstop).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use proton_drive_core::{DriveCli, NodeType, RemotePath};
use tracing::{debug, warn};

use crate::model::{LocalStat, RelPath, RemoteStat};

/// Internal state directory name inside the local root (never synced).
pub const INTERNAL_DIR: &str = ".pdw-tmp";

/// Recursively scan the local root. Symlinks are not followed.
pub fn scan_local(root: &Path) -> std::io::Result<HashMap<RelPath, LocalStat>> {
    let mut out = HashMap::new();
    let mut stack: Vec<(PathBuf, RelPath)> = vec![(root.to_path_buf(), Vec::new())];
    while let Some((dir, rel)) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                debug!(path = %entry.path().display(), "skipping non-UTF-8 name");
                continue;
            };
            if rel.is_empty() && name == INTERNAL_DIR {
                continue; // the state dir
            }
            let meta = entry.metadata()?;
            let mut rel_child = rel.clone();
            rel_child.push(name.to_owned());
            if meta.is_dir() {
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
            }
        }
    }
    Ok(out)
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

/// Offline-class failure: the CLI reported a network error, or it hung
/// until the command timeout (blackholed network: no RST, no refused).
fn is_offline(e: &proton_drive_core::Error) -> bool {
    e.kind() == Some(proton_drive_core::CliErrorKind::Offline)
        || matches!(e, proton_drive_core::Error::Timeout)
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
/// downloaded and never deleted.
pub async fn scan_remote<C: DriveCli + Clone>(
    cli: &C,
    remote_root: &RemotePath,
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
                    // processes across the whole wave.
                    let _permit = permit.await;
                    let children = cli.list(&dir).await;
                    (dir, rel, children)
                }
            })
            .collect();
        let mut next_frontier: Vec<(RemotePath, RelPath)> = Vec::new();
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
                    // Retry throttled listings a few times with backoff
                    // (parallel scans trip Proton's rate limits); any
                    // other failure makes the scan incomplete, the
                    // planner must not plan deletes or moves from it.
                    if e.kind() == Some(proton_drive_core::CliErrorKind::Throttled) {
                        let mut ok = None;
                        let mut offline = is_offline(&e);
                        for attempt in 0..3u64 {
                            tokio::time::sleep(std::time::Duration::from_secs(2 * (attempt + 1)))
                                .await;
                            match cli.list(&dir).await {
                                Ok(children) => {
                                    ok = Some(children);
                                    break;
                                }
                                Err(e2) => {
                                    offline |= is_offline(&e2);
                                    warn!(
                                        error = %e2,
                                        dir = %dir,
                                        attempt = attempt + 1,
                                        "throttled listing, retrying"
                                    );
                                }
                            }
                        }
                        match ok {
                            Some(children) => children,
                            None => {
                                warn!(error = %e, dir = %dir, "remote scan incomplete after retries");
                                return Ok(RemoteScan {
                                    tree,
                                    complete: false,
                                    offline,
                                });
                            }
                        }
                    } else {
                        warn!(error = %e, dir = %dir, "remote scan incomplete");
                        return Ok(RemoteScan {
                            tree,
                            complete: false,
                            offline: is_offline(&e),
                        });
                    }
                }
            };
            for node in children {
                if !matches!(node.node_type, NodeType::File | NodeType::Folder) {
                    debug!(uid = %node.uid, "skipping unsupported node kind");
                    continue;
                }
                if !visited.insert(node.uid.clone()) {
                    continue; // cycle guard
                }
                let Some(name) = node.name.clone() else {
                    warn!(uid = %node.uid, "skipping undecryptable node");
                    continue;
                };
                let mut rel_child = rel.clone();
                rel_child.push(name.clone());
                let stat = RemoteStat::from_node(&node);
                if stat.is_dir {
                    let child_dir = dir.join(&name)?;
                    next_frontier.push((child_dir, rel_child.clone()));
                }
                tree.insert(rel_child, stat);
            }
        }
        frontier = next_frontier;
    }

    Ok(RemoteScan {
        tree,
        complete: true,
        offline: false,
    })
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    meta.mtime() * 1000 + meta.mtime_nsec() / 1_000_000
}
