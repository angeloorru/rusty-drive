//! Engine integration tests: real local filesystem + InMemoryCli remote.
//! These verify the acceptance criteria: two-way propagation, echo-free
//! idling, delete propagation both ways with safety gates, rename/move
//! detection, conflict copies, and crash recovery.

use std::path::PathBuf;

use rusty_drive_core::login::LoginAttempt;
use rusty_drive_core::mock::InMemoryCli;
use rusty_drive_core::{
    CliErrorKind, CliVersion, DownloadOpts, DriveCli, NodeType, RemoteNode, RemotePath,
    TransferSummary, UploadOpts,
};
use rusty_drive_sync::engine::{Engine, Outcome};
use rusty_drive_sync::model::ConflictPolicy;
use rusty_drive_sync::scan::scan_local;
use rusty_drive_sync::state::StateDb;

fn node(uid: &str, parent: &str, name: &str, kind: NodeType) -> RemoteNode {
    RemoteNode {
        uid: uid.into(),
        parent_uid: Some(parent.into()),
        name: Some(name.into()),
        node_type: kind,
        size: None,
        claimed_size: None,
        modification_time: Some("2026-01-01T00:00:00.000Z".into()),
        media_type: None,
        is_shared: false,
        trash_time: None,
    }
}

async fn engine(temp: &tempfile::TempDir) -> (Engine<InMemoryCli>, InMemoryCli) {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::create_dir_all(temp.path().join("root").join(".pdw-tmp")).unwrap();
    let db = StateDb::open(&temp.path().join("root").join(".pdw-tmp").join("state.db")).unwrap();
    let engine = Engine::new(
        cli.clone(),
        temp.path().join("root"),
        RemotePath::root(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );
    (engine, cli)
}

#[tokio::test]
async fn local_files_propagate_to_remote_and_idle_echo_free() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"hello").unwrap();

    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Applied {
                settled: true,
                local_writes: false,
                ..
            }
        ),
        "a pure upload settles immediately: {out:?}"
    );

    // Remote now has the file.
    let remote = cli.list(&RemotePath::root()).await.unwrap();
    assert!(remote.iter().any(|n| n.name.as_deref() == Some("a.txt")));

    // Second pass with no changes: idle (echo prevention).
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Idle { .. }),
        "echo ops after settled sync"
    );
}

#[tokio::test]
async fn remote_files_propagate_to_local() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();

    let mut seeded = node("u1", "root", "b.txt", NodeType::File);
    seeded.claimed_size = Some(14);
    seeded.size = Some(14);
    seeded.modification_time = None;
    cli.seed(seeded, b"remote-content".to_vec()).await;

    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Applied {
                settled: true,
                local_writes: true,
                ..
            }
        ),
        "a download writes locally and settles: {out:?}"
    );
    let local = temp.path().join("root/b.txt");
    assert_eq!(std::fs::read(&local).unwrap(), b"remote-content");
    // The baseline row is keyed with the mock's claimed size: verify idle.
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Idle { .. }));
}

#[tokio::test]
async fn local_delete_trashes_remote() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    // Keep an anchor file so deleting a.txt is a normal per-file deletion
    // (an entirely emptied local root is guarded by LocalEmptied).
    std::fs::write(temp.path().join("root/keep.txt"), b"k").unwrap();
    engine.reconcile_once().await.unwrap();

    std::fs::remove_file(temp.path().join("root/a.txt")).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Applied {
                settled: true,
                local_writes: false,
                ..
            }
        ),
        "a remote trash settles immediately: {out:?}"
    );

    // Remote node is trashed, not deleted.
    let snapshot = cli.snapshot().await;
    let file = snapshot
        .iter()
        .find(|n| n.name.as_deref() == Some("a.txt"))
        .unwrap();
    assert!(
        file.trash_time.is_some(),
        "remote must be trashed, never deleted"
    );
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[tokio::test]
async fn incomplete_scan_reports_incomplete_idle() {
    let temp = tempfile::tempdir().unwrap();
    let cli = HookCli::new();
    cli.inner.set_authenticated(true).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        temp.path().join("root"),
        RemotePath::root(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );
    engine.reconcile_once().await.unwrap();

    // A transient (non-offline) listing failure: the pass must not claim
    // "up to date" (the remote-root info probe still succeeds).
    cli.fail_list(Some(CliErrorKind::Generic));
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle {
            incomplete: true,
            ..
        }
    ));

    // Back to healthy listings: complete again.
    cli.fail_list(None);
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle {
            incomplete: false,
            ..
        }
    ));
}

#[tokio::test]
async fn remote_delete_hard_deletes_local_after_one_scan() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();

    cli.trash(&[RemotePath::root().join("a.txt").unwrap()])
        .await
        .unwrap();

    // First complete scan: counter bumps, nothing removed locally. The
    // outcome asks the caller to re-scan soon instead of waiting idle.
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle {
            confirm_soon: true,
            ..
        }
    ));
    assert!(
        temp.path().join("root/a.txt").exists(),
        "first scan must not delete"
    );

    // Second pass removes the unmodified local copy outright (no OS
    // trash): Proton trash is the recovery copy.
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Applied {
                ops: 1,
                local_writes: true,
                ..
            }
        ),
        "hard delete pass: {out:?}"
    );
    assert!(
        !temp.path().join("root/a.txt").exists(),
        "second pass hard-deletes locally"
    );
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));

    // Recovery path: restoring the node remotely re-syncs it back.
    cli.restore(&[RemotePath::root().join("a.txt").unwrap()])
        .await
        .unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Applied {
                ops: 1,
                local_writes: true,
                ..
            }
        ),
        "restore re-downloads: {out:?}"
    );
    assert_eq!(std::fs::read(temp.path().join("root/a.txt")).unwrap(), b"x");
}

#[tokio::test]
async fn local_rename_propagates_as_remote_rename() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();

    std::fs::rename(
        temp.path().join("root/a.txt"),
        temp.path().join("root/b.txt"),
    )
    .unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { ops, .. } if ops > 0));

    let remote = cli.list(&RemotePath::root()).await.unwrap();
    assert!(remote.iter().any(|n| n.name.as_deref() == Some("b.txt")));
    assert!(!remote.iter().any(|n| n.name.as_deref() == Some("a.txt")));
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[tokio::test]
async fn remote_rename_propagates_as_local_move() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();

    cli.rename(&RemotePath::root().join("a.txt").unwrap(), "c.txt")
        .await
        .unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { ops, .. } if ops > 0));

    assert!(!temp.path().join("root/a.txt").exists());
    assert_eq!(std::fs::read(temp.path().join("root/c.txt")).unwrap(), b"x");
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[tokio::test]
async fn local_dir_move_propagates_without_delete_reupload() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/docs")).unwrap();
    std::fs::write(temp.path().join("root/docs/a.txt"), b"1").unwrap();
    std::fs::write(temp.path().join("root/docs/b.txt"), b"22").unwrap();
    engine.reconcile_once().await.unwrap();

    std::fs::rename(
        temp.path().join("root/docs"),
        temp.path().join("root/renamed"),
    )
    .unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { ops, .. } if ops > 0));

    let remote = cli.list(&RemotePath::root()).await.unwrap();
    assert!(remote.iter().any(|n| n.name.as_deref() == Some("renamed")));
    let sub = cli
        .list(&RemotePath::root().join("renamed").unwrap())
        .await
        .unwrap();
    assert_eq!(sub.len(), 2, "both files moved, not re-uploaded: {sub:?}");
    // Nothing trashed.
    let snapshot = cli.snapshot().await;
    assert!(
        snapshot.iter().all(|n| n.trash_time.is_none()),
        "dir move must not trash anything: {snapshot:?}"
    );
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[tokio::test]
async fn both_sides_edited_keep_both_preserves_versions() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"local-v1").unwrap();
    engine.reconcile_once().await.unwrap();

    // Both sides change after the baseline. (Sleep: mtimes are compared at
    // millisecond precision, so same-ms writes would look unchanged.)
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(temp.path().join("root/a.txt"), b"local-v2").unwrap();
    let uid = cli
        .info(&RemotePath::root().join("a.txt").unwrap())
        .await
        .unwrap()
        .uid;
    cli.seed(
        {
            let mut n = node(&uid, "root", "a.txt", NodeType::File);
            n.modification_time = Some("2026-06-01T00:00:00.000Z".into());
            n.claimed_size = Some(9);
            n.size = Some(9);
            n
        },
        b"remote-v2".to_vec(),
    )
    .await;

    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { ops, .. } if ops > 0));

    // Both versions survive locally.
    let local_tree = scan_local(&temp.path().join("root"), &Default::default())
        .unwrap()
        .tree;
    let conflict: Vec<_> = local_tree
        .keys()
        .filter(|k| k.last().is_some_and(|n| n.contains("conflict")))
        .collect();
    assert_eq!(conflict.len(), 1, "conflict copy expected: {local_tree:?}");
    let copy_path = temp.path().join("root").join(&conflict[0][0]);
    assert_eq!(std::fs::read(&copy_path).unwrap(), b"remote-v2");
    assert_eq!(
        std::fs::read(temp.path().join("root/a.txt")).unwrap(),
        b"local-v2"
    );

    // The resolution must settle: no copy-of-copy on the next passes,
    // even when the server-side stamps trail the source mtimes.
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Idle { .. }),
        "conflict resolution must settle: {out:?}"
    );
    let tree = scan_local(&temp.path().join("root"), &Default::default())
        .unwrap()
        .tree;
    let copies: Vec<_> = tree
        .keys()
        .filter(|k| k.last().is_some_and(|n| n.contains("conflict")))
        .collect();
    assert_eq!(copies.len(), 1, "no copy-of-copy: {tree:?}");
}

#[tokio::test]
async fn remote_only_tree_with_old_stamps_downloads_and_settles_without_conflict_copies() {
    // The user's report: a remote tree with an excluded dir, a folder of
    // files, and a stray file, all with old server-side stamps. The first
    // pass downloads everything; there must be no phantom both-changed
    // next pass, and no "(conflict)" copies ever appear.
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();

    cli.seed(node("u1", "root", "test", NodeType::Folder), vec![])
        .await;
    cli.seed(node("u2", "root", "test2", NodeType::Folder), vec![])
        .await;
    for (uid, name) in [
        ("u3", "a.txt"),
        ("u4", "b.txt"),
        ("u5", "c.txt"),
        ("u6", "d.txt"),
        ("u7", "e.txt"),
    ] {
        let mut n = node(uid, "u2", name, NodeType::File);
        n.claimed_size = Some(5);
        n.size = Some(5);
        // Old stamp: whatever mtime the CLI writes locally can never
        // equal it, so any local-mtime comparison reads as a change.
        n.modification_time = Some("2026-06-01T00:00:00.000Z".into());
        cli.seed(n, b"hello".to_vec()).await;
    }
    let mut stray = node("u8", "root", "test.txt", NodeType::File);
    stray.claimed_size = Some(4);
    stray.size = Some(4);
    stray.modification_time = Some("2026-06-01T00:00:00.000Z".into());
    cli.seed(stray, b"test".to_vec()).await;

    engine
        .db
        .set_exclusions(&[vec!["test".to_string()]].into_iter().collect())
        .unwrap();

    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { settled: true, .. }),
        "downloads must settle on the first pass: {out:?}"
    );
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Idle {
                incomplete: false,
                ..
            }
        ),
        "no phantom conflict pass after downloads: {out:?}"
    );
    let tree = scan_local(&temp.path().join("root"), &Default::default())
        .unwrap()
        .tree;
    assert!(
        !tree
            .keys()
            .any(|k| k.last().is_some_and(|n| n.contains("conflict"))),
        "no conflict copies: {tree:?}"
    );
    assert!(
        !tree.contains_key(&vec!["test".to_string()]),
        "excluded dir must not download: {tree:?}"
    );
}

#[tokio::test]
async fn local_edit_crossing_a_second_boundary_settles_without_conflict_copies() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    // A plausible upload-stamp clock, like the real CLI's server-side
    // modificationTime: the upload stamp lags the local edit time.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    cli.set_clock_ms(now).await;

    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"v1").unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { .. }),
        "initial upload: {out:?}"
    );
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));

    // The edit happens in a different second than the upload: the remote
    // fingerprint must still verify against the local file, otherwise the
    // next pass sees a phantom both-changed and starts making conflict
    // copies on every pass.
    std::thread::sleep(std::time::Duration::from_millis(1200));
    std::fs::write(temp.path().join("root/a.txt"), b"v2-longer").unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { settled: true, .. }),
        "a plain local edit must verify and settle: {out:?}"
    );
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Idle { .. }),
        "no follow-up pass after a settled edit: {out:?}"
    );
    let tree = scan_local(&temp.path().join("root"), &Default::default())
        .unwrap()
        .tree;
    assert!(
        !tree
            .keys()
            .any(|k| k.last().is_some_and(|n| n.contains("conflict"))),
        "no conflict copies from a plain edit: {tree:?}"
    );
}

#[tokio::test]
async fn failed_batch_recovers_on_next_pass() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();

    // A new local file appears while the CLI is offline: the pass reports
    // Offline and nothing is baselined.
    std::fs::write(temp.path().join("root/b.txt"), b"y").unwrap();
    cli.fail_all(Some(rusty_drive_core::CliErrorKind::Offline))
        .await;
    assert_eq!(engine.reconcile_once().await.unwrap(), Outcome::Offline);

    // Next pass (online): the file uploads normally and the state settles.
    cli.fail_all(None).await;
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { ops, .. } if ops > 0));
    let remote = cli.list(&RemotePath::root()).await.unwrap();
    assert_eq!(remote.len(), 2);
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[tokio::test]
async fn offline_after_baseline_is_not_idle() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));

    // Offline with a settled baseline must never read as "up to date".
    cli.fail_all(Some(rusty_drive_core::CliErrorKind::Offline))
        .await;
    assert_eq!(engine.reconcile_once().await.unwrap(), Outcome::Offline);

    // Back online: still idle, nothing was planned while offline.
    cli.fail_all(None).await;
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[tokio::test]
async fn offline_deeper_remote_root_reports_offline() {
    let temp = tempfile::tempdir().unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        temp.path().join("root"),
        RemotePath::parse("/my-files/Synced").unwrap(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );

    // The deeper root probes with `info`; offline there is Offline, not a
    // create-folder error.
    cli.fail_all(Some(rusty_drive_core::CliErrorKind::Offline))
        .await;
    assert_eq!(engine.reconcile_once().await.unwrap(), Outcome::Offline);
}

#[tokio::test]
async fn local_folder_delete_trashes_remote_in_one_pass() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/docs")).unwrap();
    std::fs::write(temp.path().join("root/docs/a.txt"), b"1").unwrap();
    std::fs::write(temp.path().join("root/docs/b.txt"), b"22").unwrap();
    std::fs::write(temp.path().join("root/keep.txt"), b"k").unwrap();
    engine.reconcile_once().await.unwrap();
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));

    // Removing a whole local folder mirrors in a single pass: the dir and
    // both files go to the remote trash (no double-scan confirmation for
    // locally initiated deletions).
    std::fs::remove_dir_all(temp.path().join("root/docs")).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { ops: 3, .. }));
    let snapshot = cli.snapshot().await;
    let trashed: Vec<_> = snapshot
        .iter()
        .filter(|n| n.trash_time.is_some())
        .map(|n| n.name.as_deref().unwrap_or("?"))
        .collect();
    assert_eq!(trashed.len(), 3, "dir + both files trashed: {trashed:?}");
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[tokio::test]
async fn local_edit_after_settle_reuploads() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"v1").unwrap();
    engine.reconcile_once().await.unwrap();
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));

    std::fs::write(temp.path().join("root/a.txt"), b"v2-longer").unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { ops, .. } if ops > 0));
    let content = cli
        .content_of(
            &cli.info(&RemotePath::root().join("a.txt").unwrap())
                .await
                .unwrap()
                .uid,
        )
        .await;
    assert_eq!(content.as_deref(), Some(&b"v2-longer"[..]));
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[allow(dead_code)]
fn _pathbuf(_: PathBuf) {}

#[tokio::test]
async fn engine_reports_progress_and_creates_remote_root() {
    let temp = tempfile::tempdir().unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        temp.path().join("root"),
        // A deeper root: ensure_remote_root probes and creates it.
        RemotePath::parse("/my-files/Synced").unwrap(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );

    let (tx, rx) = crossbeam_channel::unbounded::<usize>();
    engine.set_progress(tx);
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { ops, .. } if ops > 0));
    let counts: Vec<usize> = rx.try_iter().collect();
    assert!(!counts.is_empty(), "progress events flowed");
}

#[tokio::test]
async fn both_deleted_row_is_pruned_and_never_confirms() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();
    assert_eq!(engine.db.rows().unwrap().len(), 1);

    // Both sides disappear before any scan sees the remote deletion.
    std::fs::remove_file(temp.path().join("root/a.txt")).unwrap();
    cli.trash(&[RemotePath::root().join("a.txt").unwrap()])
        .await
        .unwrap();

    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Idle {
                confirm_soon: false,
                incomplete: false
            }
        ),
        "both-deleted must not keep confirm_soon true: {out:?}"
    );
    assert!(
        engine.db.rows().unwrap().is_empty(),
        "both-deleted baseline row must be pruned"
    );
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle {
            confirm_soon: false,
            incomplete: false
        }
    ));
}

// ---------- audit fixes: local root / empty folder safety, dir deletes, baselining ----------

#[tokio::test]
async fn local_root_missing_reports_dedicated_error() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, _cli) = engine(&temp).await;
    std::fs::remove_dir_all(temp.path().join("root")).unwrap();
    let err = engine.reconcile_once().await.unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::LocalRootMissing),
        "missing local root must be classified: {err:?}"
    );
    assert_eq!(err.to_string(), "local sync folder is missing");
}

#[tokio::test]
async fn emptied_local_folder_requires_explicit_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();
    assert_eq!(engine.db.rows().unwrap().len(), 1);

    // User deletes everything: empty local scan + non-empty baseline.
    std::fs::remove_file(temp.path().join("root/a.txt")).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert_eq!(out, Outcome::LocalEmptied);
    assert_eq!(engine.db.rows().unwrap().len(), 1, "baseline untouched");
    let snapshot = cli.snapshot().await;
    assert!(
        snapshot
            .iter()
            .any(|n| n.name.as_deref() == Some("a.txt") && n.trash_time.is_none()),
        "remote must not be trashed: {snapshot:?}"
    );
    // Still protected on the next pass without the explicit override.
    assert_eq!(
        engine.reconcile_once().await.unwrap(),
        Outcome::LocalEmptied
    );

    // Explicit confirmation lets this one pass mirror the deletion.
    engine.allow_local_emptied_deletions();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { ops: 1, .. }),
        "confirmed delete pass: {out:?}"
    );
    let snapshot = cli.snapshot().await;
    assert!(
        snapshot
            .iter()
            .any(|n| n.name.as_deref() == Some("a.txt") && n.trash_time.is_some()),
        "remote trashed after confirmation: {snapshot:?}"
    );
    // One-shot flag: a later empty pass with baseline is not affected.
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[tokio::test]
async fn remote_folder_delete_removes_local_tree_without_conflict_or_reupload() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/docs")).unwrap();
    std::fs::write(temp.path().join("root/docs/a.txt"), b"1").unwrap();
    std::fs::write(temp.path().join("root/docs/b.txt"), b"22").unwrap();
    engine.reconcile_once().await.unwrap();
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));

    cli.trash(&[RemotePath::root().join("docs").unwrap()])
        .await
        .unwrap();
    // First complete scan bumps the remote-missing counter.
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle {
            confirm_soon: true,
            ..
        }
    ));
    // Second pass deletes the children then the parent dir; removing the
    // children mutates the parent mtime, which must not turn this into a
    // conflict (or a later re-upload).
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { .. }),
        "remote folder delete pass: {out:?}"
    );
    assert!(
        !temp.path().join("root/docs").exists(),
        "folder must be gone locally"
    );
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
    let root_list = cli.list(&RemotePath::root()).await.unwrap();
    assert!(
        root_list.is_empty(),
        "deleted folder must not be re-uploaded: {root_list:?}"
    );
}

#[tokio::test]
async fn initial_identical_pair_is_baselined_and_first_edit_uploads() {
    let temp = tempfile::tempdir().unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"hello").unwrap();
    let local = scan_local(&temp.path().join("root"), &Default::default())
        .unwrap()
        .tree;
    let local_stat = local[&vec!["a.txt".to_string()]].clone();

    // Remote has the identical file (same size/mtime second).
    let mut remote_node = node("u1", "root", "a.txt", NodeType::File);
    remote_node.claimed_size = Some(5);
    remote_node.size = Some(5);
    remote_node.modification_time = Some(local_stat.mtime_ms.to_string());
    cli.seed(remote_node, b"hello".to_vec()).await;

    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        temp.path().join("root"),
        RemotePath::root(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Idle { .. }), "initial pair: {out:?}");
    assert!(
        engine
            .db
            .rows()
            .unwrap()
            .contains_key(&vec!["a.txt".to_string()]),
        "identical initial pair must be baselined"
    );

    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(temp.path().join("root/a.txt"), b"hello edited").unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { ops: 1, .. }),
        "first local edit after identical initial sync must upload: {out:?}"
    );
    let tree = scan_local(&temp.path().join("root"), &Default::default())
        .unwrap()
        .tree;
    assert!(
        !tree
            .keys()
            .any(|k| k.last().is_some_and(|n| n.contains("conflict"))),
        "no conflict copy expected: {tree:?}"
    );
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

#[tokio::test]
async fn symlink_at_baselined_path_does_not_trash_remote() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();

    std::fs::remove_file(temp.path().join("root/a.txt")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("elsewhere.txt", temp.path().join("root/a.txt")).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Idle { .. }),
        "skipped symlink must not be treated as a deletion: {out:?}"
    );
    let snapshot = cli.snapshot().await;
    assert!(
        snapshot
            .iter()
            .any(|n| n.name.as_deref() == Some("a.txt") && n.trash_time.is_none()),
        "remote copy must survive: {snapshot:?}"
    );
}

#[tokio::test]
async fn remote_invalid_names_do_not_abort_the_pass() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/local.txt"), b"x").unwrap();
    cli.seed(
        node("u1", "root", "a/b.txt", NodeType::File),
        b"bad".to_vec(),
    )
    .await;
    cli.seed(node("u2", "root", "..", NodeType::Folder), vec![])
        .await;
    cli.seed(node("u3", "root", ".pdw-tmp", NodeType::Folder), vec![])
        .await;
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { .. }),
        "pass must complete despite invalid remote names: {out:?}"
    );
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
    assert!(temp.path().join("root/local.txt").exists());
}

#[tokio::test]
async fn engine_creation_cleans_stale_staging_dirs() {
    let temp = tempfile::tempdir().unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let staging = temp.path().join("staging");
    std::fs::create_dir_all(staging.join("op-123-0")).unwrap();
    std::fs::write(staging.join("op-123-0/partial.bin"), b"x").unwrap();
    std::fs::write(staging.join("keep.txt"), b"keep").unwrap();
    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let _engine = Engine::new(
        cli.clone(),
        temp.path().join("root"),
        RemotePath::root(),
        db,
        ConflictPolicy::KeepBoth,
        staging.clone(),
        temp.path().join("quarantine"),
    );
    assert!(
        !staging.join("op-123-0").exists(),
        "leftover op staging dirs must be cleaned at startup"
    );
    assert!(staging.join("keep.txt").exists(), "unrelated files stay");
}

#[tokio::test]
async fn non_my_files_remote_root_must_already_exist() {
    let temp = tempfile::tempdir().unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        temp.path().join("root"),
        RemotePath::parse("/shared-with-me/abc").unwrap(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );
    let err = engine.reconcile_once().await.unwrap_err();
    assert!(
        err.to_string().contains("does not exist"),
        "missing non-/my-files root must surface: {err:?}"
    );
    let root_list = cli.list(&RemotePath::root()).await.unwrap();
    assert!(
        root_list.is_empty(),
        "must not create /my-files/abc instead: {root_list:?}"
    );
}

// ---------- scriptable CLI wrapper for mid-pass races / partial failures ----------

/// Wraps `InMemoryCli` with two test hooks: fail download calls matching a
/// path substring, and mutate the downloaded remote node right after a
/// successful download (simulating a concurrent remote edit before the
/// engine's post-apply rescan).
#[derive(Clone)]
struct HookCli {
    inner: InMemoryCli,
    fail_download: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    fail_list: std::sync::Arc<std::sync::Mutex<Option<CliErrorKind>>>,
    mutate_after_download: std::sync::Arc<std::sync::Mutex<bool>>,
}

impl HookCli {
    fn new() -> Self {
        Self {
            inner: InMemoryCli::new(),
            fail_download: std::sync::Arc::new(std::sync::Mutex::new(None)),
            fail_list: std::sync::Arc::new(std::sync::Mutex::new(None)),
            mutate_after_download: std::sync::Arc::new(std::sync::Mutex::new(false)),
        }
    }

    fn fail_list(&self, kind: Option<CliErrorKind>) {
        *self.fail_list.lock().unwrap() = kind;
    }

    fn fail_download_containing(&self, pattern: &str) {
        *self.fail_download.lock().unwrap() = Some(pattern.to_string());
    }

    fn clear_fail_download(&self) {
        *self.fail_download.lock().unwrap() = None;
    }

    fn mutate_after_download(&self, value: bool) {
        *self.mutate_after_download.lock().unwrap() = value;
    }
}

impl DriveCli for HookCli {
    async fn version(&self) -> rusty_drive_core::Result<CliVersion> {
        self.inner.version().await
    }

    async fn login(&self) -> rusty_drive_core::Result<LoginAttempt> {
        self.inner.login().await
    }

    async fn logout(&self) -> rusty_drive_core::Result<()> {
        self.inner.logout().await
    }

    async fn list(&self, path: &RemotePath) -> rusty_drive_core::Result<Vec<RemoteNode>> {
        if let Some(kind) = *self.fail_list.lock().unwrap() {
            return Err(rusty_drive_core::Error::CliFailed {
                code: Some(1),
                kind,
                stderr: format!("injected list failure ({kind})"),
            });
        }
        self.inner.list(path).await
    }

    async fn info(&self, path: &RemotePath) -> rusty_drive_core::Result<RemoteNode> {
        self.inner.info(path).await
    }

    async fn size(&self, path: &RemotePath) -> rusty_drive_core::Result<u64> {
        self.inner.size(path).await
    }

    async fn create_folder(
        &self,
        parent: &RemotePath,
        name: &str,
    ) -> rusty_drive_core::Result<RemoteNode> {
        self.inner.create_folder(parent, name).await
    }

    async fn upload(
        &self,
        local: &[std::path::PathBuf],
        parent: &RemotePath,
        opts: &UploadOpts,
    ) -> rusty_drive_core::Result<TransferSummary> {
        self.inner.upload(local, parent, opts).await
    }

    async fn download(
        &self,
        remote: &[RemotePath],
        local_dir: &std::path::Path,
        opts: &DownloadOpts,
    ) -> rusty_drive_core::Result<TransferSummary> {
        {
            let fail = self.fail_download.lock().unwrap();
            if let Some(pattern) = fail.as_ref() {
                if remote.iter().any(|p| p.as_str().contains(pattern.as_str())) {
                    return Err(rusty_drive_core::Error::CliFailed {
                        code: Some(1),
                        kind: CliErrorKind::Generic,
                        stderr: format!("injected download failure for {pattern}"),
                    });
                }
            }
        }
        let summary = self.inner.download(remote, local_dir, opts).await?;
        let mutate = {
            let mut flag = self.mutate_after_download.lock().unwrap();
            std::mem::take(&mut *flag)
        };
        if mutate {
            if let Some(path) = remote.first() {
                if let Some(name) = path.file_name() {
                    let changed = b"changed-on-remote-during-apply";
                    let mut replacement = node("u-mutated", "root", &name, NodeType::File);
                    replacement.claimed_size = Some(changed.len() as u64);
                    replacement.size = Some(changed.len() as u64);
                    replacement.modification_time = Some("2026-12-01T00:00:00.000Z".into());
                    self.inner.seed(replacement, changed.to_vec()).await;
                }
            }
        }
        Ok(summary)
    }

    async fn rename(&self, path: &RemotePath, new_name: &str) -> rusty_drive_core::Result<()> {
        self.inner.rename(path, new_name).await
    }

    async fn move_nodes(
        &self,
        paths: &[RemotePath],
        target_parent: &RemotePath,
    ) -> rusty_drive_core::Result<()> {
        self.inner.move_nodes(paths, target_parent).await
    }

    async fn trash(&self, paths: &[RemotePath]) -> rusty_drive_core::Result<()> {
        self.inner.trash(paths).await
    }

    async fn restore(&self, paths: &[RemotePath]) -> rusty_drive_core::Result<()> {
        self.inner.restore(paths).await
    }
}

#[tokio::test]
async fn remote_edit_before_post_scan_is_not_baselined() {
    let temp = tempfile::tempdir().unwrap();
    let cli = HookCli::new();
    cli.inner.set_authenticated(true).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let mut seeded = node("u1", "root", "a.txt", NodeType::File);
    seeded.claimed_size = Some(14);
    seeded.size = Some(14);
    seeded.modification_time = None;
    cli.inner.seed(seeded, b"remote-content".to_vec()).await;
    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        temp.path().join("root"),
        RemotePath::root(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );

    // The remote changes after the download lands but before the post-op
    // rescan: the mismatched pair must not be frozen as synchronized.
    cli.mutate_after_download(true);
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { settled: false, .. }),
        "mismatched post-op pair must not settle: {out:?}"
    );
    assert_eq!(
        std::fs::read(temp.path().join("root/a.txt")).unwrap(),
        b"remote-content"
    );
    let rows = engine.db.rows().unwrap();
    assert!(
        !rows.contains_key(&vec!["a.txt".to_string()]),
        "changed remote must not be baselined: {rows:?}"
    );
}

#[tokio::test]
async fn partial_batch_failure_baselines_applied_prefix_without_conflicts() {
    let temp = tempfile::tempdir().unwrap();
    let cli = HookCli::new();
    cli.inner.set_authenticated(true).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();

    cli.inner
        .seed(node("d1", "root", "docs1", NodeType::Folder), vec![])
        .await;
    let mut a = node("u1", "d1", "a.txt", NodeType::File);
    a.claimed_size = Some(3);
    a.size = Some(3);
    a.modification_time = None;
    cli.inner.seed(a, b"one".to_vec()).await;
    cli.inner
        .seed(node("d2", "root", "docs2", NodeType::Folder), vec![])
        .await;
    let mut b = node("u2", "d2", "b.txt", NodeType::File);
    b.claimed_size = Some(3);
    b.size = Some(3);
    b.modification_time = None;
    cli.inner.seed(b, b"two".to_vec()).await;

    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        temp.path().join("root"),
        RemotePath::root(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );

    // Second download batch fails after the first parent's batch applied.
    cli.fail_download_containing("docs2");
    let err = engine.reconcile_once().await.unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Core(_)),
        "apply error must propagate: {err:?}"
    );
    let rows = engine.db.rows().unwrap();
    assert!(
        rows.contains_key(&vec!["docs1".to_string(), "a.txt".to_string()]),
        "fully applied prefix must be baselined: {rows:?}"
    );
    assert!(
        !rows.contains_key(&vec!["docs2".to_string(), "b.txt".to_string()]),
        "failed op must not be baselined: {rows:?}"
    );

    cli.clear_fail_download();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { ops, .. } if ops > 0),
        "next pass finishes the remaining download: {out:?}"
    );
    assert_eq!(
        std::fs::read(temp.path().join("root/docs1/a.txt")).unwrap(),
        b"one"
    );
    assert_eq!(
        std::fs::read(temp.path().join("root/docs2/b.txt")).unwrap(),
        b"two"
    );
    let tree = scan_local(&temp.path().join("root"), &Default::default())
        .unwrap()
        .tree;
    assert!(
        !tree
            .keys()
            .any(|k| k.last().is_some_and(|n| n.contains("conflict"))),
        "applied prefix must not fabricate conflict copies: {tree:?}"
    );
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle { .. }
    ));
}

// ---------- failure handling and safety gates ----------

#[tokio::test]
async fn missing_local_root_is_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    let mut engine = Engine::new(
        cli.clone(),
        temp.path().join("does-not-exist"),
        RemotePath::root(),
        db,
        ConflictPolicy::KeepBoth,
        temp.path().join("staging"),
        temp.path().join("quarantine"),
    );
    let err = engine.reconcile_once().await.unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::LocalRootMissing),
        "{err:?}"
    );
}

#[tokio::test]
async fn offline_listing_failure_skips_pass() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    // The first gated call is ensure_remote_root's info; the first remote
    // listing is the second. An offline-class listing failure makes the
    // scan "cannot tell", which skips the whole pass.
    cli.fail_call(2, CliErrorKind::Offline).await;
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Offline), "{out:?}");
}

#[tokio::test]
async fn emptied_local_root_guards_mass_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();

    std::fs::remove_file(temp.path().join("root/a.txt")).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::LocalEmptied), "{out:?}");
    assert!(
        cli.snapshot()
            .await
            .iter()
            .any(|n| n.name.as_deref() == Some("a.txt") && n.trash_time.is_none()),
        "the guard refuses to plan before the override"
    );

    // The one-shot override lets the next pass plan the deletion.
    engine.allow_local_emptied_deletions();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Applied {
                ops: 1,
                settled: true,
                local_writes: false,
            }
        ),
        "{out:?}"
    );
    assert!(
        cli.snapshot()
            .await
            .iter()
            .any(|n| n.name.as_deref() == Some("a.txt") && n.trash_time.is_some())
    );
}

#[tokio::test]
async fn both_sides_deleted_prunes_baseline_row() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    std::fs::write(temp.path().join("root/keep.txt"), b"k").unwrap();
    engine.reconcile_once().await.unwrap();

    std::fs::remove_file(temp.path().join("root/a.txt")).unwrap();
    cli.trash(&[RemotePath::root().join("a.txt").unwrap()])
        .await
        .unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Idle {
                confirm_soon: false,
                ..
            }
        ),
        "{out:?}"
    );
    let rows = engine.db.rows().unwrap();
    assert!(
        !rows.contains_key(&vec!["a.txt".to_string()]),
        "a both-deleted row is pruned, not counted"
    );
    assert!(rows.contains_key(&vec!["keep.txt".to_string()]));
}

#[tokio::test]
async fn post_apply_incomplete_scan_reports_unsettled() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    // A node whose name collides with the reserved trash section: listing
    // /my-files/trash fails, so every remote scan is incomplete.
    cli.seed(node("uT", "root", "trash", NodeType::Folder), vec![])
        .await;
    let mut seeded = node("u1", "root", "b.txt", NodeType::File);
    seeded.claimed_size = Some(11);
    seeded.size = Some(11);
    cli.seed(seeded, b"remote-data".to_vec()).await;

    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Applied {
                settled: false,
                local_writes: true,
                ..
            }
        ),
        "{out:?}"
    );
    assert!(temp.path().join("root/b.txt").is_file());
}

#[tokio::test]
async fn failed_first_op_propagates_error() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/docs")).unwrap();
    // calls: 1 = info(root), 2 = list(root), 3 = create_folder(docs).
    cli.fail_call(3, CliErrorKind::Generic).await;
    let err = engine.reconcile_once().await.unwrap_err();
    assert_eq!(err.kind(), Some(CliErrorKind::Generic), "{err:?}");
    assert!(
        engine.db.rows().unwrap().is_empty(),
        "nothing applied, nothing baselined"
    );
}

#[tokio::test]
async fn failed_mid_batch_reconciles_applied_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/docs")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    std::fs::write(temp.path().join("root/docs/b.txt"), b"y").unwrap();
    // calls: 1 info, 2 list(root), 3 create_folder(docs), 4 upload
    // [a.txt], 5 upload [docs/b.txt].
    cli.fail_call(5, CliErrorKind::Generic).await;
    let err = engine.reconcile_once().await.unwrap_err();
    assert_eq!(err.kind(), Some(CliErrorKind::Generic), "{err:?}");
    let rows = engine.db.rows().unwrap();
    assert!(rows.contains_key(&vec!["a.txt".to_string()]));
    assert!(rows.contains_key(&vec!["docs".to_string()]));
    assert!(
        !rows.contains_key(&vec!["docs".to_string(), "b.txt".to_string()]),
        "the failed op itself stays unbaselined"
    );
}

#[tokio::test]
async fn post_op_stat_disagreement_stays_unsettled() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    // A real (verifiable) mtime plus a claimed size the downloaded bytes
    // can never match: the post-op pair never agrees, so the pass reports
    // unsettled and re-plans next cycle.
    let mut seeded = node("u1", "root", "b.txt", NodeType::File);
    seeded.claimed_size = Some(999);
    seeded.size = Some(999);
    cli.seed(seeded, b"tiny".to_vec()).await;

    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Applied {
                settled: false,
                local_writes: true,
                ..
            }
        ),
        "{out:?}"
    );
    assert_eq!(
        std::fs::read(temp.path().join("root/b.txt")).unwrap(),
        b"tiny"
    );
}

#[tokio::test]
async fn remote_deletion_flows_through_two_passes() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    std::fs::write(temp.path().join("root/keep.txt"), b"k").unwrap();
    engine.reconcile_once().await.unwrap();

    cli.trash(&[RemotePath::root().join("a.txt").unwrap()])
        .await
        .unwrap();
    // First pass only counts the missing remote side (safety counter).
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Idle {
                confirm_soon: true,
                incomplete: false
            }
        ),
        "{out:?}"
    );
    // Second pass removes the unmodified local copy outright.
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Applied {
                settled: true,
                local_writes: true,
                ..
            }
        ),
        "{out:?}"
    );
    assert!(!temp.path().join("root/a.txt").exists());
    assert!(temp.path().join("root/keep.txt").exists());
}
