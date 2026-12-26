//! Scan tests: real local filesystem + InMemoryCli remote.

use std::path::Path;

use rusty_drive_core::mock::InMemoryCli;
use rusty_drive_core::{NodeType, RemoteNode, RemotePath};
use rusty_drive_sync::scan::{INTERNAL_DIR, scan_local, scan_remote};

#[test]
fn local_scan_walks_tree_and_skips_internal_dir() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(temp.path().join("docs")).unwrap();
    std::fs::create_dir_all(temp.path().join(INTERNAL_DIR)).unwrap();
    std::fs::write(temp.path().join("docs/a.txt"), b"hello").unwrap();
    std::fs::write(temp.path().join(INTERNAL_DIR).join("state.db"), b"x").unwrap();

    let scan = scan_local(temp.path(), &Default::default()).unwrap();
    let tree = &scan.tree;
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

    let scan = scan_remote(&cli, &RemotePath::root(), &Default::default())
        .await
        .unwrap();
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
    cli.fail_all(Some(rusty_drive_core::CliErrorKind::Offline))
        .await;
    let scan = scan_remote(&cli, &RemotePath::root(), &Default::default())
        .await
        .unwrap();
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
    cli.fail_all(Some(rusty_drive_core::CliErrorKind::Generic))
        .await;
    let scan = scan_remote(&cli, &RemotePath::root(), &Default::default())
        .await
        .unwrap();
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
    cli.fail_next([rusty_drive_core::CliErrorKind::Throttled])
        .await;
    let scan = scan_remote(&cli, &RemotePath::root(), &Default::default())
        .await
        .unwrap();
    assert!(scan.complete, "one throttle retries and succeeds");
    assert!(!scan.offline);
}

#[test]
fn local_scan_skips_temp_siblings_and_records_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("a.txt"), b"hello").unwrap();
    std::fs::write(temp.path().join(".a.txt.pdw-tmp-1-2"), b"stale").unwrap();
    std::fs::create_dir_all(temp.path().join("docs")).unwrap();
    std::fs::write(temp.path().join("docs/.b.txt.pdw-tmp-3-4"), b"stale").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("a.txt", temp.path().join("link.txt")).unwrap();

    let scan = scan_local(temp.path(), &Default::default()).unwrap();
    assert!(scan.tree.contains_key(&vec!["a.txt".to_string()]));
    assert!(
        !scan
            .tree
            .contains_key(&vec![".a.txt.pdw-tmp-1-2".to_string()]),
        "root temp sibling must not sync: {:?}",
        scan.tree
    );
    assert!(
        !scan
            .tree
            .contains_key(&vec!["docs".to_string(), ".b.txt.pdw-tmp-3-4".to_string()]),
        "nested temp sibling must not sync: {:?}",
        scan.tree
    );
    #[cfg(unix)]
    {
        assert!(
            !scan.tree.contains_key(&vec!["link.txt".to_string()]),
            "symlinks must not sync"
        );
        assert!(
            scan.skipped.contains(&vec!["link.txt".to_string()]),
            "skipped symlink must be recorded: {:?}",
            scan.skipped
        );
    }
}

#[tokio::test]
async fn remote_scan_skips_invalid_names_and_internal_dir() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    cli.seed(node("u1", "root", "a/b.txt", NodeType::File), b"x".to_vec())
        .await;
    cli.seed(node("u2", "root", "..", NodeType::Folder), vec![])
        .await;
    cli.seed(node("u3", "root", ".pdw-tmp", NodeType::Folder), vec![])
        .await;
    cli.seed(node("u4", "root", "ok.txt", NodeType::File), b"ok".to_vec())
        .await;

    let scan = scan_remote(&cli, &RemotePath::root(), &Default::default())
        .await
        .unwrap();
    assert!(scan.complete, "invalid names must not abort the scan");
    assert!(scan.tree.contains_key(&vec!["ok.txt".to_string()]));
    assert!(!scan.tree.contains_key(&vec!["a/b.txt".to_string()]));
    assert!(!scan.tree.contains_key(&vec!["..".to_string()]));
    assert!(
        !scan.tree.contains_key(&vec![INTERNAL_DIR.to_string()]),
        "remote .pdw-tmp must be skipped"
    );
}

// ---------- skips, retries and progress ----------

#[tokio::test]
async fn remote_scan_skips_undecryptable_names() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let mut anon = node("u1", "root", "name", NodeType::File);
    anon.name = None; // undecryptable: never synced, never deleted
    cli.seed(anon, b"x".to_vec()).await;

    let scan = scan_remote(&cli, &RemotePath::root(), &Default::default())
        .await
        .unwrap();
    assert!(scan.complete);
    assert!(scan.tree.is_empty(), "unnamed node skipped");
}

#[test]
fn local_scan_skips_non_utf8_names() {
    use std::os::unix::ffi::OsStrExt;
    let temp = tempfile::tempdir().unwrap();
    let odd = temp
        .path()
        .join(std::ffi::OsStr::from_bytes(b"\xff\xfe.txt"));
    std::fs::write(&odd, b"x").unwrap();

    let scan = scan_local(temp.path(), &Default::default()).unwrap();
    assert!(scan.tree.is_empty(), "non-UTF-8 name skipped");
    assert!(scan.skipped.is_empty());
}

#[tokio::test]
async fn remote_scan_logs_progress_at_fifty_dirs() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    for i in 0..55 {
        cli.seed(
            node(&format!("u{i}"), "root", &format!("d{i}"), NodeType::Folder),
            vec![],
        )
        .await;
    }

    let scan = scan_remote(&cli, &RemotePath::root(), &Default::default())
        .await
        .unwrap();
    assert!(scan.complete);
    assert_eq!(scan.tree.len(), 55);
}

#[test]
fn local_scan_skips_editor_temp_files() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("a.txt"), b"real").unwrap();
    std::fs::write(temp.path().join(".a.txt.kate-swp"), b"swap").unwrap();

    let scan = scan_local(temp.path(), &Default::default()).unwrap();
    assert!(scan.tree.contains_key(&vec!["a.txt".to_string()]));
    assert!(
        !scan.tree.contains_key(&vec![".a.txt.kate-swp".to_string()]),
        "editor swap files must never sync: {:?}",
        scan.tree
    );
    assert!(
        scan.skipped.contains(&vec![".a.txt.kate-swp".to_string()]),
        "swap files are recorded as skipped, never as deletions"
    );
}

#[tokio::test]
async fn remote_scan_skips_proton_docs_and_sheets() {
    let cli = InMemoryCli::new();
    cli.set_authenticated(true).await;
    let mut doc = node("u1", "root", "testDoc", NodeType::File);
    doc.media_type = Some("application/vnd.proton.doc".into());
    cli.seed(doc, vec![]).await;
    let mut sheet = node("u2", "root", "test spreadsheet", NodeType::File);
    sheet.media_type = Some("application/vnd.proton.sheet".into());
    cli.seed(sheet, vec![]).await;
    cli.seed(
        node("u3", "root", "real.txt", NodeType::File),
        b"x".to_vec(),
    )
    .await;

    let scan = scan_remote(&cli, &RemotePath::root(), &Default::default())
        .await
        .unwrap();
    assert!(scan.complete);
    assert!(scan.tree.contains_key(&vec!["real.txt".to_string()]));
    assert!(
        !scan
            .tree
            .iter()
            .any(|(_, s)| s.uid == "u1" || s.uid == "u2"),
        "proton docs/sheets must never reach the planner: {:?}",
        scan.tree
    );
}
