//! Selective sync (exclusions) tests: scan pruning, baseline shielding,
//! the ancestor-operation guard, and the state db round trip.
//! Excluded paths never sync in either direction and are never deleted.

use std::collections::HashSet;

use rusty_drive_core::mock::InMemoryCli;
use rusty_drive_core::{DriveCli, NodeType, RemoteNode, RemotePath};
use rusty_drive_sync::engine::{Engine, Outcome};
use rusty_drive_sync::model::ConflictPolicy;
use rusty_drive_sync::scan::{scan_local, scan_remote};
use rusty_drive_sync::state::StateDb;

fn rel(segments: &[&str]) -> Vec<String> {
    segments.iter().map(|s| s.to_string()).collect()
}

fn set(paths: &[&[&str]]) -> HashSet<Vec<String>> {
    paths.iter().map(|p| rel(p)).collect()
}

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

#[test]
fn state_db_exclusions_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let mut db = StateDb::open(&temp.path().join("state.db")).unwrap();
    assert!(
        db.exclusions().unwrap().is_empty(),
        "absent key = empty set"
    );

    let exclusions = set(&[&["docs", "private"], &["video.mp4"]]);
    db.set_exclusions(&exclusions).unwrap();
    assert_eq!(db.exclusions().unwrap(), exclusions);

    // Replacing with an empty set clears them (pair change flow).
    db.set_exclusions(&HashSet::new()).unwrap();
    assert!(db.exclusions().unwrap().is_empty());
}

#[test]
fn state_db_corrupt_exclusions_fail_closed() {
    let temp = tempfile::tempdir().unwrap();
    let db = StateDb::open(&temp.path().join("state.db")).unwrap();
    db.conn
        .execute(
            "INSERT INTO meta (key, value) VALUES ('exclusions', 'not json')",
            [],
        )
        .unwrap();
    assert!(db.exclusions().is_err(), "corrupt value must be an error");
}

#[test]
fn local_scan_prunes_excluded_paths_into_skipped() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("docs")).unwrap();
    std::fs::create_dir_all(temp.path().join("drop")).unwrap();
    std::fs::write(temp.path().join("docs/a.txt"), b"keep").unwrap();
    std::fs::write(temp.path().join("drop/b.txt"), b"drop").unwrap();
    std::fs::write(temp.path().join("video.mp4"), b"drop").unwrap();

    let scan = scan_local(temp.path(), &set(&[&["drop"], &["video.mp4"]])).unwrap();
    assert!(scan.tree.contains_key(&rel(&["docs"])));
    assert!(scan.tree.contains_key(&rel(&["docs", "a.txt"])));
    assert!(
        !scan.tree.contains_key(&rel(&["drop"])),
        "excluded dir must not be in the tree"
    );
    assert!(
        !scan.tree.contains_key(&rel(&["video.mp4"])),
        "excluded file must not be in the tree"
    );
    assert!(
        scan.skipped.contains(&rel(&["drop"])),
        "excluded dir must be recorded as skipped"
    );
    assert!(scan.skipped.contains(&rel(&["video.mp4"])));
}

#[tokio::test]
async fn remote_scan_prunes_excluded_paths() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(node("u1", "root", "docs", NodeType::Folder), vec![])
        .await;
    cli.seed(node("u2", "u1", "a.txt", NodeType::File), b"keep".to_vec())
        .await;
    cli.seed(node("u3", "root", "drop", NodeType::Folder), vec![])
        .await;
    cli.seed(node("u4", "u3", "b.txt", NodeType::File), b"drop".to_vec())
        .await;
    cli.seed(
        node("u5", "root", "video.mp4", NodeType::File),
        b"drop".to_vec(),
    )
    .await;

    let scan = scan_remote(
        &cli,
        &RemotePath::root(),
        &set(&[&["drop"], &["video.mp4"]]),
    )
    .await
    .unwrap();
    assert!(scan.complete);
    assert!(scan.tree.contains_key(&rel(&["docs", "a.txt"])));
    assert!(
        !scan.tree.contains_key(&rel(&["drop"])),
        "excluded dir must not be in the tree"
    );
    assert!(
        !scan.tree.iter().any(|(_, s)| s.uid == "u4"),
        "excluded dir must never be listed"
    );
    assert!(
        !scan.tree.iter().any(|(_, s)| s.uid == "u5"),
        "excluded file must not be in the tree"
    );
}

#[tokio::test]
async fn excluded_subtree_freezes_and_survives() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, _cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/drop")).unwrap();
    std::fs::write(temp.path().join("root/drop/b.txt"), b"one").unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"keep").unwrap();

    // Initial sync uploads everything.
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { settled: true, .. }));
    assert!(
        engine
            .db
            .rows()
            .unwrap()
            .contains_key(&rel(&["drop", "b.txt"])),
        "baseline covers the subtree before exclusion"
    );

    // Exclude "drop": the next pass must plan nothing and must keep the
    // shielded baseline rows in the db.
    engine.db.set_exclusions(&set(&[&["drop"]])).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Idle {
                incomplete: false,
                ..
            }
        ),
        "exclusion must not plan anything: {out:?}"
    );
    assert!(
        engine
            .db
            .rows()
            .unwrap()
            .contains_key(&rel(&["drop", "b.txt"])),
        "excluded baseline rows must stay in the db (shielded)"
    );

    // A local edit inside the excluded subtree must not upload.
    std::fs::write(temp.path().join("root/drop/b.txt"), b"two").unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Idle {
                incomplete: false,
                ..
            }
        ),
        "excluded local edits must never upload: {out:?}"
    );

    // Un-excluding resumes normal reconciliation: the pending local edit
    // uploads.
    engine.db.set_exclusions(&HashSet::new()).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { .. }),
        "un-excluding must resume syncing: {out:?}"
    );
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Idle { .. }));
}

#[tokio::test]
async fn excluded_remote_files_never_download() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root")).unwrap();

    let mut seeded = node("u1", "root", "drop", NodeType::Folder);
    seeded.claimed_size = Some(0);
    cli.seed(seeded, vec![]).await;
    let mut file = node("u2", "u1", "secret.bin", NodeType::File);
    file.claimed_size = Some(6);
    file.size = Some(6);
    cli.seed(file, b"secret".to_vec()).await;

    // Exclude the folder before the first pass: nothing downloads.
    engine.db.set_exclusions(&set(&[&["drop"]])).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(
            out,
            Outcome::Idle {
                incomplete: false,
                ..
            }
        ),
        "excluded remote content must not download: {out:?}"
    );
    assert!(
        !temp.path().join("root/drop").exists(),
        "excluded folder must not appear locally"
    );
}

#[tokio::test]
async fn deleting_an_ancestor_of_an_exclusion_pauses() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, _cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/photos/sub")).unwrap();
    std::fs::write(temp.path().join("root/photos/sub/b.txt"), b"x").unwrap();
    std::fs::write(temp.path().join("root/photos/a.txt"), b"y").unwrap();
    // Kept outside so the local scan is not empty (the empty-folder guard
    // would fire first and mask the exclusion guard).
    std::fs::write(temp.path().join("root/keep.txt"), b"k").unwrap();

    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { settled: true, .. }));

    engine
        .db
        .set_exclusions(&set(&[&["photos", "sub"]]))
        .unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Idle { .. }));

    // Delete the whole "photos" folder locally: the pass must refuse to
    // mirror that as a recursive remote deletion (it would delete the
    // excluded subtree on the cloud).
    std::fs::remove_dir_all(temp.path().join("root/photos")).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    match out {
        Outcome::ExclusionAncestor { rel: caught } => {
            assert_eq!(caught, rel(&["photos"]), "the ancestor op is refused");
        }
        other => panic!("expected ExclusionAncestor, got {other:?}"),
    }
    // The remote still holds the excluded subtree.
    assert!(
        engine
            .db
            .rows()
            .unwrap()
            .contains_key(&rel(&["photos", "sub", "b.txt"])),
        "excluded baseline rows must survive the refused pass"
    );
}

#[tokio::test]
async fn renaming_an_ancestor_of_an_exclusion_pauses() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, _cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/photos/sub")).unwrap();
    std::fs::write(temp.path().join("root/photos/sub/b.txt"), b"x").unwrap();

    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { settled: true, .. }));

    engine
        .db
        .set_exclusions(&set(&[&["photos", "sub"]]))
        .unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Idle { .. }));

    // Rename "photos" -> "media" locally: the recursive local move would
    // drag the excluded subtree along (and silently re-include it on the
    // remote side), so the pass refuses.
    std::fs::rename(
        temp.path().join("root/photos"),
        temp.path().join("root/media"),
    )
    .unwrap();
    let out = engine.reconcile_once().await.unwrap();
    match out {
        Outcome::ExclusionAncestor { rel: caught } => {
            assert_eq!(caught, rel(&["photos"]), "the ancestor move is refused");
        }
        other => panic!("expected ExclusionAncestor, got {other:?}"),
    }
}

#[tokio::test]
async fn reinclude_after_local_delete_restores_from_remote() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/docs")).unwrap();
    std::fs::write(temp.path().join("root/docs/a.txt"), b"content").unwrap();
    std::fs::write(temp.path().join("root/keep.txt"), b"k").unwrap();

    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { settled: true, .. }));

    // Exclude docs, then delete it locally while excluded: the remote
    // copy stays untouched and the deletion is invisible.
    engine.db.set_exclusions(&set(&[&["docs"]])).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Idle { .. }));
    std::fs::remove_dir_all(temp.path().join("root/docs")).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Idle { .. }),
        "excluded local deletion must be invisible: {out:?}"
    );
    let remote = cli.list(&RemotePath::root()).await.unwrap();
    assert!(
        remote.iter().any(|n| n.name.as_deref() == Some("docs")),
        "remote folder must survive the local deletion"
    );

    // Re-include: the remote copy is the survivor and re-downloads; it
    // must never be trashed.
    engine.db.set_exclusions(&HashSet::new()).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { .. }),
        "re-inclusion must re-download the survivor: {out:?}"
    );
    assert!(
        temp.path().join("root/docs/a.txt").exists(),
        "docs must be restored locally"
    );
    let remote = cli.list(&RemotePath::root()).await.unwrap();
    assert!(
        remote.iter().any(|n| n.name.as_deref() == Some("docs")),
        "remote folder must never be trashed by re-inclusion"
    );
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Idle { .. }),
        "must settle after restore"
    );
}

#[tokio::test]
async fn reinclude_after_partial_local_delete_re_downloads_only_missing() {
    let temp = tempfile::tempdir().unwrap();
    let (mut engine, cli) = engine(&temp).await;
    std::fs::create_dir_all(temp.path().join("root/docs")).unwrap();
    std::fs::write(temp.path().join("root/docs/a.txt"), b"aaa").unwrap();
    std::fs::write(temp.path().join("root/docs/b.txt"), b"bbb").unwrap();

    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Applied { settled: true, .. }));

    engine.db.set_exclusions(&set(&[&["docs"]])).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Idle { .. }));
    std::fs::remove_file(temp.path().join("root/docs/a.txt")).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Idle { .. }));

    engine.db.set_exclusions(&HashSet::new()).unwrap();
    let out = engine.reconcile_once().await.unwrap();
    assert!(
        matches!(out, Outcome::Applied { .. }),
        "re-inclusion: {out:?}"
    );
    assert!(
        temp.path().join("root/docs/a.txt").exists(),
        "the deleted file re-downloads"
    );
    let remote = cli.list(&RemotePath::root()).await.unwrap();
    assert!(
        remote.iter().any(|n| n.name.as_deref() == Some("docs")),
        "remote folder must never be trashed"
    );
    let out = engine.reconcile_once().await.unwrap();
    assert!(matches!(out, Outcome::Idle { .. }));
}
