//! Planner matrix + safety-invariant tests. Pure functions, no network,
//! no filesystem beyond what the tests build in memory.

use std::collections::{HashMap, HashSet};

use rusty_drive_sync::model::{BaselineRow, ConflictPolicy, LocalStat, Op, RelPath, RemoteStat};
use rusty_drive_sync::plan::{Case, PlanInput, classify, parse_mtime_ms, plan};

fn lstat(is_dir: bool, size: u64, mtime_ms: i64) -> LocalStat {
    LocalStat {
        is_dir,
        size,
        mtime_ms,
    }
}

fn rstat(uid: &str, is_dir: bool, size: u64, mtime: &str) -> RemoteStat {
    RemoteStat {
        uid: uid.into(),
        is_dir,
        fingerprint: if is_dir {
            String::new()
        } else {
            format!("{size}:{mtime}")
        },
    }
}

fn row(rel: &[&str], local: LocalStat, remote: RemoteStat, missing: u32) -> (RelPath, BaselineRow) {
    (
        rel.iter().map(|s| s.to_string()).collect(),
        BaselineRow {
            rel: rel.iter().map(|s| s.to_string()).collect(),
            local,
            remote,
            remote_missing: missing,
        },
    )
}

struct InputBuilder {
    baseline: HashMap<RelPath, BaselineRow>,
    local: HashMap<RelPath, LocalStat>,
    remote: HashMap<RelPath, RemoteStat>,
    skipped: HashSet<RelPath>,
    complete_scan: bool,
    policy: ConflictPolicy,
}

impl InputBuilder {
    fn new() -> Self {
        Self {
            baseline: HashMap::new(),
            local: HashMap::new(),
            remote: HashMap::new(),
            skipped: HashSet::new(),
            complete_scan: true,
            policy: ConflictPolicy::KeepBoth,
        }
    }

    fn incomplete(mut self) -> Self {
        self.complete_scan = false;
        self
    }

    fn policy(mut self, p: ConflictPolicy) -> Self {
        self.policy = p;
        self
    }

    fn base(mut self, rel: &[&str], l: LocalStat, r: RemoteStat) -> Self {
        let (k, v) = row(rel, l, r, 0);
        self.baseline.insert(k, v);
        self
    }

    fn base_missing(mut self, rel: &[&str], l: LocalStat, r: RemoteStat, missing: u32) -> Self {
        let (k, v) = row(rel, l, r, missing);
        self.baseline.insert(k, v);
        self
    }

    fn local(mut self, rel: &[&str], l: LocalStat) -> Self {
        self.local
            .insert(rel.iter().map(|s| s.to_string()).collect(), l);
        self
    }

    fn remote(mut self, rel: &[&str], r: RemoteStat) -> Self {
        self.remote
            .insert(rel.iter().map(|s| s.to_string()).collect(), r);
        self
    }

    fn skip(mut self, rel: &[&str]) -> Self {
        self.skipped
            .insert(rel.iter().map(|s| s.to_string()).collect());
        self
    }

    fn go(self) -> Vec<Op> {
        plan(&PlanInput {
            baseline: &self.baseline,
            local: &self.local,
            remote: &self.remote,
            complete_scan: self.complete_scan,
            policy: self.policy,
            skipped: &self.skipped,
        })
    }
}

fn ops_names(ops: &[Op]) -> Vec<String> {
    ops.iter().map(|o| o.to_string()).collect()
}

// ---------- empty and initial sync ----------

#[test]
fn empty_everything_plans_nothing() {
    assert!(InputBuilder::new().go().is_empty());
}

#[test]
fn initial_local_only_creates_and_uploads_parents_first() {
    let ops = InputBuilder::new()
        .local(&["docs"], lstat(true, 0, 10))
        .local(&["docs", "a.txt"], lstat(false, 5, 11))
        .local(&["b.txt"], lstat(false, 7, 12))
        .go();
    let names = ops_names(&ops);
    assert_eq!(
        names,
        vec![
            "create-remote-dir [\"docs\"]",
            "upload [\"b.txt\"]",
            "upload [\"docs\", \"a.txt\"]",
        ]
    );
}

#[test]
fn initial_remote_only_creates_and_downloads() {
    let ops = InputBuilder::new()
        .remote(&["docs"], rstat("u1", true, 0, ""))
        .remote(
            &["docs", "a.txt"],
            rstat("u2", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    let names = ops_names(&ops);
    assert_eq!(
        names,
        vec![
            "create-local-dir [\"docs\"]",
            "download [\"docs\", \"a.txt\"]",
        ]
    );
}

#[test]
fn initial_both_sides_identical_file_is_same_not_conflict() {
    let ops = InputBuilder::new()
        .local(&["a.txt"], lstat(false, 5, 1_767_225_600_000))
        .remote(
            &["a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert!(ops.is_empty(), "got: {ops:?}");
}

#[test]
fn initial_conflict_respects_policies() {
    let local = || {
        InputBuilder::new()
            .local(&["a.txt"], lstat(false, 5, 1000))
            .remote(
                &["a.txt"],
                rstat("u1", false, 6, "2026-02-02T00:00:00.000Z"),
            )
    };

    // KeepBoth: local uploaded under its name, remote preserved as a copy.
    let ops = local().go();
    assert!(
        ops.iter().any(|o| matches!(o, Op::UploadFile { .. })),
        "{ops:?}"
    );
    assert!(
        ops.iter().any(|o| matches!(o, Op::DownloadAs { .. })),
        "{ops:?}"
    );

    let ops = local().policy(ConflictPolicy::LocalWins).go();
    assert_eq!(
        ops,
        vec![Op::UploadFile {
            rel: vec!["a.txt".into()]
        }]
    );

    let ops = local().policy(ConflictPolicy::RemoteWins).go();
    assert_eq!(
        ops,
        vec![Op::DownloadFile {
            rel: vec!["a.txt".into()],
            expected_local: Some(lstat(false, 5, 1000)),
        }]
    );
}

// ---------- steady state ----------

#[test]
fn steady_state_unchanged_plans_nothing_echo_prevention() {
    let ops = InputBuilder::new()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["a.txt"], lstat(false, 5, 1000))
        .remote(
            &["a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert!(ops.is_empty(), "echo ops planned: {ops:?}");
}

#[test]
fn local_changed_uploads() {
    let ops = InputBuilder::new()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["a.txt"], lstat(false, 6, 2000))
        .remote(
            &["a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![Op::UploadFile {
            rel: vec!["a.txt".into()]
        }]
    );
}

#[test]
fn remote_changed_downloads() {
    let ops = InputBuilder::new()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["a.txt"], lstat(false, 5, 1000))
        .remote(
            &["a.txt"],
            rstat("u1", false, 9, "2026-03-03T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![Op::DownloadFile {
            rel: vec!["a.txt".into()],
            expected_local: Some(lstat(false, 5, 1000)),
        }]
    );
}

#[test]
fn both_changed_conflict_matrix() {
    let build = || {
        InputBuilder::new()
            .base(
                &["a.txt"],
                lstat(false, 5, 1000),
                rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
            )
            .local(&["a.txt"], lstat(false, 6, 2000))
            .remote(
                &["a.txt"],
                rstat("u1", false, 9, "2026-03-03T00:00:00.000Z"),
            )
    };

    let ops = build().go(); // KeepBoth
    assert!(
        ops.iter().any(|o| matches!(o, Op::UploadFile { .. })),
        "{ops:?}"
    );
    assert!(
        ops.iter().any(|o| matches!(o, Op::DownloadAs { .. })),
        "{ops:?}"
    );

    let ops = build().policy(ConflictPolicy::LocalWins).go();
    assert_eq!(
        ops,
        vec![Op::UploadFile {
            rel: vec!["a.txt".into()]
        }]
    );

    let ops = build().policy(ConflictPolicy::RemoteWins).go();
    assert_eq!(
        ops,
        vec![Op::DownloadFile {
            rel: vec!["a.txt".into()],
            expected_local: Some(lstat(false, 6, 2000)),
        }]
    );
}

// ---------- deletions and their gates ----------

#[test]
fn local_deleted_trashes_remote_with_expected_uid() {
    let ops = InputBuilder::new()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .remote(
            &["a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![Op::TrashRemote {
            rel: vec!["a.txt".into()],
            expect_uid: "u1".into(),
        }]
    );
}

#[test]
fn incomplete_scan_never_plans_deletes() {
    let ops = InputBuilder::new()
        .incomplete()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .remote(
            &["a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert!(ops.is_empty(), "incomplete scan planned ops: {ops:?}");
}

#[test]
fn remote_deleted_mirrors_after_one_complete_scan() {
    let build = |missing: u32| {
        InputBuilder::new()
            .base_missing(
                &["a.txt"],
                lstat(false, 5, 1000),
                rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
                missing,
            )
            .local(&["a.txt"], lstat(false, 5, 1000))
    };

    assert!(
        build(0).go().is_empty(),
        "first missing scan must not delete"
    );
    assert_eq!(
        build(1).go(),
        vec![Op::DeleteLocal {
            rel: vec!["a.txt".into()],
            expected_local: Some(lstat(false, 5, 1000)),
        }],
        "one confirming scan removes the unmodified local copy outright"
    );
}

#[test]
fn remote_deleted_but_local_changed_respects_policy() {
    let build = |p: ConflictPolicy| {
        InputBuilder::new()
            .policy(p)
            .base(
                &["a.txt"],
                lstat(false, 5, 1000),
                rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
            )
            .local(&["a.txt"], lstat(false, 9, 2000))
    };

    let ops = build(ConflictPolicy::KeepBoth).go();
    assert_eq!(
        ops,
        vec![Op::UploadFile {
            rel: vec!["a.txt".into()]
        }]
    );
    let ops = build(ConflictPolicy::LocalWins).go();
    assert_eq!(
        ops,
        vec![Op::UploadFile {
            rel: vec!["a.txt".into()]
        }]
    );
    let ops = build(ConflictPolicy::RemoteWins).go();
    assert_eq!(
        ops,
        vec![Op::TrashLocal {
            rel: vec!["a.txt".into()],
            expected_local: Some(lstat(false, 9, 2000)),
        }]
    );
}

#[test]
fn local_deleted_but_remote_changed_respects_policy() {
    let build = |p: ConflictPolicy| {
        InputBuilder::new()
            .policy(p)
            .base(
                &["a.txt"],
                lstat(false, 5, 1000),
                rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
            )
            .remote(
                &["a.txt"],
                rstat("u1", false, 9, "2026-03-03T00:00:00.000Z"),
            )
    };

    let ops = build(ConflictPolicy::KeepBoth).go();
    assert_eq!(
        ops,
        vec![Op::DownloadFile {
            rel: vec!["a.txt".into()],
            expected_local: None,
        }]
    );
    let ops = build(ConflictPolicy::RemoteWins).go();
    assert_eq!(
        ops,
        vec![Op::DownloadFile {
            rel: vec!["a.txt".into()],
            expected_local: None,
        }]
    );
    let ops = build(ConflictPolicy::LocalWins).go();
    assert_eq!(
        ops,
        vec![Op::TrashRemote {
            rel: vec!["a.txt".into()],
            expect_uid: "u1".into(),
        }]
    );
}

#[test]
fn both_deleted_plans_nothing() {
    let ops = InputBuilder::new()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert!(ops.is_empty());
}

// ---------- rename/move detection ----------

#[test]
fn remote_file_move_is_detected_by_uid() {
    // The remote uid moved to "renamed.txt" with unchanged content; the
    // local side must follow instead of delete+download.
    let ops = InputBuilder::new()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["a.txt"], lstat(false, 5, 1000))
        .remote(
            &["renamed.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![Op::MoveLocal {
            from: vec!["a.txt".into()],
            to: vec!["renamed.txt".into()],
            expected_local: Some(lstat(false, 5, 1000)),
        }]
    );
}

#[test]
fn local_file_rename_same_parent_is_remote_rename() {
    let ops = InputBuilder::new()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["b.txt"], lstat(false, 5, 1000))
        .remote(
            &["a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![Op::RenameRemote {
            from: vec!["a.txt".into()],
            to: vec!["b.txt".into()],
            expect_uid: "u1".into(),
        }]
    );
}

#[test]
fn local_file_move_cross_parent_is_remote_move() {
    let ops = InputBuilder::new()
        .base(&["docs"], lstat(true, 0, 10), rstat("d1", true, 0, ""))
        .base(
            &["docs", "a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["docs"], lstat(true, 0, 20))
        .local(&["docs"], lstat(true, 0, 20))
        .local(&["elsewhere", "a.txt"], lstat(false, 5, 1000))
        .remote(&["docs"], rstat("d1", true, 0, ""))
        .remote(
            &["docs", "a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert!(
        ops.iter().any(|o| matches!(
            o,
            Op::MoveRemote { from, to, .. }
                if from == &vec!["docs".to_string(), "a.txt".to_string()]
                    && to == &vec!["elsewhere".to_string(), "a.txt".to_string()]
        )),
        "expected cross-parent move, got: {ops:?}"
    );
}

#[test]
fn local_dir_move_moves_whole_subtree() {
    let ops = InputBuilder::new()
        .base(&["docs"], lstat(true, 0, 10), rstat("d1", true, 0, ""))
        .base(
            &["docs", "a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .base(
            &["docs", "b.txt"],
            lstat(false, 7, 1100),
            rstat("u2", false, 7, "2026-01-02T00:00:00.000Z"),
        )
        .local(&["renamed"], lstat(true, 0, 20))
        .local(&["renamed", "a.txt"], lstat(false, 5, 1000))
        .local(&["renamed", "b.txt"], lstat(false, 7, 1100))
        .remote(&["docs"], rstat("d1", true, 0, ""))
        .remote(
            &["docs", "a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .remote(
            &["docs", "b.txt"],
            rstat("u2", false, 7, "2026-01-02T00:00:00.000Z"),
        )
        .go();
    let moves: Vec<_> = ops
        .iter()
        .filter(|o| matches!(o, Op::MoveRemote { .. } | Op::RenameRemote { .. }))
        .collect();
    assert_eq!(moves.len(), 1, "expected one dir move, got: {ops:?}");
    assert_eq!(
        ops[0],
        Op::RenameRemote {
            from: vec!["docs".to_string()],
            to: vec!["renamed".to_string()],
            expect_uid: "d1".into(),
        }
    );
    assert!(
        !ops.iter()
            .any(|o| matches!(o, Op::TrashRemote { .. } | Op::TrashLocal { .. })),
        "dir move must not plan deletions: {ops:?}"
    );
}

#[test]
fn deletions_are_children_before_parents() {
    let ops = InputBuilder::new()
        .base(&["docs"], lstat(true, 0, 10), rstat("d1", true, 0, ""))
        .base(
            &["docs", "a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .remote(&["docs"], rstat("d1", true, 0, ""))
        .remote(
            &["docs", "a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    let positions: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, o)| matches!(o, Op::TrashRemote { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(positions.len(), 2);
    assert_eq!(
        ops[positions[0]].to_string(),
        "trash-remote [\"docs\", \"a.txt\"]"
    );
    assert_eq!(ops[positions[1]].to_string(), "trash-remote [\"docs\"]");
}

#[test]
fn remote_dir_rename_consumes_whole_subtree() {
    let ops = InputBuilder::new()
        .base(&["docs"], lstat(true, 0, 10), rstat("d1", true, 0, ""))
        .base(
            &["docs", "a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .base(
            &["docs", "b.txt"],
            lstat(false, 7, 1100),
            rstat("u2", false, 7, "2026-01-02T00:00:00.000Z"),
        )
        .local(&["docs"], lstat(true, 0, 10))
        .local(&["docs", "a.txt"], lstat(false, 5, 1000))
        .local(&["docs", "b.txt"], lstat(false, 7, 1100))
        .remote(&["renamed"], rstat("d1", true, 0, ""))
        .remote(
            &["renamed", "a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .remote(
            &["renamed", "b.txt"],
            rstat("u2", false, 7, "2026-01-02T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![Op::MoveLocal {
            from: vec!["docs".into()],
            to: vec!["renamed".into()],
            expected_local: Some(lstat(true, 0, 10)),
        }],
        "one dir move must consume the whole subtree: {ops:?}"
    );
}

#[test]
fn colliding_move_targets_are_claimed_once() {
    let ops = InputBuilder::new()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .base(
            &["b.txt"],
            lstat(false, 5, 1000),
            rstat("u2", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["c.txt"], lstat(false, 5, 1000))
        .remote(
            &["a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .remote(
            &["b.txt"],
            rstat("u2", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    let moves: Vec<_> = ops
        .iter()
        .filter(|o| matches!(o, Op::RenameRemote { .. } | Op::MoveRemote { .. }))
        .collect();
    assert_eq!(moves.len(), 1, "one source claims the target: {ops:?}");
    assert!(
        ops.iter()
            .any(|o| matches!(o, Op::TrashRemote { rel, .. } if rel == &vec!["b.txt".to_string()])),
        "the other source falls back to trash: {ops:?}"
    );
}

// ---------- audit fixes: incomplete scans, directory mtimes, parsing, skipped ----------

#[test]
fn incomplete_scan_with_locally_new_file_plans_nothing() {
    let ops = InputBuilder::new()
        .incomplete()
        .local(&["new.txt"], lstat(false, 5, 1000))
        .local(&["docs"], lstat(true, 0, 10))
        .go();
    assert!(ops.is_empty(), "incomplete scan must not upload: {ops:?}");
}

#[test]
fn incomplete_scan_still_downloads_remote_present_nodes() {
    let ops = InputBuilder::new()
        .incomplete()
        .remote(&["docs"], rstat("d1", true, 0, ""))
        .remote(
            &["docs", "a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![
            Op::CreateLocalDir {
                rel: vec!["docs".into()],
            },
            Op::DownloadFile {
                rel: vec!["docs".into(), "a.txt".into()],
                expected_local: None,
            },
        ]
    );
}

#[test]
fn incomplete_scan_never_plans_uploads_or_conflicts_from_baseline() {
    let ops = InputBuilder::new()
        .incomplete()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["a.txt"], lstat(false, 9, 2000))
        .go();
    assert!(
        ops.is_empty(),
        "incomplete scan must not upload edits: {ops:?}"
    );
}

#[test]
fn adding_child_to_synced_folder_uploads_child_only() {
    let ops = InputBuilder::new()
        .base(&["docs"], lstat(true, 0, 10), rstat("d1", true, 0, ""))
        .local(&["docs"], lstat(true, 0, 999))
        .local(&["docs", "new.txt"], lstat(false, 5, 1000))
        .remote(&["docs"], rstat("d1", true, 0, ""))
        .go();
    assert_eq!(
        ops,
        vec![Op::UploadFile {
            rel: vec!["docs".into(), "new.txt".into()],
        }],
        "directory mtime change must not upload the folder: {ops:?}"
    );
}

#[test]
fn remote_dir_rename_detected_when_local_dir_mtime_changed() {
    let ops = InputBuilder::new()
        .base(&["docs"], lstat(true, 0, 10), rstat("d1", true, 0, ""))
        .base(
            &["docs", "a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["docs"], lstat(true, 0, 99))
        .local(&["docs", "a.txt"], lstat(false, 5, 1000))
        .remote(&["renamed"], rstat("d1", true, 0, ""))
        .remote(
            &["renamed", "a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![Op::MoveLocal {
            from: vec!["docs".into()],
            to: vec!["renamed".into()],
            expected_local: Some(lstat(true, 0, 99)),
        }],
        "dir mtime change must not hide a remote dir move: {ops:?}"
    );
}

#[test]
fn parse_iso_fingerprint_mtime() {
    assert_eq!(
        parse_mtime_ms("5:2026-01-01T00:00:00.000Z"),
        Some(1_767_225_600_000)
    );
    assert_eq!(
        parse_mtime_ms("5:2026-01-01T00:00:00Z"),
        Some(1_767_225_600_000)
    );
}

#[test]
fn classify_initial_pair_uses_same_remote_mtime() {
    let l = lstat(false, 5, 1_767_225_600_000);
    let same = rstat("u1", false, 5, "2026-01-01T00:00:00.000Z");
    assert_eq!(classify(None, Some(&l), Some(&same)), Case::Same);

    let other = rstat("u1", false, 5, "2026-02-02T00:00:00.000Z");
    assert_eq!(classify(None, Some(&l), Some(&other)), Case::BothChanged);
}

#[test]
fn remote_dir_uid_change_with_local_dir_present_plans_child_ops_only() {
    let ops = InputBuilder::new()
        .base(&["docs"], lstat(true, 0, 10), rstat("d1", true, 0, ""))
        .base(
            &["docs", "a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .local(&["docs"], lstat(true, 0, 10))
        .local(&["docs", "a.txt"], lstat(false, 5, 1000))
        .remote(&["docs"], rstat("d2", true, 0, ""))
        .remote(
            &["docs", "a.txt"],
            rstat("u2", false, 9, "2026-03-03T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![Op::DownloadFile {
            rel: vec!["docs".into(), "a.txt".into()],
            expected_local: Some(lstat(false, 5, 1000)),
        }],
        "no DownloadFile on the existing local directory itself: {ops:?}"
    );
}

#[test]
fn remote_dir_with_local_dir_missing_plans_create_dir_and_child_downloads() {
    let ops = InputBuilder::new()
        .remote(&["docs"], rstat("d1", true, 0, ""))
        .remote(
            &["docs", "a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .go();
    assert_eq!(
        ops,
        vec![
            Op::CreateLocalDir {
                rel: vec!["docs".into()],
            },
            Op::DownloadFile {
                rel: vec!["docs".into(), "a.txt".into()],
                expected_local: None,
            },
        ]
    );
}

#[test]
fn skipped_local_path_is_not_a_deletion() {
    let ops = InputBuilder::new()
        .base(
            &["a.txt"],
            lstat(false, 5, 1000),
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .remote(
            &["a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .skip(&["a.txt"])
        .go();
    assert!(
        ops.is_empty(),
        "skipped entry must not trash remote: {ops:?}"
    );
}

#[test]
fn skipped_local_entry_is_not_overwritten_by_remote_new() {
    let ops = InputBuilder::new()
        .remote(
            &["a.txt"],
            rstat("u1", false, 5, "2026-01-01T00:00:00.000Z"),
        )
        .skip(&["a.txt"])
        .go();
    assert!(
        ops.is_empty(),
        "skipped entry must not be downloaded over: {ops:?}"
    );
}
