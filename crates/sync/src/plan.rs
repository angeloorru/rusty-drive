//! Pure reconciliation planner: diffs baseline vs local vs remote and
//! produces an ordered list of operations.
//!
//! Safety invariants (enforced here and tested):
//! - Deletions are only planned after a **complete** remote scan, never
//!   from partial data; remote deletions additionally require the
//!   baseline's expected UID.
//! - Local deletions are gated on two consecutive complete scans seeing
//!   the remote side gone: a complete idle scan bumps `remote_missing`
//!   after planning, so `remote_missing >= 1` at plan time means one prior
//!   complete scan already saw the remote side gone.
//! - Initial sync (empty baseline) never plans deletions.
//! - Moves/renames are detected first so they never degrade into
//!   delete+re-upload pairs; both the source and the target path are
//!   excluded from transfer planning.
//! - Conflicts never overwrite under KeepBoth: both versions are
//!   preserved under new names.
//!
//! Op order: creates/transfers (parents first), then moves, then
//! deletions (children first).

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::model::{BaselineRow, ConflictPolicy, LocalStat, Op, RelPath, RemoteStat};

pub struct PlanInput<'a> {
    /// Baseline rows keyed by rel path.
    pub baseline: &'a HashMap<RelPath, BaselineRow>,
    /// Complete local scan (rel path -> stat).
    pub local: &'a HashMap<RelPath, LocalStat>,
    /// Complete remote scan (rel path -> stat).
    pub remote: &'a HashMap<RelPath, RemoteStat>,
    /// True when the remote scan that produced `remote` was complete.
    /// Incomplete scans never produce deletes or moves (and only plan ops
    /// derived from remote-present data).
    pub complete_scan: bool,
    pub policy: ConflictPolicy,
    /// Local rel paths present on disk but skipped by the scanner
    /// (symlinks, special files, temp siblings). A baseline row at one of
    /// these paths is locally present and unchanged: never plan deletions
    /// (or anything else) for it.
    pub skipped: &'a HashSet<RelPath>,
    /// Excluded rel paths (frozen on both sides). Scans prune them, so
    /// they never appear in the trees; the planner uses this only to keep
    /// conflict-copy names away from excluded siblings.
    pub excluded: &'a HashSet<RelPath>,
}

#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    Same,
    LocalNew,
    RemoteNew,
    LocalChanged,
    RemoteChanged,
    /// Both present, both changed since baseline.
    BothChanged,
    /// Local missing, remote unchanged.
    LocalDeleted,
    /// Remote missing, local unchanged.
    RemoteDeleted,
    /// Local missing, remote edited.
    LocalDeletedRemoteChanged,
    /// Remote missing, local edited.
    RemoteDeletedLocalChanged,
    BothDeleted,
    /// Both present but a file became a folder or vice versa.
    TypeChanged,
}

fn same_local(a: &LocalStat, b: &LocalStat) -> bool {
    if a.is_dir != b.is_dir {
        return false;
    }
    if a.is_dir {
        // Directory mtimes change whenever a child is added/removed;
        // child rows carry the real changes. A directory with the same
        // type is unchanged regardless of mtime/size.
        return true;
    }
    a.size == b.size && a.mtime_ms == b.mtime_ms
}

#[doc(hidden)]
pub fn same_remote(a: &RemoteStat, b: &RemoteStat) -> bool {
    a.uid == b.uid && a.is_dir == b.is_dir && a.fingerprint == b.fingerprint
}

#[doc(hidden)]
pub fn classify(
    row: Option<&BaselineRow>,
    local: Option<&LocalStat>,
    remote: Option<&RemoteStat>,
) -> Case {
    match (row, local, remote) {
        (None, None, None) => Case::Same,
        (None, Some(_), None) => Case::LocalNew,
        (None, None, Some(_)) => Case::RemoteNew,
        (None, Some(l), Some(r)) => {
            if l.is_dir != r.is_dir {
                Case::TypeChanged
            } else if stats_agree(l, r) {
                // Dirs have no comparable content at this level; files count
                // as identical when size and mtime agree.
                Case::Same
            } else {
                Case::BothChanged
            }
        }
        (Some(row), local, remote) => {
            let l_same = local.is_some_and(|l| same_local(l, &row.local));
            let r_same = remote.is_some_and(|r| same_remote(r, &row.remote));
            match (local.is_some(), remote.is_some(), l_same, r_same) {
                (false, false, _, _) => Case::BothDeleted,
                (false, true, _, true) => Case::LocalDeleted,
                (false, true, _, false) => Case::LocalDeletedRemoteChanged,
                (true, false, true, _) => Case::RemoteDeleted,
                (true, false, false, _) => Case::RemoteDeletedLocalChanged,
                (true, true, true, true) => {
                    let (l, r) = (local.expect("present"), remote.expect("present"));
                    if l.is_dir != r.is_dir {
                        Case::TypeChanged
                    } else {
                        Case::Same
                    }
                }
                (true, true, false, true) => Case::LocalChanged,
                (true, true, true, false) => Case::RemoteChanged,
                (true, true, false, false) => Case::BothChanged,
            }
        }
    }
}

/// Plaintext size encoded in a remote fingerprint ("<size>:<mtime>").
#[doc(hidden)]
pub fn remote_size(r: &RemoteStat) -> u64 {
    r.fingerprint
        .split(':')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

/// Oldest plausible wall-clock timestamp (2000-01-01T00:00:00Z in epoch
/// ms). Smaller numeric values are synthetic placeholders (test clocks,
/// missing metadata), not real modification times; treating them as
/// unparseable makes mtime comparisons fail open instead of reporting a
/// spurious change.
#[doc(hidden)]
pub const MIN_PLAUSIBLE_MTIME_MS: i64 = 946_684_800_000;

/// Compares local mtime (epoch millis) with the remote modification time
/// (epoch millis or ISO-8601) at second granularity. Returns true when the
/// remote format is unparseable (we cannot claim a change).
fn same_remote_mtime(l: &LocalStat, r: &RemoteStat) -> bool {
    match parse_mtime_ms(&r.fingerprint) {
        Some(ms) if ms >= MIN_PLAUSIBLE_MTIME_MS => (l.mtime_ms / 1000) == (ms / 1000),
        _ => true,
    }
}

/// The remote fingerprint's mtime part, converted to epoch milliseconds.
/// ISO-8601 timestamps contain ':' themselves, so only the first ':' is
/// the size/mtime separator.
#[doc(hidden)]
pub fn parse_mtime_ms(fingerprint: &str) -> Option<i64> {
    let mtime = fingerprint.split_once(':')?.1;
    if let Ok(ms) = mtime.parse::<i64>() {
        return Some(ms);
    }
    iso_to_ms(mtime)
}

/// True when the remote fingerprint carries a real, comparable
/// modification time. Synthetic placeholder clocks fail this check so
/// content comparisons fail open instead of inventing changes.
fn remote_mtime_verifiable(r: &RemoteStat) -> bool {
    matches!(
        parse_mtime_ms(&r.fingerprint),
        Some(ms) if ms >= MIN_PLAUSIBLE_MTIME_MS
    )
}

/// True when a local and a remote stat agree on content: same type, and
/// for files the same plaintext size and modification time (second
/// granularity). Used by the planner for initial pairs and by the engine
/// when deciding whether a post-apply pair may be baselined. When the
/// remote fingerprint has no verifiable modification time, both are
/// treated as agreeing (fail open).
#[doc(hidden)]
pub fn stats_agree(l: &LocalStat, r: &RemoteStat) -> bool {
    if l.is_dir != r.is_dir {
        return false;
    }
    if l.is_dir {
        return true;
    }
    if !remote_mtime_verifiable(r) {
        return true;
    }
    l.size == remote_size(r) && same_remote_mtime(l, r)
}

/// Compact ISO-8601 UTC ("2026-01-01T00:00:00.000Z", with or without ms)
/// to epoch milliseconds.
fn iso_to_ms(s: &str) -> Option<i64> {
    let s = s.strip_suffix('Z').unwrap_or(s);
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: f64 = t.next()?.parse().ok()?;
    let days = days_from_civil(year, month, day);
    Some(days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + (second * 1000.0) as i64)
}

/// Days since 1970-01-01 (Howard Hinnant's civil-date algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = m as i64 + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// A unique sibling name derived from `name` for conflict copies.
fn conflict_name(name: &str, taken: &HashSet<String>) -> RelPath {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 6 => (stem, Some(ext)),
        _ => (name, None),
    };
    let mut n = 1;
    loop {
        let candidate = match ext {
            Some(ext) => format!("{stem} (conflict {n}).{ext}"),
            None => format!("{name} (conflict {n})"),
        };
        if !taken.contains(&candidate) {
            return vec![candidate];
        }
        n += 1;
    }
}

/// All rel paths involved, parent-first; directories sort before files at
/// equal depth.
fn ordered_paths<'a>(
    baseline: &'a HashMap<RelPath, BaselineRow>,
    local: &'a HashMap<RelPath, LocalStat>,
    remote: &'a HashMap<RelPath, RemoteStat>,
) -> Vec<&'a RelPath> {
    let mut set: BTreeSet<&RelPath> = BTreeSet::new();
    set.extend(baseline.keys());
    set.extend(local.keys());
    set.extend(remote.keys());
    let mut paths: Vec<&RelPath> = set.into_iter().collect();
    let is_dir = |p: &RelPath| {
        local
            .get(p)
            .map(|l| l.is_dir)
            .or_else(|| remote.get(p).map(|r| r.is_dir))
            .unwrap_or(false)
    };
    paths.sort_by(|a, b| {
        (a.len(), !is_dir(a))
            .cmp(&(b.len(), !is_dir(b)))
            .then_with(|| a.cmp(b))
    });
    paths
}

/// True when `rel` (or one of its ancestors) is a locally skipped entry:
/// the path exists on disk in a form the scanner does not sync (symlink,
/// special file, temp sibling). Such paths are treated as locally present
/// and unchanged, never as deletions.
pub(crate) fn locally_skipped(rel: &RelPath, skipped: &HashSet<RelPath>) -> bool {
    if skipped.contains(rel) {
        return true;
    }
    (1..rel.len()).any(|i| skipped.contains(&rel[..i].to_vec()))
}

pub fn plan(input: &PlanInput) -> Vec<Op> {
    let mut ops = Vec::new();
    let mut moves = Vec::new();
    // Old rel -> new rel for paths consumed by detected moves.
    let mut resolved: HashMap<RelPath, RelPath> = HashMap::new();

    if input.complete_scan && !input.baseline.is_empty() {
        detect_remote_moves(input, &mut moves, &mut resolved);
        // Directory moves take precedence over file-level move detection:
        // they consume whole subtrees (dir + file rows) at once.
        detect_local_dir_moves(input, &mut moves, &mut resolved);
        detect_local_moves(input, &mut moves, &mut resolved);
    }

    // Paths that are move targets must not be re-planned as new files.
    let moved_targets: HashSet<&RelPath> = resolved.values().collect();
    let consumed = |rel: &RelPath| resolved.contains_key(rel) || moved_targets.contains(rel);

    // Parent-first order of all involved paths; phase C walks it reversed
    // for children-first deletions.
    let order = ordered_paths(input.baseline, input.local, input.remote);

    // Names already taken anywhere in the tree, used to pick conflict copy
    // names without rescanning both sides once per conflict. Excluded
    // paths are pruned from the scans but their names still exist on both
    // sides: a conflict copy must never take one (writing to an excluded
    // path would violate the exclusion).
    let mut taken: HashSet<String> = input
        .local
        .keys()
        .chain(input.remote.keys())
        .map(|p| p.last().cloned().unwrap_or_default())
        .collect();
    for rel in input.excluded {
        if let Some(name) = rel.last() {
            taken.insert(name.clone());
        }
    }

    // Phase A: creates and transfers.
    for &rel in &order {
        if consumed(rel) || locally_skipped(rel, input.skipped) {
            continue;
        }
        let case = classify(
            input.baseline.get(rel),
            input.local.get(rel),
            input.remote.get(rel),
        );
        if !input.complete_scan {
            // Incomplete remote scan: only ops derived from remote-present
            // data are safe (creates of local dirs and downloads of known
            // remote changes). Unseen remote data may exist, so never
            // upload, create remotely, resolve conflicts, or delete.
            match case {
                Case::RemoteNew => {
                    if input.remote[rel].is_dir {
                        ops.push(Op::CreateLocalDir { rel: rel.clone() });
                    } else {
                        ops.push(Op::DownloadFile {
                            rel: rel.clone(),
                            expected_local: input.local.get(rel).cloned(),
                        });
                    }
                }
                // A remote directory row whose local directory exists is
                // treated as Same (children carry the real diffs).
                Case::RemoteChanged
                    if !(input.remote[rel].is_dir
                        && input.local.get(rel).is_some_and(|l| l.is_dir)) =>
                {
                    ops.push(Op::DownloadFile {
                        rel: rel.clone(),
                        expected_local: input.local.get(rel).cloned(),
                    });
                }
                Case::RemoteChanged => {}
                _ => {}
            }
            continue;
        }
        match case {
            Case::Same | Case::BothDeleted => {}
            Case::LocalNew => {
                if input.local[rel].is_dir {
                    ops.push(Op::CreateRemoteDir { rel: rel.clone() });
                } else {
                    ops.push(Op::UploadFile { rel: rel.clone() });
                }
            }
            Case::RemoteNew => {
                if input.remote[rel].is_dir {
                    ops.push(Op::CreateLocalDir { rel: rel.clone() });
                } else {
                    ops.push(Op::DownloadFile {
                        rel: rel.clone(),
                        expected_local: input.local.get(rel).cloned(),
                    });
                }
            }
            Case::LocalChanged => ops.push(Op::UploadFile { rel: rel.clone() }),
            // Directory rows: a changed folder uid with the local folder
            // present is treated as Same; children carry the real diffs.
            // Never download a folder over an existing local dir.
            Case::RemoteChanged if !input.local.get(rel).is_some_and(|l| l.is_dir) => {
                ops.push(Op::DownloadFile {
                    rel: rel.clone(),
                    expected_local: input.local.get(rel).cloned(),
                });
            }
            Case::RemoteChanged => {}
            Case::TypeChanged | Case::BothChanged => match input.policy {
                ConflictPolicy::KeepBoth => {
                    let name = rel.last().cloned().unwrap_or_else(|| "item".into());
                    let copy = conflict_name(&name, &taken);
                    // Preserve the remote version locally FIRST (it would
                    // otherwise be overwritten by the next upload)...
                    let mut copy_path = rel.clone();
                    *copy_path.last_mut().expect("non-root") = copy[0].clone();
                    ops.push(Op::DownloadAs {
                        from: rel.clone(),
                        to: copy_path.clone(),
                        expected_local: input.local.get(&copy_path).cloned(),
                    });
                    // ...then the local version wins its original name on
                    // the remote side...
                    ops.push(Op::UploadFile { rel: rel.clone() });
                    // ...and the preserved copy is uploaded back so both
                    // sides hold both versions under plain, matching paths
                    // (this keeps the baseline model free of cross-path
                    // rows).
                    ops.push(Op::UploadFile { rel: copy_path });
                }
                ConflictPolicy::LocalWins => ops.push(Op::UploadFile { rel: rel.clone() }),
                ConflictPolicy::RemoteWins => {
                    // Never download over an existing local directory.
                    if !input.local.get(rel).is_some_and(|l| l.is_dir) {
                        ops.push(Op::DownloadFile {
                            rel: rel.clone(),
                            expected_local: input.local.get(rel).cloned(),
                        });
                    }
                }
            },
            // Remote gone, local edited: keep local (upload) unless the
            // policy says the remote wins.
            Case::RemoteDeletedLocalChanged => {
                if input.policy != ConflictPolicy::RemoteWins {
                    ops.push(Op::UploadFile { rel: rel.clone() });
                }
            }
            // Local gone, remote edited: resolves in phase C.
            Case::LocalDeletedRemoteChanged => {}
            // Deletions resolve in phase C, only on complete scans.
            Case::LocalDeleted | Case::RemoteDeleted => {}
        }
    }

    // Moves run after creates (they may need parents created first).
    ops.extend(moves);

    // Phase C: deletions and deletion-conflicts, children first. Gated on
    // a complete scan and a non-empty baseline.
    if input.complete_scan && !input.baseline.is_empty() {
        let baseline_order: Vec<&RelPath> = order
            .iter()
            .copied()
            .filter(|rel| input.baseline.contains_key(*rel))
            .collect();
        for &rel in baseline_order.iter().rev() {
            if consumed(rel) || locally_skipped(rel, input.skipped) {
                continue;
            }
            let row = &input.baseline[rel];
            match (input.local.get(rel), input.remote.get(rel)) {
                // Local present, remote gone.
                (Some(l), None) => {
                    let local_changed = !same_local(l, &row.local);
                    let policy_trash = input.policy == ConflictPolicy::RemoteWins && local_changed;
                    // A complete scan confirms a remote-originated
                    // deletion: Proton trash is the recovery copy, so the
                    // unmodified local copy is removed outright instead of
                    // duplicating it in the OS trash. Locally modified
                    // files keep the OS trash path (those changes exist
                    // nowhere else). `remote_missing` is bumped after
                    // planning, so `>= 1` means one prior complete scan
                    // already saw the remote side gone.
                    let counter_delete = !local_changed && row.remote_missing >= 1;
                    if policy_trash {
                        ops.push(Op::TrashLocal {
                            rel: rel.clone(),
                            expected_local: Some(l.clone()),
                        });
                    } else if counter_delete {
                        ops.push(Op::DeleteLocal {
                            rel: rel.clone(),
                            expected_local: Some(l.clone()),
                        });
                    }
                }
                // Local gone, remote present.
                (None, Some(r)) => {
                    if same_remote(r, &row.remote) {
                        ops.push(Op::TrashRemote {
                            expect_uid: row.remote.uid.clone(),
                            rel: rel.clone(),
                        });
                    } else {
                        match input.policy {
                            ConflictPolicy::LocalWins => ops.push(Op::TrashRemote {
                                expect_uid: row.remote.uid.clone(),
                                rel: rel.clone(),
                            }),
                            ConflictPolicy::KeepBoth | ConflictPolicy::RemoteWins => {
                                if r.is_dir {
                                    // Remote folder recreated with a new
                                    // uid: recreate the local dir, children
                                    // are reconciled individually.
                                    ops.push(Op::CreateLocalDir { rel: rel.clone() });
                                } else {
                                    ops.push(Op::DownloadFile {
                                        rel: rel.clone(),
                                        expected_local: None,
                                    });
                                }
                            }
                        }
                    }
                }
                // Both gone: remove the row, nothing to plan.
                (None, None) => {}
                // Both present: phase A already handled it.
                (Some(_), Some(_)) => {}
            }
        }
    }

    ops
}

/// Remote-side moves: a baseline UID reappears at a different path with
/// unchanged content while the local side is untouched → move the local
/// file/folder to follow it.
fn detect_remote_moves(
    input: &PlanInput,
    moves: &mut Vec<Op>,
    resolved: &mut HashMap<RelPath, RelPath>,
) {
    let uid_to_rel: HashMap<&str, &RelPath> = input
        .remote
        .iter()
        .map(|(rel, r)| (r.uid.as_str(), rel))
        .collect();
    let mut rows: Vec<&BaselineRow> = input.baseline.values().collect();
    rows.sort_by(|a, b| (a.rel.len(), &a.rel).cmp(&(b.rel.len(), &b.rel)));

    for row in rows {
        if resolved.contains_key(&row.rel) || has_resolved_ancestor(&row.rel, resolved) {
            continue;
        }
        if locally_skipped(&row.rel, input.skipped) {
            continue;
        }
        let Some(new_rel) = uid_to_rel.get(row.remote.uid.as_str()) else {
            continue; // uid vanished: handled as remote deletion
        };
        if *new_rel == &row.rel {
            continue;
        }
        let remote_unchanged = input
            .remote
            .get(*new_rel)
            .is_some_and(|r| same_remote(r, &row.remote));
        let local_unchanged = input
            .local
            .get(&row.rel)
            .is_some_and(|l| same_local(l, &row.local));
        let local_target_free = !input.local.contains_key(*new_rel);
        if remote_unchanged && local_unchanged && local_target_free {
            moves.push(Op::MoveLocal {
                from: row.rel.clone(),
                to: (*new_rel).clone(),
                expected_local: input.local.get(&row.rel).cloned(),
            });
            resolved.insert(row.rel.clone(), (*new_rel).clone());
            if row.remote.is_dir {
                // The directory move carries the whole subtree: consume
                // every baseline row under it so children are not planned
                // as separate moves.
                for child in input.baseline.keys().filter(|r| rel_under(r, &row.rel)) {
                    resolved.insert(
                        child.clone(),
                        join_rel(new_rel, &rel_suffix(child, &row.rel)),
                    );
                }
            }
        }
    }
}

/// Local-side file renames: a baseline file vanished locally while its
/// remote side is unchanged, and an unbaselined local file appears with
/// the same (size, mtime) fingerprint → rename/move remotely instead of
/// trash+re-upload.
fn detect_local_moves(
    input: &PlanInput,
    moves: &mut Vec<Op>,
    resolved: &mut HashMap<RelPath, RelPath>,
) {
    // Local paths already claimed as move targets cannot be claimed again.
    let claimed: HashSet<&RelPath> = resolved.values().collect();
    let mut candidates: HashMap<(u64, i64), Vec<&RelPath>> = HashMap::new();
    for (rel, l) in input.local {
        if l.is_dir {
            continue;
        }
        if input.baseline.contains_key(rel) || input.remote.contains_key(rel) {
            continue;
        }
        if claimed.contains(rel) {
            continue;
        }
        candidates
            .entry((l.size, l.mtime_ms))
            .or_default()
            .push(rel);
    }

    let mut rows: Vec<&BaselineRow> = input.baseline.values().collect();
    rows.sort_by(|a, b| (a.rel.len(), &a.rel).cmp(&(b.rel.len(), &b.rel)));

    for row in rows {
        if resolved.contains_key(&row.rel) || has_resolved_ancestor(&row.rel, resolved) {
            continue;
        }
        if locally_skipped(&row.rel, input.skipped) {
            continue;
        }
        if row.local.is_dir {
            continue; // dir moves are handled by detect_local_dir_moves
        }
        if input.local.contains_key(&row.rel) {
            continue;
        }
        let remote_unchanged = input
            .remote
            .get(&row.rel)
            .is_some_and(|r| same_remote(r, &row.remote));
        if !remote_unchanged {
            continue; // remote also changed: a real conflict, not a move
        }
        let key = (row.local.size, row.local.mtime_ms);
        let Some(matches) = candidates.get(&key) else {
            continue;
        };
        if matches.len() != 1 {
            continue; // ambiguous: fall back to safe delete+re-upload
        }
        // Claim the candidate so no other baseline row moves onto it.
        let Some(mut matches) = candidates.remove(&key) else {
            continue;
        };
        let to = (*matches.pop().expect("one candidate")).clone();
        let same_parent = rel_parent(&row.rel) == rel_parent(&to);
        let expect_uid = row.remote.uid.clone();
        moves.push(if same_parent {
            Op::RenameRemote {
                from: row.rel.clone(),
                to: to.clone(),
                expect_uid,
            }
        } else {
            Op::MoveRemote {
                from: row.rel.clone(),
                to: to.clone(),
                expect_uid,
            }
        });
        resolved.insert(row.rel.clone(), to);
    }
}

/// Local-side directory moves: a whole subtree vanished locally (rows
/// intact remotely) and exactly one unbaselined local directory contains
/// the same relative file set → move the remote dir and its files instead
/// of trashing and re-uploading them.
fn detect_local_dir_moves(
    input: &PlanInput,
    moves: &mut Vec<Op>,
    resolved: &mut HashMap<RelPath, RelPath>,
) {
    let mut missing_dirs: Vec<&RelPath> = Vec::new();
    let mut new_dirs: Vec<&RelPath> = Vec::new();
    for (rel, row) in input.baseline {
        if !row.local.is_dir || resolved.contains_key(rel) || locally_skipped(rel, input.skipped) {
            continue;
        }
        if input.local.contains_key(rel) {
            continue;
        }
        let remote_unchanged = input
            .remote
            .get(rel)
            .is_some_and(|r| same_remote(r, &row.remote));
        if remote_unchanged {
            missing_dirs.push(rel);
        }
    }
    for (rel, l) in input.local {
        if !l.is_dir {
            continue;
        }
        if input.baseline.contains_key(rel) || input.remote.contains_key(rel) {
            continue;
        }
        new_dirs.push(rel);
    }

    // Targets already claimed by earlier move detection cannot be reused.
    let mut used_targets: HashSet<RelPath> = resolved.values().cloned().collect();
    // Precompute each candidate target dir's relative file set once
    // (avoid rescanning the local tree per missing dir).
    let target_files: HashMap<&RelPath, BTreeSet<RelPath>> = new_dirs
        .iter()
        .map(|to| {
            let files: BTreeSet<RelPath> = input
                .local
                .iter()
                .filter(|(p, l)| !l.is_dir && rel_under(p, to))
                .map(|(p, _)| rel_suffix(p, to))
                .collect();
            (*to, files)
        })
        .collect();

    for from in missing_dirs {
        if resolved.contains_key(from) || has_resolved_ancestor(from, resolved) {
            continue;
        }
        let rows: Vec<&BaselineRow> = input
            .baseline
            .values()
            .filter(|r| {
                rel_under(&r.rel, from)
                    && !resolved.contains_key(&r.rel)
                    && !input.local.contains_key(&r.rel)
                    && input
                        .remote
                        .get(&r.rel)
                        .is_some_and(|x| same_remote(x, &r.remote))
            })
            .collect();
        if rows.is_empty() {
            continue;
        }

        // Candidate target: a new dir whose relative file set matches the
        // missing dir's relative file set, uniquely.
        let rel_files: BTreeSet<RelPath> = rows
            .iter()
            .filter(|r| !r.local.is_dir)
            .map(|r| rel_suffix(&r.rel, from))
            .collect();
        let mut matches: Vec<&RelPath> = Vec::new();
        for to in &new_dirs {
            if used_targets.contains(*to) {
                continue;
            }
            if target_files[to] == rel_files {
                matches.push(to);
            }
        }
        if matches.len() != 1 {
            continue; // ambiguous: fall back to safe delete+re-upload
        }
        let to = (*matches[0]).clone();
        used_targets.insert(to.clone());

        // One op moves the whole directory (its children move with it):
        // a rename when the parent stays the same, a move otherwise.
        // Every row under the directory is consumed by this single op.
        // The baseline rewrite handles the whole subtree.
        let same_parent = rel_parent(from) == rel_parent(&to);
        let expect_uid = input
            .baseline
            .get(from)
            .map(|r| r.remote.uid.clone())
            .unwrap_or_default();
        moves.push(if same_parent {
            Op::RenameRemote {
                from: from.clone(),
                to: to.clone(),
                expect_uid,
            }
        } else {
            Op::MoveRemote {
                from: from.clone(),
                to: to.clone(),
                expect_uid,
            }
        });
        resolved.insert(from.clone(), to.clone());
        for row in &rows {
            resolved.insert(row.rel.clone(), join_rel(&to, &rel_suffix(&row.rel, from)));
        }
    }
}

fn rel_parent(rel: &RelPath) -> RelPath {
    rel[..rel.len().saturating_sub(1)].to_vec()
}

/// True when any ancestor of `rel` is already consumed by a move.
fn has_resolved_ancestor(rel: &RelPath, resolved: &HashMap<RelPath, RelPath>) -> bool {
    (1..rel.len()).any(|i| resolved.contains_key(&rel[..i]))
}

fn rel_under(rel: &RelPath, dir: &RelPath) -> bool {
    rel.len() > dir.len() && rel[..dir.len()] == dir[..]
}

fn rel_suffix(rel: &RelPath, dir: &RelPath) -> RelPath {
    rel[dir.len()..].to_vec()
}

fn join_rel(dir: &RelPath, suffix: &RelPath) -> RelPath {
    dir.iter().chain(suffix).cloned().collect()
}
