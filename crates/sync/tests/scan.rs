//! Scan tests: real local filesystem + InMemoryCli remote.

use std::path::Path;

use proton_drive_core::mock::InMemoryCli;
use proton_drive_core::{NodeType, RemoteNode, RemotePath};
use proton_drive_sync::scan::{INTERNAL_DIR, scan_local, scan_remote};

#[test]
fn local_scan_walks_tree_and_skips_internal_dir() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("docs")).unwrap();
    std::fs::create_dir_all(temp.path().join(INTERNAL_DIR)).unwrap();
    std::fs::write(temp.path().join("docs/a.txt"), b"hello").unwrap();
    std::fs::write(temp.path().join(INTERNAL_DIR).join("state.db"), b"x").unwrap();

    let tree = scan_local(temp.path()).unwrap();
    assert!(tree.contains_key(&vec!["docs".to_string()]));
    assert!(tree.contains_key(&vec!["docs".to_string(), "a.txt".to_string()]));
    assert!(
        !tree.contains_key(&vec![INTERNAL_DIR.to_string()]),
        ".pdw-tmp must never sync"
    );
    assert_eq!(tree[&vec!["docs".to_string(), "a.txt".to_string()]].size, 5);
    assert!(!tree[&vec!["docs".to_string(), "a.txt".to_string()]].is_dir);
}

#[tokio::test]
async fn remote_scan_builds_tree_and_skips_unsupported() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(node("u1", "root", "docs", NodeType::Folder), vec![])
        .await;
    cli.seed(node("u2", "u1", "a.txt", NodeType::File), b"hello".to_vec())
        .await;
    cli.seed(
        node("u3", "u1", "weird", NodeType::Album), // unsupported → skipped
        vec![],
    )
    .await;

    let scan = scan_remote(&cli, &RemotePath::root()).await.unwrap();
    assert!(scan.complete);
    assert!(scan.tree.contains_key(&vec!["docs".to_string()]));
    let file = &scan.tree[&vec!["docs".to_string(), "a.txt".to_string()]];
    assert_eq!(file.uid, "u2");
    assert!(!file.is_dir);
    assert!(
        !scan.tree.iter().any(|(_, s)| s.uid == "u3"),
        "unsupported nodes must be skipped"
    );
}

#[tokio::test]
async fn remote_scan_is_incomplete_and_offline_on_offline_failure() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.fail_all(Some(proton_drive_core::CliErrorKind::Offline))
        .await;
    let scan = scan_remote(&cli, &RemotePath::root()).await.unwrap();
    assert!(
        !scan.complete,
        "failed listing must mark the scan incomplete"
    );
    assert!(
        scan.offline,
        "offline-class failure must be tracked on the scan"
    );
    assert!(scan.tree.is_empty());
}

#[tokio::test]
async fn remote_scan_generic_failure_is_incomplete_not_offline() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.fail_all(Some(proton_drive_core::CliErrorKind::Generic))
        .await;
    let scan = scan_remote(&cli, &RemotePath::root()).await.unwrap();
    assert!(!scan.complete);
    assert!(!scan.offline, "generic failures are errors, not offline");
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
        media_type: None,
        is_shared: false,
        trash_time: None,
    }
}

#[allow(dead_code)]
fn _keep_path_import(_: &Path) {}

#[tokio::test]
async fn remote_scan_retries_throttled_listings() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.fail_next([proton_drive_core::CliErrorKind::Throttled])
        .await;
    let scan = scan_remote(&cli, &RemotePath::root()).await.unwrap();
    assert!(scan.complete, "one throttle retries and succeeds");
    assert!(!scan.offline);
}
