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
    let mut claimed_modification_time = None;
    if let Some(rev) = pick_path(v, &["activeRevision"]) {
        if size.is_none() {
            size = opt_u64(rev, &["storageSize"]);
        }
        claimed_size = opt_u64(rev, &["claimedSize"]);
        claimed_modification_time = opt_scalar(rev, &["claimedModificationTime"]);
    }

    Ok(RemoteNode {
        uid,
        parent_uid: opt_str(v, &["parentUid", "parentId"]),
        name,
        node_type,
        size,
        claimed_size,
        modification_time: opt_scalar(v, &["modificationTime", "modified", "fileModTime", "mtime"]),
        claimed_modification_time,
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

/// Counter keys that identify a transfer summary object.
const SUMMARY_KEYS: &[&str] = &[
    "transferredItems",
    "transferred",
    "skippedItems",
    "skipped",
    "skips",
    "failedItems",
    "failedCount",
    "failures",
];

fn has_summary_field(v: &Value) -> bool {
    v.is_object() && SUMMARY_KEYS.iter().any(|k| v.get(*k).is_some())
}

/// Parse an upload/download summary. Counter fields may sit at the top
/// level or under `counters`/`summary`. The summary context must be an
/// object with at least one recognized counter field; anything else
/// (progress lines wrapped as an array, `{}`, a changed schema) is a
/// schema error instead of an empty successful transfer.
pub fn transfer_summary(v: &Value) -> Result<TransferSummary> {
    let ctx: &Value = match pick_path(v, &["counters"]).or_else(|| pick_path(v, &["summary"])) {
        Some(c) if c.is_object() => c,
        _ => v,
    };
    if !has_summary_field(ctx) {
        return Err(Error::Schema(format!(
            "transfer summary must be an object with a recognized counter field, got {}",
            kind_name(v)
        )));
    }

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
