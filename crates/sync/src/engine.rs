//! The sync engine: one reconciliation pass = full local scan + complete
//! remote scan + plan + apply + re-scan + baseline reconcile. The caller
//! (the app service) drives passes on a timer and on watcher hints.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use rusty_drive_core::{CliErrorKind, DriveCli, RemotePath};
use tracing::{debug, warn};

use crate::execute::{Executor, cleanup_staging_dir, ensure_remote_dir};
use crate::model::{BaselineRow, ConflictPolicy, LocalStat, Op, RelPath, RemoteStat};
use crate::plan::{PlanInput, locally_skipped, plan, remote_size, same_remote, stats_agree};
use crate::scan::{scan_local, scan_remote};
use crate::state::StateDb;

#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// The local folder scan succeeded empty while the baseline is
    /// non-empty (and the remote scan was complete). The pass refused to
    /// plan a mass remote deletion; the caller should pause and ask the
    /// user. `Engine::allow_local_emptied_deletions` overrides once.
    LocalEmptied,
    /// A planned op (move or deletion) covers a folder that contains an
    /// excluded subtree. Refused: applying it would move or delete the
    /// excluded content too. The caller should pause and tell the user to
    /// re-include the excluded paths first.
    ExclusionAncestor {
        rel: RelPath,
    },
}

/// True when `rel` is itself excluded or lies under an excluded path.
fn excluded_at(rel: &RelPath, exclusions: &HashSet<RelPath>) -> bool {
    exclusions.contains(rel)
        || (1..rel.len()).any(|i| exclusions.contains(&rel[..i].to_vec()))
}

/// The rel path of the first planned op that would move or delete a folder
/// containing an excluded subtree, if any.
fn ancestor_of_excluded(ops: &[Op], exclusions: &HashSet<RelPath>) -> Option<RelPath> {
    for op in ops {
        let rel: &RelPath = match op {
            Op::TrashRemote { rel, .. }
            | Op::TrashLocal { rel, .. }
            | Op::DeleteLocal { rel, .. }
            | Op::RenameRemote { from: rel, .. }
            | Op::MoveRemote { from: rel, .. }
            | Op::MoveLocal { from: rel, .. } => rel,
            _ => continue,
        };
        if exclusions.iter().any(|e| e.len() > rel.len() && &e[..rel.len()] == rel.as_slice()) {
            return Some(rel.clone());
        }
    }
    None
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
    /// One-shot override for [`Outcome::LocalEmptied`], set via
    /// [`Engine::allow_local_emptied_deletions`].
    allow_local_emptied: bool,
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
        // Leftover per-call staging directories from crashed passes are
        // incomplete downloads; drop them at startup.
        cleanup_staging_dir(&staging_dir);
        Self {
            cli,
            local_root,
            remote_root,
            db,
            policy,
            staging_dir,
            quarantine_dir,
            progress: None,
            allow_local_emptied: false,
        }
    }

    pub fn set_progress(&mut self, tx: crossbeam_channel::Sender<usize>) {
        self.progress = Some(tx);
    }

    /// Allow the next pass to plan normal deletions even when the local
    /// folder scans empty while the baseline is non-empty. The flag resets
    /// after one pass (explicit user confirmation).
    pub fn allow_local_emptied_deletions(&mut self) {
        self.allow_local_emptied = true;
    }

    /// One reconciliation pass. Never panics on sync errors; a failed pass
    /// is simply re-planned on the next one (only verified state is ever
    /// baselined).
    pub async fn reconcile_once(&mut self) -> crate::Result<Outcome> {
        // Consume the one-shot override: it only applies to this pass.
        let allow_local_emptied = std::mem::take(&mut self.allow_local_emptied);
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
        // Exclusions are read per pass from the pair state (the app writes
        // them there); a corrupt value fails closed.
        let exclusions = self.db.exclusions()?;
        tracing::debug!("engine: local scan");
        let local = match scan_local(&self.local_root, &exclusions) {
            Ok(local) => local,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound && !self.local_root.exists() {
                    return Err(crate::Error::LocalRootMissing);
                }
                return Err(e.into());
            }
        };
        tracing::debug!("engine: remote scan ({} local nodes)", local.tree.len());
        let remote = scan_remote(&self.cli, &self.remote_root, &exclusions).await?;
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
        // Load the baseline once per pass; reconciliation and counter
        // updates mutate this in-memory map and write only changes back.
        let mut baseline = self.db.rows()?;
        // Shield excluded rows: they stay in the db but are invisible to
        // the planner and the counters, so exclusion never reads as a
        // deletion and never touches the data on either side.
        baseline.retain(|rel, _| !excluded_at(rel, &exclusions));
        // Un-exclusion: rows that were excluded in the previous pass are
        // visible again. Where the local side is gone (deleted while
        // excluded), the row is dropped: the remote copy is the survivor
        // and re-downloads, it must never be trashed. Dropping is
        // idempotent, so a crashed pass cannot corrupt the transition.
        let previous = self.db.applied_exclusions()?;
        if !previous.is_empty() {
            let to_drop: Vec<RelPath> = baseline
                .keys()
                .filter(|rel| excluded_at(rel, &previous))
                .filter(|rel| {
                    !local.tree.contains_key(*rel) && !locally_skipped(rel, &local.skipped)
                })
                .cloned()
                .collect();
            for rel in to_drop {
                debug!(rel = ?rel, "re-included and locally gone: dropping row, remote survives");
                baseline.remove(&rel);
                self.db.delete_row(&rel)?;
            }
        }
        self.db.set_applied_exclusions(&exclusions)?;

        // Recovery guard: an empty local folder with a non-empty baseline
        // is never mirrored as a mass remote deletion unless the caller
        // explicitly confirmed it for this pass.
        if local.tree.is_empty()
            && local.skipped.is_empty()
            && !baseline.is_empty()
            && remote.complete
            && !remote.tree.is_empty()
            && !allow_local_emptied
        {
            warn!(
                baseline_rows = baseline.len(),
                "engine: local folder is empty; refusing to plan deletions"
            );
            return Ok(Outcome::LocalEmptied);
        }

        let ops = plan(&PlanInput {
            baseline: &baseline,
            local: &local.tree,
            remote: &remote.tree,
            complete_scan: remote.complete,
            policy: self.policy,
            skipped: &local.skipped,
        });

        // A move or deletion of a folder containing an excluded subtree
        // would move or delete the excluded content too (the CLI's ops are
        // recursive). Refuse and let the caller pause with a message.
        if let Some(rel) = ancestor_of_excluded(&ops, &exclusions) {
            warn!(rel = ?rel, "planned op covers an excluded subtree; refusing");
            return Ok(Outcome::ExclusionAncestor { rel });
        }

        if ops.is_empty() {
            let mut confirm_soon = false;
            if remote.complete {
                confirm_soon = self.update_missing_counters(
                    &mut baseline,
                    &local.tree,
                    &local.skipped,
                    &remote.tree,
                )? > 0;
                // Identical no-row pairs (initial sync where both sides
                // already match) are baselined so their first later edit
                // is a normal one-sided change, not a conflict.
                baseline_identical_pairs(&mut self.db, &mut baseline, &local.tree, &remote.tree)?;
            }
            return Ok(Outcome::Idle {
                confirm_soon,
                incomplete: !remote.complete,
            });
        }

        debug!(ops = ops.len(), "reconcile");
        let (apply_result, applied) = {
            let executor = Executor {
                cli: &self.cli,
                local_root: &self.local_root,
                remote_root: &self.remote_root,
                staging_dir: &self.staging_dir,
                quarantine_dir: &self.quarantine_dir,
            };
            executor
                .apply_with_progress(&ops, self.progress.as_ref())
                .await
        };
        if let Err(e) = apply_result {
            // Reconcile the fully applied prefix before propagating the
            // error, so the next pass does not misclassify completed ops
            // as conflicts.
            if !applied.is_empty() {
                self.reconcile_applied_prefix(&applied, &mut baseline).await;
            }
            return Err(e);
        }

        // Re-scan and baseline only what actually verified.
        let local_after = scan_local(&self.local_root, &exclusions)?;
        let remote_after = scan_remote(&self.cli, &self.remote_root, &exclusions).await?;
        let local_writes = has_local_writes(&ops);
        if remote_after.offline || !remote_after.complete {
            // Post-op verification could not be done: leave the baseline
            // untouched and report unsettled (re-planned next pass).
            warn!("post-op remote scan incomplete; baseline not reconciled");
            return Ok(Outcome::Applied {
                ops: ops.len(),
                settled: false,
                local_writes,
            });
        }
        reconcile_baseline(
            &mut self.db,
            &mut baseline,
            &ops,
            &remote.tree,
            &local_after.tree,
            &remote_after.tree,
        )?;
        self.update_missing_counters(
            &mut baseline,
            &local_after.tree,
            &local_after.skipped,
            &remote_after.tree,
        )?;
        // Settled = the freshly reconciled baseline produces no further
        // ops against the just-verified scans (pure CPU re-plan).
        let settled = remote_after.complete
            && plan(&PlanInput {
                baseline: &baseline,
                local: &local_after.tree,
                remote: &remote_after.tree,
                complete_scan: remote_after.complete,
                policy: self.policy,
                skipped: &local_after.skipped,
            })
            .is_empty();

        Ok(Outcome::Applied {
            ops: ops.len(),
            settled,
            local_writes,
        })
    }

    /// Best-effort reconciliation of a fully applied op prefix after a
    /// later op in the batch failed. Failures here are only logged: the
    /// original apply error is propagated by the caller.
    async fn reconcile_applied_prefix(
        &mut self,
        applied: &[Op],
        baseline: &mut HashMap<RelPath, BaselineRow>,
    ) {
        let Ok(exclusions) = self.db.exclusions() else {
            warn!("post-failure exclusions unreadable; applied ops stay unbaselined");
            return;
        };
        let local_after = match scan_local(&self.local_root, &exclusions) {
            Ok(local) => local,
            Err(e) => {
                warn!(error = %e, "post-failure local scan failed; applied ops stay unbaselined");
                return;
            }
        };
        let remote_after = match scan_remote(&self.cli, &self.remote_root, &exclusions).await {
            Ok(remote) => remote,
            Err(e) => {
                warn!(error = %e, "post-failure remote scan failed; applied ops stay unbaselined");
                return;
            }
        };
        if remote_after.offline || !remote_after.complete {
            warn!("post-failure remote scan incomplete; applied ops stay unbaselined");
            return;
        }
        let no_pre_remote: HashMap<RelPath, RemoteStat> = HashMap::new();
        if let Err(e) = reconcile_baseline(
            &mut self.db,
            baseline,
            applied,
            &no_pre_remote,
            &local_after.tree,
            &remote_after.tree,
        ) {
            warn!(error = %e, "failed to reconcile applied op prefix");
        }
    }

    /// Make sure the actual remote sync root exists, creating missing
    /// folders along the way (defensive: the setup UI already creates it,
    /// but the engine must never upload into a nonexistent parent). Only
    /// paths under the user's own `/my-files` tree can be created; other
    /// section roots (e.g. `/shared-with-me/...`) must already exist.
    async fn ensure_remote_root(&self) -> crate::Result<()> {
        match self.cli.info(&self.remote_root).await {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == Some(CliErrorKind::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
        let segments = self.remote_root.segments();
        let root_segments = RemotePath::root().segments();
        let under_my_files = segments.len() > root_segments.len()
            && segments[..root_segments.len()] == root_segments[..];
        if !under_my_files {
            return Err(crate::Error::Other(format!(
                "remote folder does not exist: {}",
                self.remote_root
            )));
        }
        let base = RemotePath::root();
        let tail = &segments[root_segments.len()..];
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
        rows: &mut HashMap<RelPath, BaselineRow>,
        local: &HashMap<RelPath, LocalStat>,
        skipped: &HashSet<RelPath>,
        remote: &HashMap<RelPath, RemoteStat>,
    ) -> crate::Result<usize> {
        let rels: Vec<RelPath> = rows.keys().cloned().collect();
        let mut bumped = 0usize;
        let mut removed: Vec<RelPath> = Vec::new();
        self.db.transaction(|db| {
            for rel in &rels {
                let Some(row) = rows.get_mut(rel) else {
                    continue;
                };
                if remote.contains_key(rel) {
                    if row.remote_missing != 0 {
                        db.reset_remote_missing(rel)?;
                        row.remote_missing = 0;
                    }
                } else if !local.contains_key(rel) && !locally_skipped(rel, skipped) {
                    db.delete_row(rel)?;
                    removed.push(rel.clone());
                } else {
                    db.bump_remote_missing(rel)?;
                    row.remote_missing += 1;
                    bumped += 1;
                }
            }
            Ok(())
        })?;
        for rel in removed {
            rows.remove(&rel);
        }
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
/// re-planned next pass. Also baselines identical no-row pairs that were
/// present on both sides (initial-sync pairs).
///
/// `pre_remote` is the remote scan the batch was planned from (an empty
/// map when reconciling a failed batch's applied prefix, where the
/// pre-op state is unknown: downloads there stay unbaselined and are
/// re-planned safely).
fn reconcile_baseline(
    db: &mut StateDb,
    rows: &mut HashMap<RelPath, BaselineRow>,
    ops: &[Op],
    pre_remote: &HashMap<RelPath, RemoteStat>,
    local: &HashMap<RelPath, LocalStat>,
    remote: &HashMap<RelPath, RemoteStat>,
) -> crate::Result<()> {
    // One transaction: ops apply to the in-memory map and only the final
    // diff is written back (a failure midway rolls back every write).
    db.transaction(|db| {
        let mut dirty: HashSet<RelPath> = HashSet::new();
        let mut removed: HashSet<RelPath> = HashSet::new();
        for op in ops {
            match op {
                Op::CreateRemoteDir { rel } | Op::CreateLocalDir { rel } => {
                    if let (Some(l), Some(r)) = (local.get(rel), remote.get(rel)) {
                        if stats_agree(l, r) {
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
                            debug!(
                                rel = ?rel,
                                op = %op,
                                "post-op local and remote stats disagree; will re-plan"
                            );
                        }
                    } else {
                        debug!(rel = ?rel, op = %op, "op did not verify; will re-plan");
                    }
                }
                // Uploads: the two sides hold identical content after a
                // verified upload, so the row baselines when the remote
                // reports the same plaintext size the local file has.
                // Timestamps cannot verify this: the server-side stamp is
                // the upload moment, and the claimed source mtime is set
                // at node creation and preserved across revisions, so
                // neither ever equals the local mtime on a later upload.
                Op::UploadFile { rel } => {
                    if let (Some(l), Some(r)) = (local.get(rel), remote.get(rel)) {
                        if crate::model::RemoteStat::upload_agrees(l, r) {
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
                            debug!(
                                rel = ?rel,
                                op = %op,
                                "uploaded size does not match the local file; will re-plan"
                            );
                        }
                    } else {
                        debug!(rel = ?rel, op = %op, "upload did not verify; will re-plan");
                    }
                }
                Op::DownloadFile { rel, .. } => {
                    // Downloads: the local file holds exactly the remote
                    // content when the remote fingerprint did not change
                    // between the pre-download and post-download scans.
                    // Never compare the local mtime against the remote
                    // stamp: the CLI writes the file with its own notion
                    // of the mtime (write time, source time, or stamp),
                    // and a mismatch there reads as a phantom both-changed
                    // next pass, spawning endless conflict copies.
                    let Some(l) = local.get(rel) else {
                        debug!(rel = ?rel, op = %op, "download did not verify; will re-plan");
                        continue;
                    };
                    let Some(r) = remote.get(rel) else {
                        debug!(rel = ?rel, op = %op, "download did not verify; will re-plan");
                        continue;
                    };
                    // The plaintext size must still match: a corrupted or
                    // truncated download must never be frozen as synced.
                    let unchanged = pre_remote
                        .get(rel)
                        .is_some_and(|pre| same_remote(pre, r))
                        && l.size == remote_size(r);
                    if unchanged {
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
                        debug!(
                            rel = ?rel,
                            op = %op,
                            "remote changed during the download; will re-plan"
                        );
                    }
                }
                Op::DownloadAs { to, .. } => {
                    // Both sides hold the copy after the follow-up upload;
                    // the follow-up UploadFile op baselines the row via
                    // the claimed-source gate.
                    if let (Some(l), Some(r)) = (local.get(to), remote.get(to)) {
                        if stats_agree(l, r) {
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
                        } else {
                            debug!(
                                rel = ?to,
                                op = %op,
                                "post-op conflict copy stats disagree; will re-plan"
                            );
                        }
                    }
                }
                Op::RenameRemote { from, to, .. }
                | Op::MoveRemote { from, to, .. }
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
        // Baseline-only pairs: identical no-row pairs present on both
        // sides become baseline rows in the same transaction.
        let mut new_rows: Vec<BaselineRow> = Vec::new();
        for (rel, l) in local {
            if rows.contains_key(rel) {
                continue;
            }
            if let Some(r) = remote.get(rel) {
                if stats_agree(l, r) {
                    new_rows.push(BaselineRow {
                        rel: rel.clone(),
                        local: l.clone(),
                        remote: r.clone(),
                        remote_missing: 0,
                    });
                }
            }
        }
        for row in new_rows {
            dirty.insert(row.rel.clone());
            rows.insert(row.rel.clone(), row);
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

/// Baseline identical no-row pairs found on an idle pass (initial sync
/// where both sides already match): write rows so their first later edit
/// is a plain one-sided change instead of a conflict.
fn baseline_identical_pairs(
    db: &mut StateDb,
    rows: &mut HashMap<RelPath, BaselineRow>,
    local: &HashMap<RelPath, LocalStat>,
    remote: &HashMap<RelPath, RemoteStat>,
) -> crate::Result<usize> {
    let mut new_rows: Vec<BaselineRow> = Vec::new();
    for (rel, l) in local {
        if rows.contains_key(rel) {
            continue;
        }
        let Some(r) = remote.get(rel) else {
            continue;
        };
        if stats_agree(l, r) {
            new_rows.push(BaselineRow {
                rel: rel.clone(),
                local: l.clone(),
                remote: r.clone(),
                remote_missing: 0,
            });
        }
    }
    if new_rows.is_empty() {
        return Ok(0);
    }
    let count = new_rows.len();
    db.transaction(|db| {
        for row in &new_rows {
            db.upsert_row(row)?;
        }
        Ok(())
    })?;
    for row in new_rows {
        rows.insert(row.rel.clone(), row);
    }
    Ok(count)
}
