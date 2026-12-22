//! Tolerant JSON extraction from CLI `--json` output.
//!
//! Exact shapes are pinned by fixtures captured with `scripts/verify-cli.sh`
//! (see `docs/cli-surface.md`); parsers accept known field aliases and fail
//! loudly with [`Error::Schema`] rather than guessing.

use serde_json::Value;

use crate::errors::{Error, Result};
use crate::types::{
    CliVersion, NodeType, RemoteNode, TransferFailure, TransferOp, TransferSkip, TransferSummary,
};

/// Parse CLI stdout: a single JSON document, or NDJSON lines (returned as an
/// array). Empty output is a schema error; a successful command must emit
/// something.
pub fn parse_output(bytes: &[u8]) -> Result<Value> {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(Error::Schema("CLI produced no JSON output".into()));
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    let lines: std::result::Result<Vec<Value>, _> = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(serde_json::from_str)
        .collect();
    match lines {
        Ok(lines) => Ok(Value::Array(lines)),
        Err(e) => Err(Error::Schema(format!(
            "output is neither one JSON document nor JSON lines: {e}"
        ))),
    }
}

/// First non-null value found under any of the alias keys.
pub fn pick<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| v.get(*k).filter(|x| !x.is_null()))
}

/// Nested lookup: walk each key as an object field, `None` on any miss.
pub fn pick_path<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = v;
    for k in path {
        cur = cur.get(*k)?;
    }
    Some(cur)
}

pub fn req_str(v: &Value, field: &str, aliases: &[&str]) -> Result<String> {
    aliases
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .map(str::to_owned)
        .ok_or_else(|| Error::Schema(format!("missing string field {field}")))
}

pub fn opt_str(v: &Value, aliases: &[&str]) -> Option<String> {
    aliases
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .map(str::to_owned)
}

/// A field that can be a string or a number (e.g. timestamps).
pub fn opt_scalar(v: &Value, aliases: &[&str]) -> Option<String> {
    aliases.iter().find_map(|k| match v.get(*k) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

pub fn opt_u64(v: &Value, aliases: &[&str]) -> Option<u64> {
    aliases
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_u64))
}

pub fn opt_bool(v: &Value, aliases: &[&str]) -> bool {
    aliases
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_bool))
        .unwrap_or(false)
}

/// Parse one node object. Names may be absent (undecryptable/conflicting...
/// addressed by UID) or an object (error result) then both become `None`.
pub fn node(v: &Value) -> Result<RemoteNode> {
    let obj = v
        .as_object()
        .ok_or_else(|| Error::Schema(format!("expected a node object, got {}", kind_name(v))))?;
    let uid = req_str(v, "uid", &["uid", "nodeUid", "id"])?;
    let ty = req_str(v, "type", &["type", "nodeType", "kind"])?;
    let node_type = NodeType::parse(&ty)
        .ok_or_else(|| Error::Schema(format!("unknown node type {ty:?} in {uid:?}")))?;

    // Real CLI: names are SDK Result values
    // `{"ok":true,"value":"..."}`. A plain string is accepted for
    // forward-compat; `ok:false`/missing means undecryptable → addressed
    // by UID. Unusable aliases fall through to `nodeName`.
    let name = ["name", "nodeName"]
        .iter()
        .find_map(|key| match obj.get(*key) {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Object(map)) => {
                if map.get("ok").and_then(Value::as_bool) == Some(true) {
                    map.get("value").and_then(Value::as_str).map(str::to_owned)
                } else {
                    None
                }
            }
            _ => None,
        });

    let mut size = opt_u64(v, &["size", "totalStorageSize"]);
    let mut claimed_size = None;
    if let Some(rev) = pick_path(v, &["activeRevision"]) {
        if size.is_none() {
            size = opt_u64(rev, &["storageSize"]);
        }
        claimed_size = opt_u64(rev, &["claimedSize"]);
    }

    Ok(RemoteNode {
        uid,
        parent_uid: opt_str(v, &["parentUid", "parentId"]),
        name,
        node_type,
        size,
        claimed_size,
        modification_time: opt_scalar(v, &["modificationTime", "modified", "fileModTime", "mtime"]),
        media_type: opt_str(v, &["mediaType", "mimeType"]),
        is_shared: opt_bool(v, &["isShared", "shared"]),
        trash_time: opt_scalar(v, &["trashTime", "trashedAt"]),
    })
}

/// Parse a list result: an array of nodes, or (tolerantly) a single node.
pub fn nodes(v: &Value) -> Result<Vec<RemoteNode>> {
    match v {
        Value::Array(items) => items.iter().map(node).collect(),
        Value::Object(_) => Ok(vec![node(v)?]),
        _ => Err(Error::Schema(format!(
            "expected a node list, got {}",
            kind_name(v)
        ))),
    }
}

/// Parse an upload/download summary. Counter fields may sit at the top
/// level or under `counters`/`summary`.
pub fn transfer_summary(v: &Value) -> Result<TransferSummary> {
    let ctx: &Value = match pick_path(v, &["counters"]).or_else(|| pick_path(v, &["summary"])) {
        Some(c) if c.is_object() => c,
        _ => v,
    };

    let mut summary = TransferSummary {
        operation: match opt_str(v, &["operation"]).as_deref() {
            Some("upload") => Some(TransferOp::Upload),
            Some("download") => Some(TransferOp::Download),
            _ => None,
        },
        transferred_items: opt_u64(ctx, &["transferredItems", "transferred"]).unwrap_or(0),
        transferred_bytes: opt_u64(ctx, &["transferredBytes"]).unwrap_or(0),
        skipped_items: opt_u64(ctx, &["skippedItems", "skipped"]).unwrap_or(0),
        failed_items: opt_u64(ctx, &["failedItems", "failedCount"]).unwrap_or(0),
        skipped: Vec::new(),
        failures: Vec::new(),
    };

    if let Some(items) = ["skipped", "skips"]
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_array))
    {
        for item in items {
            summary.skipped.push(TransferSkip {
                name: opt_str(item, &["name", "fileName"]).unwrap_or_default(),
                node_uid: opt_str(item, &["nodeUid", "uid"]),
            });
        }
    }

    if let Some(items) = ["failures", "failedItems"]
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_array))
    {
        for item in items {
            summary.failures.push(TransferFailure {
                name: opt_str(item, &["name", "fileName"]).unwrap_or_default(),
                node_uid: opt_str(item, &["nodeUid", "uid"]),
                error: pick(item, &["error", "message"])
                    .map(|e| match e {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default(),
            });
        }
    }
    summary.failed_items = summary.failed_items.max(summary.failures.len() as u64);

    Ok(summary)
}

/// Parse per-item results of `move`/`trash`/`restore` (probed 0.9.0):
/// an array of `{"uid": "...", "ok": bool}` objects.
pub fn uid_results(v: &Value) -> Result<Vec<(String, bool)>> {
    let items = v.as_array().ok_or_else(|| {
        Error::Schema(format!(
            "expected per-item results array, got {}",
            kind_name(v)
        ))
    })?;
    items
        .iter()
        .map(|item| {
            let uid = req_str(item, "uid", &["uid", "nodeUid"])?;
            let ok = opt_bool(item, &["ok", "success"]);
            Ok((uid, ok))
        })
        .collect()
}

/// Parse a `filesystem size` result (probed 0.9.0: `{"size":N,...}`);
/// accepts common numeric fields at the top level or nested.
pub fn size_bytes(v: &Value) -> Result<u64> {
    for ctx in [
        Some(v),
        pick_path(v, &["size"]),
        pick_path(v, &["result"]),
        pick_path(v, &["data"]),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(n) = opt_u64(
            ctx,
            &["size", "totalStorageSize", "bytes", "total", "value"],
        ) {
            return Ok(n);
        }
    }
    Err(Error::Schema(format!(
        "size output has no numeric size field: {}",
        serde_json::to_string(v).unwrap_or_else(|_| "<unprintable>".into())
    )))
}

/// Parse the human-readable `version` banner (no `--json` support).
/// Lenient: unparseable lines yield empty fields; [`crate::surface::Surface`]
/// treats unknown versions as untested.
pub fn cli_version_text(text: &str) -> CliVersion {
    let pick_version = |needle: &str| -> String {
        text.lines()
            .find(|l| l.contains(needle))
            .and_then(|l| l.rsplit('@').next())
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    CliVersion {
        cli: pick_version("cli-drive@"),
        sdk: pick_version("js@"),
    }
}

fn kind_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        let c =
            cli_version_text("Proton Drive CLI cli-drive@0.9.0+1\nProton Drive SDK js@0.22.2+2\n");
        assert_eq!(c.cli, "0.9.0+1");
        assert_eq!(c.sdk, "0.22.2+2");
        let c = cli_version_text("no banner here");
        assert_eq!(c.cli, "");
        assert_eq!(c.sdk, "");
    }
}
