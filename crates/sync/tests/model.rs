use rusty_drive_sync::model::*;

#[test]
fn every_op_displays() {
    let rel: RelPath = vec!["a".into()];
    let from: RelPath = vec!["a".into()];
    let to: RelPath = vec!["b".into()];
    let stat = LocalStat {
        is_dir: false,
        size: 5,
        mtime_ms: 1000,
    };
    let ops = vec![
        Op::CreateRemoteDir { rel: rel.clone() },
        Op::CreateLocalDir { rel: rel.clone() },
        Op::UploadFile { rel: rel.clone() },
        Op::DownloadFile {
            rel: rel.clone(),
            expected_local: None,
        },
        Op::DownloadAs {
            from: from.clone(),
            to: to.clone(),
            expected_local: None,
        },
        Op::RenameRemote {
            from: from.clone(),
            to: to.clone(),
            expect_uid: "u1".into(),
        },
        Op::MoveRemote {
            from: from.clone(),
            to: to.clone(),
            expect_uid: "u1".into(),
        },
        Op::MoveLocal {
            from: from.clone(),
            to: to.clone(),
            expected_local: Some(stat.clone()),
        },
        Op::TrashRemote {
            rel: rel.clone(),
            expect_uid: "u1".into(),
        },
        Op::TrashLocal {
            rel: rel.clone(),
            expected_local: Some(stat.clone()),
        },
        Op::DeleteLocal {
            rel: rel.clone(),
            expected_local: Some(stat),
        },
    ];
    for op in ops {
        assert!(!op.to_string().is_empty(), "{op:?}");
    }
}

#[test]
fn remote_stat_from_node_branches() {
    use rusty_drive_core::NodeType;
    let node = rusty_drive_core::RemoteNode {
        uid: "u1".into(),
        parent_uid: Some("root".into()),
        name: Some("a.txt".into()),
        node_type: NodeType::File,
        size: None,
        claimed_size: Some(5),
        modification_time: Some("2026-01-01T00:00:00.000Z".into()),
        media_type: None,
        is_shared: false,
        trash_time: None,
    };
    let stat = RemoteStat::from_node(&node);
    assert!(!stat.is_dir);
    assert!(stat.fingerprint.contains("5"));
    assert_eq!(stat.uid, "u1");

    let mut dir = node.clone();
    dir.node_type = NodeType::Folder;
    dir.name = Some("docs".into());
    assert!(RemoteStat::from_node(&dir).is_dir);
    assert!(RemoteStat::from_owned_node(dir).is_dir);
}
