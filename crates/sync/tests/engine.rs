//! Engine integration tests: real local filesystem + InMemoryCli remote.
//! These verify the acceptance criteria: two-way propagation, echo-free
//! idling, delete propagation both ways with safety gates, rename/move
//! detection, conflict copies, and crash recovery.

use std::path::PathBuf;

use rusty_drive_core::mock::InMemoryCli;
use rusty_drive_core::{DriveCli, NodeType, RemoteNode, RemotePath};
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

    cli.seed(
        node("u1", "root", "b.txt", NodeType::File),
        b"remote-content".to_vec(),
    )
    .await;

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
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    engine.reconcile_once().await.unwrap();

    // A transient (non-offline) listing failure: the pass must not claim
    // "up to date".
    cli.fail_all(Some(rusty_drive_core::CliErrorKind::Generic))
        .await;
    assert!(matches!(
        engine.reconcile_once().await.unwrap(),
        Outcome::Idle {
            incomplete: true,
            ..
        }
    ));

    // Back to healthy listings: complete again.
    cli.fail_all(None).await;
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
    let local_tree = scan_local(&temp.path().join("root")).unwrap();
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
