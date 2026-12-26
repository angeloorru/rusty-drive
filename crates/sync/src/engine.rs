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
    ExclusionAncestor { rel: RelPath },
}

/// True when `rel` is itself excluded or lies under an excluded path.
fn excluded_at(rel: &RelPath, exclusions: &HashSet<RelPath>) -> bool {
    exclusions.contains(rel) || (1..rel.len()).any(|i| exclusions.contains(&rel[..i].to_vec()))
}

/// The un-exclusion survivor rule: drop baseline rows that were excluded
/// in the previous pass and whose local side is now gone, plus
/// locally-missing ancestor rows of a previous exclusion (their subtree
/// re-downloads too; a recursive trash would wipe excluded and hidden
/// descendants along with it). Dropping is idempotent, so a crashed pass
/// cannot corrupt the transition.
fn drop_reincluded_rows(
    db: &mut StateDb,
    baseline: &mut HashMap<RelPath, BaselineRow>,
    previous: &HashSet<RelPath>,
    local: &HashMap<RelPath, LocalStat>,
    skipped: &HashSet<RelPath>,
) -> crate::Result<()> {
    if previous.is_empty() {
        return Ok(());
    }
    let to_drop: Vec<RelPath> = baseline
        .keys()
        .filter(|rel| {
            excluded_at(rel, previous)
                || (!local.contains_key(*rel)
                    && !locally_skipped(rel, skipped)
                    && previous
                        .iter()
                        .any(|e| e.len() > rel.len() && &e[..rel.len()] == rel.as_slice()))
        })
        .filter(|rel| !local.contains_key(*rel) && !locally_skipped(rel, skipped))
        .cloned()
        .collect();
    for rel in to_drop {
        debug!(rel = ?rel, "re-included and locally gone: dropping row, remote survives");
        baseline.remove(&rel);
        db.delete_row(&rel)?;
    }
    Ok(())
}

/// The rel path of the first planned op whose scope covers an excluded
/// subtree, if any. Every op kind is checked on every path it touches:
/// recursive moves and deletions would drag the excluded content along,
/// and a folder download into a conflict copy would pull it into sync
/// under a new name.
fn op_covering_exclusion(ops: &[Op], exclusions: &HashSet<RelPath>) -> Option<RelPath> {
    for op in ops {
        let paths: [&RelPath; 2] = match op {
            Op::CreateRemoteDir { rel } | Op::CreateLocalDir { rel } => [rel, rel],
            Op::UploadFile { rel } | Op::DownloadFile { rel, .. } => [rel, rel],
            Op::DownloadAs { from, to, .. } => [from, to],
            Op::RenameRemote { from, to, .. } | Op::MoveRemote { from, to, .. } => [from, to],
            Op::MoveLocal { from, to, .. } => [from, to],
            Op::TrashRemote { rel, .. }
            | Op::TrashLocal { rel, .. }
            | Op::DeleteLocal { rel, .. } => [rel, rel],
        };
        for rel in paths {
            if exclusions
                .iter()
                .any(|e| e.len() > rel.len() && &e[..rel.len()] == rel.as_slice())
            {
                return Some(rel.clone());
            }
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
        // Exclusions are read per pass from the pair state (the app writes
        // them there); a corrupt value fails closed. `previous` is what
        // the last pass actually ran with, captured BEFORE the applied
        // write below. Record the snapshot as applied immediately: an
        // offline or otherwise aborted pass must still remember which
        // exclusions were active, or a later un-exclusion could not tell
        // the subtree was ever excluded.
        let previous = self.db.applied_exclusions()?;
        let exclusions = self.db.exclusions()?;
        self.db.set_applied_exclusions(&exclusions)?;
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
        drop_reincluded_rows(
            &mut self.db,
            &mut baseline,
            &previous,
            &local.tree,
            &local.skipped,
        )?;

        // Recovery guard: the local folder has no visible synced content
        // left (skipped entries may still exist: excluded subtrees, temp
        // files) while the baseline still has visible rows and the remote
        // side has content. Never mirror that as a mass remote deletion
        // unless the caller explicitly confirmed it for this pass.
        if local.tree.is_empty()
            && !baseline.is_empty()
            && baseline
                .keys()
                .any(|rel| !locally_skipped(rel, &local.skipped))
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
            excluded: &exclusions,
        });

        // Exclusions changed while this pass was scanning (the app wrote
        // them from another thread): the plan above used a stale snapshot.
        // Abort before applying anything and let the next pass re-plan
        // with the fresh set.
        if self.db.exclusions()? != exclusions {
            debug!("exclusions changed during the pass; re-planning next pass");
            return Ok(Outcome::Idle {
                confirm_soon: true,
                incomplete: false,
            });
        }

        // Any op whose scope covers an excluded subtree (moves, recursive
        // deletions, folder downloads of a dir with excluded children)
        // would drag the excluded content along. Refuse and let the
        // caller pause with a message.
        if let Some(rel) = op_covering_exclusion(&ops, &exclusions) {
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
        let (apply_result, applied, written): (
            crate::Result<()>,
            Vec<Op>,
            HashMap<RelPath, LocalStat>,
        ) = {
            let executor = Executor {
                cli: &self.cli,
                local_root: &self.local_root,
                remote_root: &self.remote_root,
                staging_dir: &self.staging_dir,
                quarantine_dir: &self.quarantine_dir,
            };
            let (result, applied, written) = executor
                .apply_with_progress(&ops, self.progress.as_ref())
                .await;
            (result, applied, written.into_iter().collect())
        };
        if let Err(e) = apply_result {
            // Reconcile the fully applied prefix before propagating the
            // error, so the next pass does not misclassify completed ops
            // as conflicts.
            if !applied.is_empty() {
                self.reconcile_applied_prefix(&applied, &written, &remote.tree, &mut baseline)
                    .await;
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
            &ReconcileInput {
                pre_local: &local.tree,
                pre_remote: &remote.tree,
                written: &written,
                local: &local_after.tree,
                remote: &remote_after.tree,
            },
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
                excluded: &exclusions,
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
        written: &HashMap<RelPath, LocalStat>,
        pre_remote: &HashMap<RelPath, RemoteStat>,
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
        // The pre-op local state is unknown here (the prefix's ops were
        // planned from a scan that is gone); upload rows that the prefix
        // contains stay unbaselined and are re-planned safely.
        let no_pre_local: HashMap<RelPath, LocalStat> = HashMap::new();
        if let Err(e) = reconcile_baseline(
            &mut self.db,
            baseline,
            applied,
            &ReconcileInput {
                pre_local: &no_pre_local,
                pre_remote,
                written,
                local: &local_after.tree,
                remote: &remote_after.tree,
            },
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
                // Editor-temp rows are frozen: the scans never see such
                // files anymore (local and remote), so a missing remote
                // side must not bump the counter (that would keep the
                // pair in a 2 s confirm-forever loop).
                if rel
                    .last()
                    .is_some_and(|name| crate::scan::is_editor_temp(name))
                {
                    continue;
                }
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
/// The four scans (plus the executor's written-file stats) that
/// [`reconcile_baseline`] verifies transfers against.
struct ReconcileInput<'a> {
    /// The scans the batch was planned from.
    pre_local: &'a HashMap<RelPath, LocalStat>,
    pre_remote: &'a HashMap<RelPath, RemoteStat>,
    /// The exact stat of each file the executor wrote (or read, for
    /// uploads) while applying.
    written: &'a HashMap<RelPath, LocalStat>,
    /// The post-op scans.
    local: &'a HashMap<RelPath, LocalStat>,
    remote: &'a HashMap<RelPath, RemoteStat>,
}

/// Baseline reconciliation after an applied batch. Transfers baseline
/// only when the post-op local file still matches what the transfer
/// touched: a user edit racing the batch must never be frozen as
/// synchronized. (The failed-batch prefix path passes an empty
/// `pre_local`, so plain upload rows there stay unbaselined and are
/// re-planned safely.)
fn reconcile_baseline(
    db: &mut StateDb,
    rows: &mut HashMap<RelPath, BaselineRow>,
    ops: &[Op],
    input: &ReconcileInput,
) -> crate::Result<()> {
    // One transaction: ops apply to the in-memory map and only the final
    // diff is written back (a failure midway rolls back every write).
    db.transaction(|db| {
        let mut dirty: HashSet<RelPath> = HashSet::new();
        let mut removed: HashSet<RelPath> = HashSet::new();
        for op in ops {
            match op {
                Op::CreateRemoteDir { rel } | Op::CreateLocalDir { rel } => {
                    if let (Some(l), Some(r)) = (input.local.get(rel), input.remote.get(rel)) {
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
                // reports the same plaintext size the local file has AND
                // the local file is still exactly what the upload read
                // (a save racing the batch must not be frozen as synced).
                // Timestamps cannot verify against the remote: the
                // server-side stamp is the upload moment, and the claimed
                // source mtime is set at node creation and preserved
                // across revisions, so neither ever equals the local
                // mtime on a later upload.
                Op::UploadFile { rel } => {
                    let Some(l) = input.local.get(rel) else {
                        debug!(rel = ?rel, op = %op, "upload did not verify; will re-plan");
                        continue;
                    };
                    let Some(r) = input.remote.get(rel) else {
                        debug!(rel = ?rel, op = %op, "upload did not verify; will re-plan");
                        continue;
                    };
                    // The stat the upload read: the pre-op scan stat, or
                    // the executor-written stat for conflict copies.
                    let read_stat = input.written.get(rel).or_else(|| input.pre_local.get(rel));
                    if Some(l) != read_stat {
                        debug!(
                            rel = ?rel,
                            op = %op,
                            "local file changed while the upload ran; will re-plan"
                        );
                        continue;
                    }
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
                    let Some(l) = input.local.get(rel) else {
                        debug!(rel = ?rel, op = %op, "download did not verify; will re-plan");
                        continue;
                    };
                    let Some(r) = input.remote.get(rel) else {
                        debug!(rel = ?rel, op = %op, "download did not verify; will re-plan");
                        continue;
                    };
                    // The local file must still be exactly what the
                    // executor wrote (an edit racing the batch must not
                    // be frozen as synced), and the plaintext size must
                    // match the remote (a corrupted or truncated download
                    // must never be frozen either).
                    let unchanged = input
                        .pre_remote
                        .get(rel)
                        .is_some_and(|pre| same_remote(pre, r))
                        && input.written.get(rel) == Some(l)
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
                    // the upload gate.
                    if let (Some(l), Some(r)) = (input.local.get(to), input.remote.get(to)) {
                        if input.written.get(to) == Some(l) && stats_agree(l, r) {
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
        for (rel, l) in input.local {
            if rows.contains_key(rel) {
                continue;
            }
            if let Some(r) = input.remote.get(rel) {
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
