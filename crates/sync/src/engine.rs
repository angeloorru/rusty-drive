//! The sync engine: one reconciliation pass = full local scan + complete
//! remote scan + plan + apply + re-scan + baseline reconcile. The caller
//! (the app service) drives passes on a timer and on watcher hints.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use rusty_drive_core::{DriveCli, RemotePath};
use tracing::{debug, warn};

use crate::execute::{ensure_remote_dir, Executor};
use crate::model::{BaselineRow, ConflictPolicy, LocalStat, Op, RelPath, RemoteStat};
use crate::plan::{PlanInput, plan};
use crate::scan::{scan_local, scan_remote};
use crate::state::StateDb;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing to do. `confirm_soon` is true when a potential remote
    /// deletion was just detected (a remote-missing counter bumped): the
    /// caller should re-scan shortly to reach the confirmation instead of
    /// waiting out the full idle interval. `incomplete` is true when the
    /// remote scan finished partially (transient listing failure): the
    /// caller should warn instead of claiming "up to date".
    Idle {
        confirm_soon: bool,
        incomplete: bool,
    },
    /// Applied N operations.
    Applied {
        ops: usize,
        /// True when the post-apply scans and baseline reconcile verified
        /// the whole batch: the state is settled ("up to date" as of this
        /// instant) and no retry pass is needed.
        settled: bool,
        /// True when the batch wrote into the local tree (downloads,
        /// local renames/trashes): the watcher will emit an echo, so the
        /// caller should confirm with one more pass instead of trusting
        /// `settled` alone.
        local_writes: bool,
    },
    /// The remote is unreachable (offline-class CLI failure). Nothing was
    /// planned or applied: the remote state cannot be trusted.
    Offline,
}

pub struct Engine<C: DriveCli> {
    pub cli: C,
    pub local_root: PathBuf,
    pub remote_root: RemotePath,
    pub db: StateDb,
    pub policy: ConflictPolicy,
    /// Temporary download area (outside the sync root).
    pub staging_dir: PathBuf,
    /// Fallback trash when the XDG trash is unavailable.
    pub quarantine_dir: PathBuf,
    /// Optional progress channel: receives the number of applied ops so
    /// far during a pass.
    pub progress: Option<crossbeam_channel::Sender<usize>>,
}

impl<C: DriveCli + Clone> Engine<C> {
    pub fn new(
        cli: C,
        local_root: PathBuf,
        remote_root: RemotePath,
        db: StateDb,
        policy: ConflictPolicy,
        staging_dir: PathBuf,
        quarantine_dir: PathBuf,
    ) -> Self {
        Self {
            cli,
            local_root,
            remote_root,
            db,
            policy,
            staging_dir,
            quarantine_dir,
            progress: None,
        }
    }

    pub fn set_progress(&mut self, tx: crossbeam_channel::Sender<usize>) {
        self.progress = Some(tx);
    }

    /// One reconciliation pass. Never panics on sync errors; a failed pass
    /// is simply re-planned on the next one (only verified state is ever
    /// baselined).
    pub async fn reconcile_once(&mut self) -> crate::Result<Outcome> {
        tracing::debug!("engine: ensure remote root");
        // A deeper remote root probes with `info` calls; an offline failure
        // there means the remote is unreachable, not an error to retry as
        // a mutation.
        if let Err(e) = self.ensure_remote_root().await {
            if e.is_offline() {
                warn!(error = %e, "engine: remote unreachable; pass skipped");
                return Ok(Outcome::Offline);
            }
            return Err(e);
        }
        tracing::debug!("engine: local scan");
        let local = scan_local(&self.local_root)?;
        tracing::debug!("engine: remote scan ({} local nodes)", local.len());
        let remote = scan_remote(&self.cli, &self.remote_root).await?;
        if remote.offline {
            // The tree is partial: "cannot tell" what the remote holds, so
            // never plan (an empty partial tree would otherwise read as
            // "remote is empty" and could claim "up to date").
            warn!("engine: remote unreachable; pass skipped");
            return Ok(Outcome::Offline);
        }
        tracing::info!(
            "engine: baseline + plan ({} remote nodes)",
            remote.tree.len()
        );
        let baseline = self.db.rows()?;

        let ops = plan(&PlanInput {
            baseline: &baseline,
            local: &local,
            remote: &remote.tree,
            complete_scan: remote.complete,
            policy: self.policy,
        });

        if ops.is_empty() {
            let mut confirm_soon = false;
            if remote.complete {
                confirm_soon =
                    self.update_missing_counters(&baseline, &local, &remote.tree)? > 0;
            }
            return Ok(Outcome::Idle {
                confirm_soon,
                incomplete: !remote.complete,
            });
        }

        debug!(ops = ops.len(), "reconcile");
        {
            let executor = Executor {
                cli: &self.cli,
                local_root: &self.local_root,
                remote_root: &self.remote_root,
                staging_dir: &self.staging_dir,
                quarantine_dir: &self.quarantine_dir,
            };
            executor
                .apply_with_progress(&ops, self.progress.as_ref())
                .await?;
        }

        // Re-scan and baseline only what actually verified.
        let local_after = scan_local(&self.local_root)?;
        let remote_after = scan_remote(&self.cli, &self.remote_root).await?;
        let local_writes = has_local_writes(&ops);
        reconcile_baseline(&mut self.db, &ops, &local_after, &remote_after.tree)?;
        if remote_after.complete {
            let rows = self.db.rows()?;
            let _ = self.update_missing_counters(&rows, &local_after, &remote_after.tree)?;
        } else {
            warn!("post-op remote scan incomplete; counters not updated");
        }
        // Settled = the freshly reconciled baseline produces no further
        // ops against the just-verified scans (pure CPU re-plan).
        let rows = self.db.rows()?;
        let settled = plan(&PlanInput {
            baseline: &rows,
            local: &local_after,
            remote: &remote_after.tree,
            complete_scan: remote_after.complete,
            policy: self.policy,
        })
        .is_empty();

        Ok(Outcome::Applied {
            ops: ops.len(),
            settled,
            local_writes,
        })
    }

    /// Make sure the remote sync root exists, creating missing folders
    /// along the way (defensive: the setup UI already creates it, but the
    /// engine must never upload into a nonexistent parent).
    async fn ensure_remote_root(&self) -> crate::Result<()> {
        let segments = self.remote_root.segments();
        let base =
            RemotePath::parse(RemotePath::ROOT).map_err(|e| crate::Error::Path(e.to_string()))?;
        let tail = segments.get(1..).unwrap_or(&[]);
        let _ = ensure_remote_dir(&self.cli, &base, tail).await?;
        Ok(())
    }

    /// Bump the remote-missing counter of every baseline row whose remote
    /// side was absent from this complete scan; reset it when present.
    /// Rows whose local side is gone too (both-deleted) are pruned instead
    /// of bumping forever, so they cannot keep `confirm_soon` permanently
    /// true. A clean idle pass performs no writes at all (counters already
    /// 0); the rare flips commit in one transaction instead of one
    /// autocommit UPDATE per row. Returns the number of counters bumped
    /// (potential remote deletions seen for the first time).
    fn update_missing_counters(
        &mut self,
        rows: &HashMap<RelPath, BaselineRow>,
        local: &HashMap<RelPath, LocalStat>,
        remote: &HashMap<RelPath, RemoteStat>,
    ) -> crate::Result<usize> {
        let mut bumped = 0usize;
        self.db.transaction(|db| {
            for (rel, row) in rows {
                if remote.contains_key(rel) {
                    if row.remote_missing != 0 {
                        db.reset_remote_missing(rel)?;
                    }
                } else if !local.contains_key(rel) {
                    db.delete_row(rel)?;
                } else {
                    db.bump_remote_missing(rel)?;
                    bumped += 1;
                }
            }
            Ok(())
        })?;
        Ok(bumped)
    }
}

/// True when any op in the batch writes into the local tree (downloads,
/// local renames/trashes/deletes). Such writes trigger watcher echoes, so
/// a settled-looking result still deserves a confirm pass.
fn has_local_writes(ops: &[Op]) -> bool {
    ops.iter().any(|op| {
        matches!(
            op,
            Op::CreateLocalDir { .. }
                | Op::DownloadFile { .. }
                | Op::DownloadAs { .. }
                | Op::MoveLocal { .. }
                | Op::TrashLocal { .. }
                | Op::DeleteLocal { .. }
        )
    })
}

/// Baseline reconciliation after an applied batch: rows are created only
/// when both post-op scans agree, moved rows are rewritten, and trashed
/// rows are dropped. Anything that did not verify stays untouched and is
/// re-planned next pass.
fn reconcile_baseline(
    db: &mut StateDb,
    ops: &[Op],
    local: &HashMap<RelPath, LocalStat>,
    remote: &HashMap<RelPath, RemoteStat>,
) -> crate::Result<()> {
    // One transaction, one baseline read: ops apply to the in-memory map
    // and only the final diff is written back (a failure midway rolls back
    // every write). A local folder delete emits one op per child, so
    // rereading and rewriting the whole table per op was quadratic.
    db.transaction(|db| {
        let mut rows = db.rows()?;
        let mut dirty: HashSet<RelPath> = HashSet::new();
        let mut removed: HashSet<RelPath> = HashSet::new();
        for op in ops {
            match op {
                Op::CreateRemoteDir { rel }
                | Op::CreateLocalDir { rel }
                | Op::UploadFile { rel }
                | Op::DownloadFile { rel, .. } => {
                    if let (Some(l), Some(r)) = (local.get(rel), remote.get(rel)) {
                        rows.insert(
                            rel.clone(),
                            BaselineRow {
                                rel: rel.clone(),
                                local: l.clone(),
                                remote: r.clone(),
                                remote_missing: 0,
                            },
                        );
                        dirty.insert(rel.clone());
                    } else {
                        debug!(rel = ?rel, op = %op, "op did not verify; will re-plan");
                    }
                }
                Op::DownloadAs { to, .. } => {
                    // Both sides hold the copy after the follow-up upload.
                    if let (Some(l), Some(r)) = (local.get(to), remote.get(to)) {
                        rows.insert(
                            to.clone(),
                            BaselineRow {
                                rel: to.clone(),
                                local: l.clone(),
                                remote: r.clone(),
                                remote_missing: 0,
                            },
                        );
                        dirty.insert(to.clone());
                    }
                }
                Op::RenameRemote { from, to }
                | Op::MoveRemote { from, to }
                | Op::MoveLocal { from, to, .. } => {
                    let moved: Vec<(RelPath, BaselineRow)> = rows
                        .iter()
                        .filter(|(rel, _)| *rel == from || rel.starts_with(from))
                        .map(|(rel, row)| (rel.clone(), row.clone()))
                        .collect();
                    for (rel, mut row) in moved {
                        rows.remove(&rel);
                        removed.insert(rel.clone());
                        let suffix = &rel[from.len()..];
                        let new_rel: RelPath = to.iter().chain(suffix).cloned().collect();
                        row.rel = new_rel.clone();
                        rows.insert(new_rel.clone(), row);
                        dirty.insert(new_rel);
                    }
                }
                Op::TrashRemote { rel, .. }
                | Op::TrashLocal { rel, .. }
                | Op::DeleteLocal { rel, .. } => {
                    let gone: Vec<RelPath> = rows
                        .keys()
                        .filter(|r| *r == rel || r.starts_with(rel))
                        .cloned()
                        .collect();
                    for r in gone {
                        rows.remove(&r);
                        removed.insert(r);
                    }
                }
            }
        }
        for rel in removed {
            if !rows.contains_key(&rel) {
                db.delete_row(&rel)?;
            }
        }
        for rel in dirty {
            if let Some(row) = rows.get(&rel) {
                db.upsert_row(row)?;
            }
        }
        Ok(())
    })?;
    Ok(())
}
