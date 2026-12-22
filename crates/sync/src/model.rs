//! Core data model of the sync engine.
//!
//! The engine mirrors a local folder tree and a remote Drive subtree and
//! reconciles them against a persisted baseline: every synced path has a
//! row recording what the local and remote sides looked like after the
//! last verified operation. A change is only acted on when it differs from
//! that baseline. This is what prevents echo loops (the upload must
//! not be seen as a remote change and vice versa).

use std::fmt;

use proton_drive_core::RemoteNode;

/// Relative path (unix-style segments, no leading slash). `[]` is the root
/// itself; entries are names only (no escaped characters; this is the
/// LOCAL side, so paths are real filesystem names).
pub type RelPath = Vec<String>;

/// What the local filesystem looks like for one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalStat {
    pub is_dir: bool,
    pub size: u64,
    /// Modification time in milliseconds since epoch.
    pub mtime_ms: i64,
}

/// What the remote side looks like for one path. The fingerprint is what
/// we compare to detect content changes; for files it combines the
/// plaintext size (claimed by the uploading client) and the remote
/// modification time, so remote edits are detected without downloading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteStat {
    pub uid: String,
    pub is_dir: bool,
    /// `"<claimed-size>:<modification-time>"` for files; for folders only
    /// the uid matters (folder mtimes are not reliable change signals).
    pub fingerprint: String,
}

impl RemoteStat {
    pub fn from_node(node: &RemoteNode) -> Self {
        let fingerprint = if node.node_type == proton_drive_core::NodeType::File {
            let size = node.claimed_size.unwrap_or(0);
            let mtime = node.modification_time.clone().unwrap_or_default();
            format!("{size}:{mtime}")
        } else {
            String::new()
        };
        Self {
            uid: node.uid.clone(),
            is_dir: node.node_type == proton_drive_core::NodeType::Folder,
            fingerprint,
        }
    }
}

/// One baseline row: both sides as they looked after the last verified op.
#[derive(Debug, Clone)]
pub struct BaselineRow {
    pub rel: RelPath,
    pub local: LocalStat,
    pub remote: RemoteStat,
    /// Consecutive complete remote scans in which this row's remote side
    /// was missing (safety counter before a local delete is planned).
    pub remote_missing: u32,
}

/// One planned synchronization operation, in an order the executor runs
/// them: creates first, then transfers, then moves, then deletions.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    CreateRemoteDir {
        rel: RelPath,
    },
    CreateLocalDir {
        rel: RelPath,
    },
    UploadFile {
        rel: RelPath,
    },
    DownloadFile {
        rel: RelPath,
    },
    /// Download a remote file to a different local path (conflict copy).
    DownloadAs {
        from: RelPath,
        to: RelPath,
    },
    RenameRemote {
        from: RelPath,
        to: RelPath,
    },
    RenameLocal {
        from: RelPath,
        to: RelPath,
    },
    /// Cross-parent remote move (parents are created first).
    MoveRemote {
        from: RelPath,
        to: RelPath,
    },
    /// Cross-parent local move.
    MoveLocal {
        from: RelPath,
        to: RelPath,
    },
    /// Trash the remote node (recoverable; permanent delete never exists).
    TrashRemote {
        rel: RelPath,
        expect_uid: String,
    },
    /// Trash the local path (XDG trash; used when the local copy holds
    /// changes that exist nowhere else).
    TrashLocal {
        rel: RelPath,
    },
    /// Remove the local path outright. Used only for remote-originated
    /// deletions of an unmodified local copy: Proton trash is the recovery
    /// copy, and restoring the node there re-syncs it back. Never used for
    /// locally modified files (those keep the OS trash path).
    DeleteLocal {
        rel: RelPath,
    },
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Op::CreateRemoteDir { rel } => write!(f, "create-remote-dir {rel:?}"),
            Op::CreateLocalDir { rel } => write!(f, "create-local-dir {rel:?}"),
            Op::UploadFile { rel } => write!(f, "upload {rel:?}"),
            Op::DownloadFile { rel } => write!(f, "download {rel:?}"),
            Op::DownloadAs { from, to } => write!(f, "download-as {from:?} -> {to:?}"),
            Op::RenameRemote { from, to } => write!(f, "rename-remote {from:?} -> {to:?}"),
            Op::RenameLocal { from, to } => write!(f, "rename-local {from:?} -> {to:?}"),
            Op::MoveRemote { from, to } => write!(f, "move-remote {from:?} -> {to:?}"),
            Op::MoveLocal { from, to } => write!(f, "move-local {from:?} -> {to:?}"),
            Op::TrashRemote { rel, .. } => write!(f, "trash-remote {rel:?}"),
            Op::TrashLocal { rel } => write!(f, "trash-local {rel:?}"),
            Op::DeleteLocal { rel } => write!(f, "delete-local {rel:?}"),
        }
    }
}

/// Conflict policy when both sides changed since the baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    /// Keep both: the remote side is downloaded under a new name
    /// (or the local side uploaded under a new name, depending on the
    /// conflict kind). Never overwrites.
    #[default]
    KeepBoth,
    LocalWins,
    RemoteWins,
}

pub fn rel_of(segments: &[String]) -> RelPath {
    segments.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_op_displays() {
        let rel: RelPath = vec!["a".into()];
        let from: RelPath = vec!["a".into()];
        let to: RelPath = vec!["b".into()];
        let ops = vec![
            Op::CreateRemoteDir { rel: rel.clone() },
            Op::CreateLocalDir { rel: rel.clone() },
            Op::UploadFile { rel: rel.clone() },
            Op::DownloadFile { rel: rel.clone() },
            Op::DownloadAs {
                from: from.clone(),
                to: to.clone(),
            },
            Op::RenameRemote {
                from: from.clone(),
                to: to.clone(),
            },
            Op::RenameLocal {
                from: from.clone(),
                to: to.clone(),
            },
            Op::MoveRemote {
                from: from.clone(),
                to: to.clone(),
            },
            Op::MoveLocal {
                from: from.clone(),
                to: to.clone(),
            },
            Op::TrashRemote {
                rel: rel.clone(),
                expect_uid: "u1".into(),
            },
            Op::TrashLocal { rel: rel.clone() },
            Op::DeleteLocal { rel: rel.clone() },
        ];
        for op in ops {
            assert!(!op.to_string().is_empty(), "{op:?}");
        }
    }

    #[test]
    fn remote_stat_from_node_branches() {
        use proton_drive_core::NodeType;
        let node = proton_drive_core::RemoteNode {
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
    }

    #[test]
    fn rel_of_builds_from_segments() {
        assert_eq!(
            rel_of(&["a".to_string(), "b".to_string()]),
            vec!["a".to_string(), "b".to_string()]
        );
    }
}
