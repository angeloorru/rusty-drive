use serde_json::{Value, json};

use rusty_drive_core::Error;
use rusty_drive_core::parse::*;
use rusty_drive_core::types::{NodeType, TransferOp};

#[test]
fn parses_ndjson_into_array() {
    let out = b"{\"uid\":\"a\"}\n{\"uid\":\"b\"}\n";
    let v = parse_output(out).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
}

#[test]
fn parses_single_document() {
    let out = b"{\"uid\":\"a\",\"type\":\"folder\",\"name\":\"x\"}";
    let v = parse_output(out).unwrap();
    let n = node(&v).unwrap();
    assert_eq!(n.uid, "a");
    assert_eq!(n.node_type, NodeType::Folder);
}

#[test]
fn empty_output_is_schema_error() {
    assert!(matches!(parse_output(b""), Err(Error::Schema(_))));
    assert!(matches!(parse_output(b"  \n "), Err(Error::Schema(_))));
}

#[test]
fn node_aliases_and_fallbacks() {
    let v = json!({
        "uid": "n1",
        "nodeType": "file",
        "fileModTime": 1735689600,
        "activeRevision": {"storageSize": 42},
        "isShared": true,
        "mediaType": "text/plain",
    });
    let n = node(&v).unwrap();
    assert_eq!(n.node_type, NodeType::File);
    assert_eq!(n.size, Some(42));
    assert_eq!(n.modification_time.as_deref(), Some("1735689600"));
    assert!(n.is_shared);
    assert_eq!(n.media_type.as_deref(), Some("text/plain"));
    assert!(n.name.is_none());
    assert!(n.parent_uid.is_none());
}

#[test]
fn node_name_may_be_an_error_object() {
    let v = json!({"uid": "n1", "type": "folder", "name": {"error": "decrypt"}});
    let n = node(&v).unwrap();
    assert!(n.name.is_none());
}

#[test]
fn node_rejects_unknown_type() {
    let v = json!({"uid": "n1", "type": "blob"});
    assert!(matches!(node(&v), Err(Error::Schema(_))));
}

#[test]
fn aliases_skip_null_and_wrong_type_values() {
    let v = json!({
        "uid": null,
        "nodeUid": "u1",
        "name": null,
        "nodeName": "a.txt",
        "type": "file",
        "size": null,
        "totalStorageSize": 5,
        "isShared": null,
        "shared": true,
    });
    let n = node(&v).unwrap();
    assert_eq!(n.uid, "u1");
    assert_eq!(n.name.as_deref(), Some("a.txt"));
    assert_eq!(n.size, Some(5));
    assert!(n.is_shared);
    assert_eq!(
        pick(&v, &["missing", "name", "nodeUid"]),
        Some(&json!("u1"))
    );

    // An unusable (undecryptable) `name` falls through to `nodeName`.
    let v = json!({"uid": "u2", "type": "file", "name": {"ok": false}, "nodeName": "b.txt"});
    assert_eq!(node(&v).unwrap().name.as_deref(), Some("b.txt"));

    // A wrong-typed first alias does not mask a later valid one.
    let v = json!({"uid": 1, "nodeUid": "u3", "type": "file"});
    assert_eq!(node(&v).unwrap().uid, "u3");
}

#[test]
fn summary_nested_counters() {
    let v = json!({
        "operation": "upload",
        "counters": {
            "transferredItems": 2,
            "transferredBytes": 100,
            "skippedItems": 1,
            "failedItems": 1
        },
        "skipped": [{"name": "dup.txt", "nodeUid": "d1"}],
        "failures": [{"name": "bad.txt", "error": {"code": 429, "message": "rate limited"}}],
    });
    let s = transfer_summary(&v).unwrap();
    assert_eq!(s.operation, Some(TransferOp::Upload));
    assert_eq!(s.transferred_items, 2);
    assert_eq!(s.transferred_bytes, 100);
    assert_eq!(s.skipped.len(), 1);
    assert_eq!(
        s.failures[0].error,
        "{\"code\":429,\"message\":\"rate limited\"}"
    );
}

#[test]
fn version_banner_parsing() {
    let text = "Proton Drive CLI cli-drive@0.9.0+75612299\nProton Drive SDK js@0.22.2+75612299\nYou are running the latest version.";
    let v = cli_version_text(text);
    assert_eq!(v.cli, "0.9.0+75612299");
    assert_eq!(v.sdk, "0.22.2+75612299");
}

#[test]
fn parse_output_rejects_garbage_and_empty() {
    assert!(matches!(
        parse_output(b"not json at all"),
        Err(Error::Schema(_))
    ));
    assert!(matches!(parse_output(b""), Err(Error::Schema(_))));
}

#[test]
fn parse_output_accepts_single_object_and_ndjson() {
    let v = parse_output(b"{\"a\":1}").unwrap();
    assert_eq!(v["a"], 1);
    let v = parse_output(b"{\"a\":1}\n{\"a\":2}\n").unwrap();
    assert!(v.is_array());
}

#[test]
fn nodes_accepts_single_object() {
    let v: Value =
        serde_json::from_str("{\"uid\":\"u1\",\"type\":\"file\",\"name\":\"a.txt\"}").unwrap();
    let nodes = nodes(&v).unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].uid, "u1");
}

#[test]
fn nodes_rejects_scalars() {
    assert!(nodes(&Value::from(3)).is_err());
}

#[test]
fn size_bytes_accepts_nested_shapes() {
    for json in ["{\"size\":42}", "{\"size\":{\"value\":42}}"] {
        let v: Value = serde_json::from_str(json).unwrap();
        assert_eq!(size_bytes(&v).unwrap(), 42, "{json}");
    }
    let v: Value = serde_json::from_str("{}").unwrap();
    assert!(size_bytes(&v).is_err());
}

#[test]
fn uid_results_parses_and_rejects() {
    let v: Value =
        serde_json::from_str("[{\"uid\":\"u1\",\"ok\":true},{\"uid\":\"u2\",\"ok\":false}]")
            .unwrap();
    assert_eq!(
        uid_results(&v).unwrap(),
        vec![("u1".into(), true), ("u2".into(), false)]
    );
    assert!(uid_results(&Value::from("nope")).is_err());
}

#[test]
fn transfer_summary_reads_wrapped_and_flat() {
    let flat: Value = serde_json::from_str(
        "{\"transferredItems\":1,\"transferredBytes\":5,\"skippedItems\":0,\"failedItems\":0,\"failures\":[]}",
    )
    .unwrap();
    assert!(transfer_summary(&flat).unwrap().ok());

    let wrapped: Value = serde_json::from_str(
        "{\"summary\":{\"transferredItems\":0,\"failedItems\":2},\"failures\":[{\"name\":\"a.txt\",\"error\":\"quota\"}],\"operation\":\"upload\"}",
    )
    .unwrap();
    let s = transfer_summary(&wrapped).unwrap();
    assert!(!s.ok());
    assert_eq!(s.failures.len(), 1);
    assert_eq!(s.failures[0].name, "a.txt");
    assert_eq!(s.failures[0].error, "quota");
    assert_eq!(s.operation, Some(TransferOp::Upload));
}

#[test]
fn summary_failures_only_is_not_ok() {
    let v = json!({"failures": [{"name": "a.txt", "error": "quota"}]});
    let s = transfer_summary(&v).unwrap();
    assert!(!s.ok());
    assert_eq!(s.failed_items, 1);
    assert_eq!(s.failures.len(), 1);

    let v = json!({"failedItems": [{"name": "b.txt", "error": "rate limit"}]});
    let s = transfer_summary(&v).unwrap();
    assert!(!s.ok());
    assert_eq!(s.failed_items, 1);
}

#[test]
fn cli_version_text_parses_and_falls_back() {
    let c = cli_version_text("Proton Drive CLI cli-drive@0.9.0+1\nProton Drive SDK js@0.22.2+2\n");
    assert_eq!(c.cli, "0.9.0+1");
    assert_eq!(c.sdk, "0.22.2+2");
    let c = cli_version_text("no banner here");
    assert_eq!(c.cli, "");
    assert_eq!(c.sdk, "");
}

#[test]
fn transfer_summary_rejects_wrong_shapes() {
    // NDJSON progress lines wrapped as an array.
    let array = json!([{"transferredItems": 1}, {"transferredItems": 2}]);
    assert!(
        matches!(transfer_summary(&array), Err(Error::Schema(_))),
        "array shape"
    );
    // Empty object.
    assert!(
        matches!(transfer_summary(&json!({})), Err(Error::Schema(_))),
        "empty object"
    );
    // Changed schema.
    assert!(
        matches!(
            transfer_summary(&json!({"done": true})),
            Err(Error::Schema(_))
        ),
        "unknown field"
    );
    // Scalar values.
    assert!(
        matches!(transfer_summary(&json!("nope")), Err(Error::Schema(_))),
        "scalar"
    );
    // Nested context without a recognized counter field.
    assert!(
        matches!(
            transfer_summary(&json!({"summary": {"other": 1}})),
            Err(Error::Schema(_))
        ),
        "nested context"
    );
    // A recognized counter or array field keeps the summary valid.
    assert!(transfer_summary(&json!({"skipped": [{"name": "a"}]})).is_ok());
    assert!(transfer_summary(&json!({"transferred": 3})).is_ok());
}

#[test]
fn transfer_summary_without_operation_field_parses() {
    let v = serde_json::json!({"transferredItems": 2, "transferredBytes": 10});
    let summary = rusty_drive_core::parse::transfer_summary(&v).unwrap();
    assert_eq!(summary.operation, None);
    assert_eq!(summary.transferred_items, 2);
    assert_eq!(summary.transferred_bytes, 10);
}

#[test]
fn schema_errors_name_the_json_kind() {
    use rusty_drive_core::parse;
    let err = parse::node(&serde_json::json!(true)).unwrap_err();
    assert!(err.to_string().contains("a boolean"), "{err}");
    let err = parse::node(&serde_json::json!(42)).unwrap_err();
    assert!(err.to_string().contains("a number"), "{err}");
    let err = parse::nodes(&serde_json::json!("nope")).unwrap_err();
    assert!(err.to_string().contains("a string"), "{err}");
}
