//! Executor tests: filesystem helpers, op application, and the failure
//! and fallback branches that the engine tests do not reach.

use std::path::Path;

use proton_drive_core::mock::InMemoryCli;
use proton_drive_core::{DriveCli, NodeType, RemoteNode, RemotePath};
use proton_drive_sync::execute::{Executor, move_into_place};
use proton_drive_sync::model::{Op, RelPath};

fn node(uid: &str, parent: &str, name: &str, kind: NodeType) -> RemoteNode {
    RemoteNode {
        uid: uid.into(),
        parent_uid: Some(parent.into()),
        name: Some(name.into()),
        node_type: kind,
        size: Some(5),
        claimed_size: Some(5),
        modification_time: Some("2026-01-01T00:00:00.000Z".into()),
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
async fn create_local_dir_and_local_renames() {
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
    ex.apply(&[Op::RenameLocal {
        from: vec!["docs".into(), "a.txt".into()],
        to: vec!["docs".into(), "b.txt".into()],
    }])
    .await
    .unwrap();
    assert!(temp.path().join("root/docs/b.txt").is_file());

    ex.apply(&[Op::MoveLocal {
        from: vec!["docs".into(), "b.txt".into()],
        to: vec!["top.txt".into()],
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

    ex.apply(&[Op::DeleteLocal {
        rel: vec!["docs".into()],
    }])
    .await
    .unwrap();
    assert!(!temp.path().join("root/docs").exists());

    // Already-gone is success.
    ex.apply(&[Op::DeleteLocal {
        rel: vec!["docs".into()],
    }])
    .await
    .unwrap();

    // TrashLocal: contained XDG trash via XDG_DATA_HOME (no other test in
    // this binary touches that variable).
    let old = std::env::var_os("XDG_DATA_HOME");
    // SAFETY: no concurrent XDG_DATA_HOME user in this test binary.
    unsafe { std::env::set_var("XDG_DATA_HOME", temp.path()) };
    let result = ex
        .apply(&[Op::TrashLocal {
            rel: vec!["a.txt".into()],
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
    ex.apply_with_progress(&ops, Some(&tx)).await.unwrap();
    let counts: Vec<usize> = rx.try_iter().collect();
    assert_eq!(counts, vec![1, 2], "one progress event per batch");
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

    cli.fail_next([proton_drive_core::CliErrorKind::Generic])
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
            proton_drive_sync::Error::Core(proton_drive_core::Error::CliFailed { .. })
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
    proton_drive_sync::execute::copy_tree(&from, &to).unwrap();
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

    // Point XDG_DATA_HOME at a FILE: the trash library cannot create its
    // directory tree, so the executor quarantines instead.
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let old = std::env::var_os("XDG_DATA_HOME");
    // SAFETY: no concurrent XDG_DATA_HOME user in this test binary.
    unsafe { std::env::set_var("XDG_DATA_HOME", &blocker) };
    let result = ex
        .apply(&[Op::TrashLocal {
            rel: vec!["a.txt".into()],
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
        }])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Download failed"), "{err}");
}
