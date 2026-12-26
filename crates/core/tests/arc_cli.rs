//! The `Arc<T>` delegation impl: every DriveCli method must behave the
//! same through an Arc as it does directly.

use std::sync::Arc;

use rusty_drive_core::mock::InMemoryCli;
use rusty_drive_core::{DriveCli, NodeType, RemoteNode, RemotePath};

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

#[tokio::test]
async fn arc_cli_delegates_every_method() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(
        node("u1", "root", "a.txt", NodeType::File),
        b"hello".to_vec(),
    )
    .await;
    let arc = Arc::new(cli.clone());

    // Read paths.
    assert!(arc.is_authenticated().await.unwrap());
    let listed = arc.list(&RemotePath::root()).await.unwrap();
    assert_eq!(listed.len(), 1);
    let info = arc
        .info(&RemotePath::root().join("a.txt").unwrap())
        .await
        .unwrap();
    assert_eq!(info.uid, "u1");
    assert_eq!(arc.size(&RemotePath::root()).await.unwrap(), 5);

    // Mutations.
    arc.create_folder(&RemotePath::root(), "docs")
        .await
        .unwrap();
    arc.rename(&RemotePath::root().join("a.txt").unwrap(), "b.txt")
        .await
        .unwrap();
    arc.move_nodes(
        &[RemotePath::root().join("b.txt").unwrap()],
        &RemotePath::root().join("docs").unwrap(),
    )
    .await
    .unwrap();
    arc.trash(&[RemotePath::root().join("docs").unwrap()])
        .await
        .unwrap();
    arc.restore(&[RemotePath::root().join("docs").unwrap()])
        .await
        .unwrap();

    // Transfers.
    let tmp = tempfile::tempdir().unwrap();
    let local = tmp.path().join("a.txt");
    std::fs::write(&local, b"x").unwrap();
    let summary = arc
        .upload(
            &[local],
            &RemotePath::root(),
            &rusty_drive_core::UploadOpts {
                file_conflict: rusty_drive_core::UploadFileStrategy::CreateNewRevision,
                folder_conflict: rusty_drive_core::UploadFolderStrategy::Merge,
                skip_thumbnails: true,
            },
        )
        .await
        .unwrap();
    assert!(summary.ok());
    let summary = arc
        .download(
            &[RemotePath::root().join("docs").unwrap()],
            tmp.path(),
            &rusty_drive_core::DownloadOpts {
                file_conflict: rusty_drive_core::DownloadFileStrategy::Rename,
                folder_conflict: rusty_drive_core::DownloadFolderStrategy::Merge,
            },
        )
        .await
        .unwrap();
    assert!(summary.ok());

    // Version, login, logout.
    let v = arc.version().await.unwrap();
    assert!(!v.cli.is_empty());
    let mut attempt = arc.login().await.unwrap();
    // The in-memory mock returns a completed fake attempt.
    assert_eq!(attempt.wait_for_sign_in_url().await.unwrap(), None);
    arc.logout().await.unwrap();
    assert!(!arc.is_authenticated().await.unwrap());
}
