//! Executor tests: filesystem helpers, op application, and the failure
//! and fallback branches that the engine tests do not reach.

use std::path::Path;
use std::sync::OnceLock;

use tokio::sync::{Mutex, MutexGuard};

use rusty_drive_core::mock::InMemoryCli;
use rusty_drive_core::{DriveCli, NodeType, RemoteNode, RemotePath};
use rusty_drive_sync::execute::{Executor, move_into_place};
use rusty_drive_sync::model::{Op, RelPath};
use rusty_drive_sync::scan::scan_local;

/// Serializes tests that mutate the process-wide XDG_DATA_HOME variable.
async fn xdg_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().await
}

fn node(uid: &str, parent: &str, name: &str, kind: NodeType) -> RemoteNode {
    RemoteNode {
        uid: uid.into(),
        parent_uid: Some(parent.into()),
        name: Some(name.into()),
        node_type: kind,
        size: Some(5),
        claimed_size: Some(5),
        modification_time: Some("2026-01-01T00:00:00.000Z".into()),
        claimed_modification_time: None,
        media_type: None,
        is_shared: false,
        trash_time: None,
    }
}

fn executor<'a>(
    cli: &'a InMemoryCli,
    root: &'a Path,
    remote: &'a RemotePath,
    staging: &'a Path,
    quarantine: &'a Path,
) -> Executor<'a, InMemoryCli> {
    Executor {
        cli,
        local_root: root,
        remote_root: remote,
        staging_dir: staging,
        quarantine_dir: quarantine,
    }
}

#[test]
fn move_into_place_creates_parents_and_moves() {
    let temp = tempfile::tempdir().unwrap();
    let from = temp.path().join("from.txt");
    std::fs::write(&from, b"x").unwrap();
    let to = temp.path().join("deep/nested/to.txt");
    move_into_place(&from, &to).unwrap();
    assert!(!from.exists());
    assert_eq!(std::fs::read(&to).unwrap(), b"x");
}

#[test]
fn move_into_place_overwrites_existing() {
    let temp = tempfile::tempdir().unwrap();
    let from = temp.path().join("from.txt");
    let to = temp.path().join("to.txt");
    std::fs::write(&from, b"new").unwrap();
    std::fs::write(&to, b"old").unwrap();
    move_into_place(&from, &to).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), b"new");
}

#[test]
fn local_and_remote_paths_escape_odd_segments() {
    let temp = tempfile::tempdir().unwrap();
    let cli = InMemoryCli::new();
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);
    let rel: RelPath = vec!["docs".into(), "a/b.txt".into()];
    assert_eq!(ex.local_path(&rel), temp.path().join("root/docs/a/b.txt"));
    // Remote path joins escape the slash so the name stays one segment.
    let remote = ex.remote_path(&rel).unwrap();
    assert!(remote.as_str().contains("a\\/b.txt"), "{}", remote.as_str());
}

#[tokio::test]
async fn create_local_dir_and_local_moves() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    ex.apply(&[Op::CreateLocalDir {
        rel: vec!["docs".into()],
    }])
    .await
    .unwrap();
    assert!(temp.path().join("root/docs").is_dir());

    std::fs::write(temp.path().join("root/docs/a.txt"), b"x").unwrap();
    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let from: RelPath = vec!["docs".into(), "a.txt".into()];
    ex.apply(&[Op::MoveLocal {
        from: from.clone(),
        to: vec!["docs".into(), "b.txt".into()],
        expected_local: Some(local[&from].clone()),
    }])
    .await
    .unwrap();
    assert!(temp.path().join("root/docs/b.txt").is_file());

    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let from: RelPath = vec!["docs".into(), "b.txt".into()];
    ex.apply(&[Op::MoveLocal {
        from: from.clone(),
        to: vec!["top.txt".into()],
        expected_local: Some(local[&from].clone()),
    }])
    .await
    .unwrap();
    assert!(temp.path().join("root/top.txt").is_file());
}

#[tokio::test]
async fn download_as_lands_the_conflict_copy() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    ex.apply(&[Op::DownloadAs {
        from: vec!["a.txt".into()],
        to: vec!["a (conflict).txt".into()],
        expected_local: None,
    }])
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(temp.path().join("root/a (conflict).txt")).unwrap(),
        b"remote"
    );
    // The next pass plans the copy as a plain upload.
    ex.apply(&[Op::UploadFile {
        rel: vec!["a (conflict).txt".into()],
    }])
    .await
    .unwrap();
    let remote = cli.list(&RemotePath::root()).await.unwrap();
    assert!(
        remote
            .iter()
            .any(|n| n.name.as_deref() == Some("a (conflict).txt"))
    );
}

#[tokio::test]
async fn delete_local_removes_outright_and_trash_local_uses_xdg_trash() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    std::fs::create_dir_all(temp.path().join("root/docs")).unwrap();
    std::fs::write(temp.path().join("root/docs/b.txt"), b"y").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let docs: RelPath = vec!["docs".into()];
    ex.apply(&[Op::DeleteLocal {
        rel: docs.clone(),
        expected_local: Some(local[&docs].clone()),
    }])
    .await
    .unwrap();
    assert!(!temp.path().join("root/docs").exists());

    // Already-gone is success.
    ex.apply(&[Op::DeleteLocal {
        rel: docs.clone(),
        expected_local: Some(local[&docs].clone()),
    }])
    .await
    .unwrap();

    // TrashLocal: contained XDG trash via XDG_DATA_HOME (no other test in
    // this binary touches that variable).
    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let a: RelPath = vec!["a.txt".into()];
    let _guard = xdg_lock().await;
    let old = std::env::var_os("XDG_DATA_HOME");
    // SAFETY: serialized by xdg_lock in this test binary.
    unsafe { std::env::set_var("XDG_DATA_HOME", temp.path()) };
    let result = ex
        .apply(&[Op::TrashLocal {
            rel: a.clone(),
            expected_local: Some(local[&a].clone()),
        }])
        .await;
    match old {
        Some(v) => unsafe { std::env::set_var("XDG_DATA_HOME", v) },
        None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
    }
    result.unwrap();
    assert!(
        !temp.path().join("root/a.txt").exists(),
        "file left the root"
    );
}

#[tokio::test]
async fn upload_batch_reports_progress() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    for name in ["a.txt", "b.txt"] {
        std::fs::write(temp.path().join("root").join(name), b"x").unwrap();
    }
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    let (tx, rx) = crossbeam_channel::unbounded::<usize>();
    let ops = vec![
        Op::UploadFile {
            rel: vec!["a.txt".into()],
        },
        Op::UploadFile {
            rel: vec!["b.txt".into()],
        },
        Op::CreateRemoteDir {
            rel: vec!["docs".into()],
        },
    ];
    let (result, applied) = ex.apply_with_progress(&ops, Some(&tx)).await;
    result.unwrap();
    assert_eq!(applied.len(), 3, "all three ops reported applied");
    let counts: Vec<usize> = rx.try_iter().collect();
    assert_eq!(
        counts,
        vec![2, 3],
        "progress counts actual applied ops (two uploads, then a dir)"
    );
}

#[tokio::test]
async fn failing_cli_call_propagates() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    cli.fail_next([rusty_drive_core::CliErrorKind::Generic])
        .await;
    let err = ex
        .apply(&[Op::CreateRemoteDir {
            rel: vec!["docs".into()],
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            rusty_drive_sync::Error::Core(rusty_drive_core::Error::CliFailed { .. })
        ),
        "{err:?}"
    );
}

#[test]
fn copy_tree_copies_recursively() {
    let temp = tempfile::tempdir().unwrap();
    let from = temp.path().join("from");
    std::fs::create_dir_all(from.join("sub")).unwrap();
    std::fs::write(from.join("sub/a.txt"), b"x").unwrap();
    std::fs::write(from.join("top.txt"), b"y").unwrap();
    let to = temp.path().join("to");
    rusty_drive_sync::execute::copy_tree(&from, &to).unwrap();
    assert_eq!(std::fs::read(to.join("sub/a.txt")).unwrap(), b"x");
    assert_eq!(std::fs::read(to.join("top.txt")).unwrap(), b"y");
    let _ = Path::new("");
}

#[tokio::test]
async fn trash_local_falls_back_to_quarantine() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);
    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let a: RelPath = vec!["a.txt".into()];

    // Point XDG_DATA_HOME at a FILE: the trash library cannot create its
    // directory tree, so the executor quarantines instead.
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let _guard = xdg_lock().await;
    let old = std::env::var_os("XDG_DATA_HOME");
    // SAFETY: serialized by xdg_lock in this test binary.
    unsafe { std::env::set_var("XDG_DATA_HOME", &blocker) };
    let result = ex
        .apply(&[Op::TrashLocal {
            rel: a.clone(),
            expected_local: Some(local[&a].clone()),
        }])
        .await;
    match old {
        Some(v) => unsafe { std::env::set_var("XDG_DATA_HOME", v) },
        None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
    }
    result.unwrap();
    assert!(!temp.path().join("root/a.txt").exists());
    assert!(
        std::fs::read_dir(&quarantine).unwrap().count() > 0,
        "file landed in quarantine"
    );
}

#[tokio::test]
async fn failing_transfer_summaries_are_errors() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    cli.fail_transfer_summaries(true).await;
    let err = ex
        .apply(&[Op::UploadFile {
            rel: vec!["a.txt".into()],
        }])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Upload failed"), "{err}");

    // Seed a remote file, then fail its download summary.
    cli.fail_transfer_summaries(false).await;
    cli.seed(
        node("u1", "root", "b.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    cli.fail_transfer_summaries(true).await;
    let err = ex
        .apply(&[Op::DownloadFile {
            rel: vec!["b.txt".into()],
            expected_local: None,
        }])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Download failed"), "{err}");
}

#[tokio::test]
async fn trash_remote_verifies_expected_uid() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    let err = ex
        .apply(&[Op::TrashRemote {
            rel: vec!["a.txt".into()],
            expect_uid: "someone-else".into(),
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Conflict(_)),
        "{err:?}"
    );
    assert!(
        cli.snapshot()
            .await
            .iter()
            .any(|n| n.uid == "u1" && n.trash_time.is_none())
    );

    ex.apply(&[Op::TrashRemote {
        rel: vec!["a.txt".into()],
        expect_uid: "u1".into(),
    }])
    .await
    .unwrap();
    assert!(
        cli.snapshot()
            .await
            .iter()
            .any(|n| n.uid == "u1" && n.trash_time.is_some())
    );
}

#[tokio::test]
async fn download_refuses_to_overwrite_local_edit_after_scan() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"scan").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let rel: RelPath = vec!["a.txt".into()];
    // The user edits the file after the scan but before the download.
    std::fs::write(temp.path().join("root/a.txt"), b"edited after scan").unwrap();
    let err = ex
        .apply(&[Op::DownloadFile {
            rel: rel.clone(),
            expected_local: Some(local[&rel].clone()),
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Conflict(_)),
        "{err:?}"
    );
    assert_eq!(
        std::fs::read(temp.path().join("root/a.txt")).unwrap(),
        b"edited after scan"
    );
}

#[tokio::test]
async fn failed_download_cleans_private_staging_and_ignores_stale_files() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "b.txt", NodeType::File),
        b"fresh".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    // A leftover file from an older pass's shared staging directory must
    // never be moved into the sync root.
    let stale_dir = staging.join(format!("op-{}", std::process::id()));
    std::fs::create_dir_all(&stale_dir).unwrap();
    std::fs::write(stale_dir.join("b.txt"), b"stale").unwrap();

    cli.fail_transfer_summaries(true).await;
    let err = ex
        .apply(&[Op::DownloadFile {
            rel: vec!["b.txt".into()],
            expected_local: None,
        }])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Download failed"), "{err}");
    assert_eq!(
        std::fs::read_dir(&staging).unwrap().count(),
        1,
        "private staging dir must be cleaned on failure"
    );

    cli.fail_transfer_summaries(false).await;
    ex.apply(&[Op::DownloadFile {
        rel: vec!["b.txt".into()],
        expected_local: None,
    }])
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(temp.path().join("root/b.txt")).unwrap(),
        b"fresh"
    );
}

#[tokio::test]
async fn quarantine_does_not_overwrite_same_basename() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root/a")).unwrap();
    std::fs::create_dir_all(temp.path().join("root/b")).unwrap();
    std::fs::write(temp.path().join("root/a/notes.txt"), b"first").unwrap();
    std::fs::write(temp.path().join("root/b/notes.txt"), b"second").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);
    let local = scan_local(&root, &Default::default()).unwrap().tree;

    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let _guard = xdg_lock().await;
    let old = std::env::var_os("XDG_DATA_HOME");
    // SAFETY: serialized by xdg_lock in this test binary.
    unsafe { std::env::set_var("XDG_DATA_HOME", &blocker) };
    let rel_a: RelPath = vec!["a".into(), "notes.txt".into()];
    let rel_b: RelPath = vec!["b".into(), "notes.txt".into()];
    let r1 = ex
        .apply(&[Op::TrashLocal {
            rel: rel_a.clone(),
            expected_local: Some(local[&rel_a].clone()),
        }])
        .await;
    let r2 = ex
        .apply(&[Op::TrashLocal {
            rel: rel_b.clone(),
            expected_local: Some(local[&rel_b].clone()),
        }])
        .await;
    match old {
        Some(v) => unsafe { std::env::set_var("XDG_DATA_HOME", v) },
        None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
    }
    r1.unwrap();
    r2.unwrap();
    let contents: Vec<Vec<u8>> = std::fs::read_dir(&quarantine)
        .unwrap()
        .map(|e| std::fs::read(e.unwrap().path()).unwrap())
        .collect();
    assert_eq!(contents.len(), 2, "both files quarantined");
    assert!(contents.contains(&b"first".to_vec()));
    assert!(contents.contains(&b"second".to_vec()));
}

#[tokio::test]
async fn throttled_mutations_retry_and_succeed() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    // Two throttled failures, then success (3 attempts total).
    cli.fail_next([
        rusty_drive_core::CliErrorKind::Throttled,
        rusty_drive_core::CliErrorKind::Throttled,
    ])
    .await;
    ex.apply(&[Op::UploadFile {
        rel: vec!["a.txt".into()],
    }])
    .await
    .unwrap();
    let remote = cli.list(&RemotePath::root()).await.unwrap();
    assert!(remote.iter().any(|n| n.name.as_deref() == Some("a.txt")));
}

#[tokio::test]
async fn rename_verifies_source_uid_and_free_target() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    cli.seed(
        node("u2", "root", "taken.txt", NodeType::File),
        b"other".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    let err = ex
        .apply(&[Op::RenameRemote {
            from: vec!["a.txt".into()],
            to: vec!["b.txt".into()],
            expect_uid: "someone-else".into(),
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Conflict(_)),
        "{err:?}"
    );

    let err = ex
        .apply(&[Op::RenameRemote {
            from: vec!["a.txt".into()],
            to: vec!["taken.txt".into()],
            expect_uid: "u1".into(),
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Conflict(_)),
        "{err:?}"
    );

    ex.apply(&[Op::RenameRemote {
        from: vec!["a.txt".into()],
        to: vec!["b.txt".into()],
        expect_uid: "u1".into(),
    }])
    .await
    .unwrap();
    let names: Vec<Option<String>> = cli
        .list(&RemotePath::root())
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.name)
        .collect();
    assert!(names.contains(&Some("b.txt".into())), "{names:?}");
}

// ---------- error paths and fallbacks ----------

#[tokio::test]
async fn empty_rel_paths_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    let err = ex
        .apply(&[Op::UploadFile { rel: vec![] }])
        .await
        .unwrap_err();
    assert!(matches!(err, rusty_drive_sync::Error::Other(_)), "{err:?}");

    let err = ex
        .apply(&[Op::DownloadFile {
            rel: vec![],
            expected_local: None,
        }])
        .await
        .unwrap_err();
    assert!(matches!(err, rusty_drive_sync::Error::Other(_)), "{err:?}");

    let err = ex
        .apply(&[Op::CreateRemoteDir { rel: vec![] }])
        .await
        .unwrap_err();
    assert!(matches!(err, rusty_drive_sync::Error::Other(_)), "{err:?}");
}

#[tokio::test]
async fn rename_and_move_with_empty_targets_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    let err = ex
        .apply(&[Op::RenameRemote {
            from: vec!["a.txt".into()],
            to: vec![],
            expect_uid: "u1".into(),
        }])
        .await
        .unwrap_err();
    assert!(matches!(err, rusty_drive_sync::Error::Other(_)), "{err:?}");

    let err = ex
        .apply(&[Op::MoveRemote {
            from: vec!["a.txt".into()],
            to: vec![],
            expect_uid: "u1".into(),
        }])
        .await
        .unwrap_err();
    assert!(matches!(err, rusty_drive_sync::Error::Other(_)), "{err:?}");
}

#[tokio::test]
async fn unjoinable_parent_segments_are_path_errors() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    // ".." is not a joinable remote path segment.
    let err = ex
        .apply(&[Op::UploadFile {
            rel: vec!["..".into(), "a.txt".into()],
        }])
        .await
        .unwrap_err();
    assert!(matches!(err, rusty_drive_sync::Error::Path(_)), "{err:?}");

    let err = ex
        .apply(&[Op::DownloadFile {
            rel: vec!["..".into(), "a.txt".into()],
            expected_local: None,
        }])
        .await
        .unwrap_err();
    assert!(matches!(err, rusty_drive_sync::Error::Path(_)), "{err:?}");
}

#[tokio::test]
async fn move_remote_creates_missing_parents() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    ex.apply(&[Op::MoveRemote {
        from: vec!["a.txt".into()],
        to: vec!["docs".into(), "a.txt".into()],
        expect_uid: "u1".into(),
    }])
    .await
    .unwrap();
    let root_children = cli.list(&RemotePath::root()).await.unwrap();
    assert!(
        root_children
            .iter()
            .any(|n| n.name.as_deref() == Some("docs")),
        "docs created: {root_children:?}"
    );
    let docs = RemotePath::root().join("docs").unwrap();
    let docs_children = cli.list(&docs).await.unwrap();
    assert!(
        docs_children
            .iter()
            .any(|n| n.name.as_deref() == Some("a.txt"))
    );
}

#[tokio::test]
async fn move_remote_into_existing_dir_skips_creation() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(node("uD", "root", "docs", NodeType::Folder), vec![])
        .await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    ex.apply(&[Op::MoveRemote {
        from: vec!["a.txt".into()],
        to: vec!["docs".into(), "a.txt".into()],
        expect_uid: "u1".into(),
    }])
    .await
    .unwrap();
    let docs = RemotePath::root().join("docs").unwrap();
    let docs_children = cli.list(&docs).await.unwrap();
    assert!(
        docs_children
            .iter()
            .any(|n| n.name.as_deref() == Some("a.txt"))
    );
}

#[tokio::test]
async fn move_remote_propagates_parent_probe_failure() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(node("uD", "root", "docs", NodeType::Folder), vec![])
        .await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    // The first gated call is ensure_remote_dir's info probe.
    cli.fail_next([rusty_drive_core::CliErrorKind::Generic])
        .await;
    let err = ex
        .apply(&[Op::MoveRemote {
            from: vec!["a.txt".into()],
            to: vec!["docs".into(), "a.txt".into()],
            expect_uid: "u1".into(),
        }])
        .await
        .unwrap_err();
    assert_eq!(
        err.kind(),
        Some(rusty_drive_core::CliErrorKind::Generic),
        "{err:?}"
    );
}

#[tokio::test]
async fn trash_remote_batches_contiguous_ops() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(node("u1", "root", "a.txt", NodeType::File), b"a".to_vec())
        .await;
    cli.seed(node("u2", "root", "b.txt", NodeType::File), b"b".to_vec())
        .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    ex.apply(&[
        Op::TrashRemote {
            rel: vec!["a.txt".into()],
            expect_uid: "u1".into(),
        },
        Op::TrashRemote {
            rel: vec!["b.txt".into()],
            expect_uid: "u2".into(),
        },
    ])
    .await
    .unwrap();
    let trashed = cli
        .snapshot()
        .await
        .into_iter()
        .filter(|n| n.trash_time.is_some())
        .count();
    assert_eq!(trashed, 2, "both files trashed in one batch");
}

#[tokio::test]
async fn trash_remote_of_vanished_node_is_conflict() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    let err = ex
        .apply(&[Op::TrashRemote {
            rel: vec!["ghost.txt".into()],
            expect_uid: "u1".into(),
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Conflict(_)),
        "{err:?}"
    );
}

#[tokio::test]
async fn download_as_rejects_failed_summary() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    cli.fail_transfer_summaries(true).await;
    let err = ex
        .apply(&[Op::DownloadAs {
            from: vec!["a.txt".into()],
            to: vec!["a (conflict).txt".into()],
            expected_local: None,
        }])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Download failed"), "{err}");
}

#[tokio::test]
async fn download_rejects_vanished_expected_file() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"scan").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"remote".to_vec(),
    )
    .await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let rel: RelPath = vec!["a.txt".into()];
    // The user deletes the file after the scan but before the download.
    std::fs::remove_file(temp.path().join("root/a.txt")).unwrap();
    let err = ex
        .apply(&[Op::DownloadFile {
            rel: rel.clone(),
            expected_local: Some(local[&rel].clone()),
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Conflict(_)),
        "{err:?}"
    );
}

#[tokio::test]
async fn move_local_target_exists_is_conflict() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    std::fs::write(temp.path().join("root/b.txt"), b"y").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);
    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let from: RelPath = vec!["a.txt".into()];

    let err = ex
        .apply(&[Op::MoveLocal {
            from: from.clone(),
            to: vec!["b.txt".into()],
            expected_local: Some(local[&from].clone()),
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Conflict(_)),
        "{err:?}"
    );
}

#[tokio::test]
async fn move_local_from_mismatch_is_conflict() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    // expected_local None claims the path must not exist; it does.
    let err = ex
        .apply(&[Op::MoveLocal {
            from: vec!["a.txt".into()],
            to: vec!["c.txt".into()],
            expected_local: None,
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Conflict(_)),
        "{err:?}"
    );
}

#[tokio::test]
async fn move_local_creates_missing_parents() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);
    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let from: RelPath = vec!["a.txt".into()];

    ex.apply(&[Op::MoveLocal {
        from: from.clone(),
        to: vec!["newdir".into(), "sub".into(), "b.txt".into()],
        expected_local: Some(local[&from].clone()),
    }])
    .await
    .unwrap();
    assert!(temp.path().join("root/newdir/sub/b.txt").is_file());
}

#[tokio::test]
async fn delete_local_of_modified_file_is_conflict() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);
    let local = scan_local(&root, &Default::default()).unwrap().tree;
    let rel: RelPath = vec!["a.txt".into()];

    // The file changes after the scan: refuse to delete it.
    std::fs::write(temp.path().join("root/a.txt"), b"edited after scan").unwrap();
    let err = ex
        .apply(&[Op::DeleteLocal {
            rel: rel.clone(),
            expected_local: Some(local[&rel].clone()),
        }])
        .await
        .unwrap_err();
    assert!(
        matches!(err, rusty_drive_sync::Error::Conflict(_)),
        "{err:?}"
    );
    assert!(temp.path().join("root/a.txt").exists());
}

#[tokio::test]
async fn failed_batch_reports_only_applied_prefix() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("root/docs")).unwrap();
    std::fs::write(temp.path().join("root/a.txt"), b"x").unwrap();
    std::fs::write(temp.path().join("root/docs/b.txt"), b"y").unwrap();
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let root = temp.path().join("root");
    let staging = temp.path().join("staging");
    let quarantine = temp.path().join("quarantine");
    let remote = RemotePath::root();
    let ex = executor(&cli, &root, &remote, &staging, &quarantine);

    // call 1: upload batch [a.txt]; call 2: create_folder(docs) fails.
    cli.fail_call(2, rusty_drive_core::CliErrorKind::Generic)
        .await;
    let ops = vec![
        Op::UploadFile {
            rel: vec!["a.txt".into()],
        },
        Op::CreateRemoteDir {
            rel: vec!["docs".into()],
        },
        Op::UploadFile {
            rel: vec!["docs".into(), "b.txt".into()],
        },
    ];
    let (result, applied) = ex.apply_with_progress(&ops, None).await;
    assert!(result.is_err());
    assert_eq!(
        applied,
        vec![Op::UploadFile {
            rel: vec!["a.txt".into()]
        }],
        "only the fully applied prefix is reported"
    );
}

#[test]
fn move_into_place_copies_across_filesystems() {
    let shm = std::path::Path::new("/dev/shm");
    if !shm.is_dir() {
        return; // no tmpfs: nothing crosses a filesystem boundary here
    }
    let temp = tempfile::tempdir().unwrap();
    let dest_dir = shm.join(format!("pdw-exdev-{}", std::process::id()));
    std::fs::create_dir_all(&dest_dir).unwrap();
    let from = temp.path().join("from.txt");
    std::fs::write(&from, b"across").unwrap();
    let to = dest_dir.join("to.txt");
    // /tmp and /dev/shm are different filesystems on CI and typical
    // Linux: the rename fails with EXDEV and the copy fallback runs. On a
    // same-filesystem setup the plain rename path is exercised instead.
    move_into_place(&from, &to).unwrap();
    assert!(!from.exists());
    assert_eq!(std::fs::read(&to).unwrap(), b"across");
    let _ = std::fs::remove_dir_all(&dest_dir);
}

#[test]
fn move_into_place_copies_directories_across_filesystems() {
    let shm = std::path::Path::new("/dev/shm");
    if !shm.is_dir() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dest_dir = shm.join(format!("pdw-exdev-dir-{}", std::process::id()));
    std::fs::create_dir_all(&dest_dir).unwrap();
    let from = temp.path().join("fromdir");
    std::fs::create_dir_all(from.join("sub")).unwrap();
    std::fs::write(from.join("sub/a.txt"), b"nested").unwrap();
    let to = dest_dir.join("todir");
    move_into_place(&from, &to).unwrap();
    assert!(!from.exists());
    assert_eq!(std::fs::read(to.join("sub/a.txt")).unwrap(), b"nested");
    let _ = std::fs::remove_dir_all(&dest_dir);
}

#[test]
fn copy_tree_copies_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target.txt");
    std::fs::write(&target, b"real").unwrap();
    let link = temp.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let copied = temp.path().join("copied-link");
    rusty_drive_sync::execute::copy_tree(&link, &copied).unwrap();
    let meta = std::fs::symlink_metadata(&copied).unwrap();
    assert!(meta.file_type().is_symlink());
    assert_eq!(std::fs::read_link(&copied).unwrap(), target);
}

#[test]
fn copy_tree_rejects_special_files() {
    let temp = tempfile::tempdir().unwrap();
    // A Unix socket is neither a file, a directory, nor a symlink.
    let sock = temp.path().join("sock");
    let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let err = rusty_drive_sync::execute::copy_tree(&sock, &temp.path().join("dst")).unwrap_err();
    assert!(err.to_string().contains("unsupported file type"), "{err}");
}
