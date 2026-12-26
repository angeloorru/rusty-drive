use rusty_drive_core::types::*;

#[test]
fn strategies_render_their_args() {
    assert_eq!(UploadFileStrategy::Skip.as_arg(), "skip");
    assert_eq!(
        UploadFileStrategy::CreateNewRevision.as_arg(),
        "create-new-revision"
    );
    assert_eq!(UploadFolderStrategy::Skip.as_arg(), "skip");
    assert_eq!(UploadFolderStrategy::Merge.as_arg(), "merge");
    assert_eq!(UploadFolderStrategy::Rename.as_arg(), "rename");
    assert_eq!(DownloadFileStrategy::Skip.as_arg(), "skip");
    assert_eq!(DownloadFileStrategy::Remove.as_arg(), "remove");
    assert_eq!(DownloadFileStrategy::Rename.as_arg(), "rename");
    assert_eq!(DownloadFolderStrategy::Skip.as_arg(), "skip");
    assert_eq!(DownloadFolderStrategy::Merge.as_arg(), "merge");
    assert_eq!(DownloadFolderStrategy::Remove.as_arg(), "remove");
}

#[test]
fn node_type_parses_and_renders() {
    for kind in [
        NodeType::File,
        NodeType::Folder,
        NodeType::Album,
        NodeType::Photo,
    ] {
        assert_eq!(NodeType::parse(kind.as_str()), Some(kind));
        assert!(!kind.to_string().is_empty());
    }
    assert_eq!(NodeType::parse("nope"), None);
}

#[test]
fn transfer_summary_ok_means_no_failures() {
    let mut s = TransferSummary {
        operation: None,
        transferred_items: 1,
        transferred_bytes: 2,
        skipped_items: 0,
        failed_items: 0,
        skipped: Vec::new(),
        failures: Vec::new(),
    };
    assert!(s.ok());
    s.failed_items = 1;
    assert!(!s.ok());
    s.failed_items = 0;
    s.failures.push(TransferFailure {
        name: "a.txt".into(),
        node_uid: None,
        error: "quota".into(),
    });
    assert!(!s.ok());
}

#[test]
fn every_strategy_variant_renders_its_arg() {
    use rusty_drive_core::{
        DownloadFileStrategy, DownloadFolderStrategy, UploadFileStrategy, UploadFolderStrategy,
    };
    for (v, arg) in [
        (UploadFileStrategy::CreateNewRevision, "create-new-revision"),
        (UploadFileStrategy::Rename, "rename"),
        (UploadFileStrategy::Replace, "replace"),
        (UploadFileStrategy::Skip, "skip"),
    ] {
        assert_eq!(v.as_arg(), arg);
    }
    for (v, arg) in [
        (UploadFolderStrategy::Merge, "merge"),
        (UploadFolderStrategy::Rename, "rename"),
        (UploadFolderStrategy::Replace, "replace"),
        (UploadFolderStrategy::Skip, "skip"),
    ] {
        assert_eq!(v.as_arg(), arg);
    }
    for (v, arg) in [
        (DownloadFileStrategy::Rename, "rename"),
        (DownloadFileStrategy::Remove, "remove"),
        (DownloadFileStrategy::Skip, "skip"),
    ] {
        assert_eq!(v.as_arg(), arg);
    }
    for (v, arg) in [
        (DownloadFolderStrategy::Merge, "merge"),
        (DownloadFolderStrategy::Rename, "rename"),
        (DownloadFolderStrategy::Remove, "remove"),
        (DownloadFolderStrategy::Skip, "skip"),
    ] {
        assert_eq!(v.as_arg(), arg);
    }
}

#[test]
fn proton_doc_detection_uses_media_type() {
    let node = |media: Option<&str>| rusty_drive_core::RemoteNode {
        uid: "u".into(),
        parent_uid: None,
        name: Some("x".into()),
        node_type: rusty_drive_core::NodeType::File,
        size: None,
        claimed_size: None,
        modification_time: None,
        claimed_modification_time: None,
        media_type: media.map(|m| m.to_owned()),
        is_shared: false,
        trash_time: None,
    };
    assert!(node(Some("application/vnd.proton.doc")).is_proton_doc());
    assert!(node(Some("application/vnd.proton.sheet")).is_proton_doc());
    assert!(node(Some("application/vnd.proton.slide")).is_proton_doc());
    assert!(!node(Some("application/pdf")).is_proton_doc());
    assert!(!node(Some("text/plain")).is_proton_doc());
    assert!(!node(None).is_proton_doc());
}
