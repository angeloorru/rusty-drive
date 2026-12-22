//! Parse tests against sanitized fixtures captured from the real CLI
//! All UIDs, emails, and file
//! names are placeholders.

use proton_drive_core::parse;

#[test]
fn list_nodes_with_result_names() {
    let v = parse::parse_output(include_bytes!("fixtures/cli/list.json")).unwrap();
    let nodes = parse::nodes(&v).unwrap();
    assert_eq!(nodes.len(), 3);

    let file = &nodes[0];
    assert_eq!(file.uid, "uid-file-1");
    assert_eq!(file.parent_uid.as_deref(), Some("uid-root"));
    assert_eq!(
        file.name.as_deref(),
        Some("report.odt"),
        "ok:true name value"
    );
    assert_eq!(file.node_type, proton_drive_core::NodeType::File);
    assert_eq!(file.size, Some(54213), "totalStorageSize");
    assert_eq!(
        file.modification_time.as_deref(),
        Some("2026-12-20T23:08:11.000Z")
    );
    assert_eq!(
        file.media_type.as_deref(),
        Some("application/vnd.oasis.opendocument.text")
    );

    let folder = &nodes[1];
    assert_eq!(folder.node_type, proton_drive_core::NodeType::Folder);
    assert_eq!(folder.name.as_deref(), Some("Documents"));

    // ok:false names are undecryptable → addressed by UID, name is None.
    let unreadable = &nodes[2];
    assert!(unreadable.name.is_none());
    assert_eq!(unreadable.size, Some(10));
}

#[test]
fn upload_summary_flat_shape() {
    let v = parse::parse_output(include_bytes!("fixtures/cli/upload-summary.json")).unwrap();
    let s = parse::transfer_summary(&v).unwrap();
    assert_eq!(s.transferred_items, 2);
    assert_eq!(s.transferred_bytes, 30);
    assert_eq!(s.skipped_items, 0);
    assert_eq!(s.failed_items, 0);
    assert!(s.ok());
    // Probed output has no operation field: stays None.
    assert_eq!(s.operation, None);
}

#[test]
fn trash_per_item_results() {
    let v = parse::parse_output(include_bytes!("fixtures/cli/trash-results.json")).unwrap();
    let results = parse::uid_results(&v).unwrap();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|(_, ok)| *ok));
    assert_eq!(results[0].0, "uid-folder-1");
}

#[test]
fn size_shape() {
    let v = parse::parse_output(br#"{"size":49654823815,"numberOfDescendants":1905}"#).unwrap();
    assert_eq!(parse::size_bytes(&v).unwrap(), 49654823815);
}

#[test]
fn sections_parse_as_remote_paths() {
    let v = parse::parse_output(include_bytes!("fixtures/cli/sections.json")).unwrap();
    let paths: Vec<String> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.get("path").unwrap().as_str().unwrap().to_owned())
        .collect();
    assert_eq!(paths.first().map(String::as_str), Some("/my-files"));
    // Every section path must be parseable by RemotePath.
    for p in &paths {
        proton_drive_core::RemotePath::parse(p).unwrap_or_else(|e| panic!("{p}: {e}"));
    }
}
