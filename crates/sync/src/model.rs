//! Core data model of the sync engine.
//!
//! The engine mirrors a local folder tree and a remote Drive subtree and
//! reconciles them against a persisted baseline: every synced path has a
//! row recording what the local and remote sides looked like after the
//! last verified operation. A change is only acted on when it differs from
//! that baseline. This is what prevents echo loops (the upload must
//! not be seen as a remote change and vice versa).

use std::fmt;

use rusty_drive_core::RemoteNode;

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
    /// The source mtime as claimed by the uploading client (see
    /// `RemoteNode::claimed_modification_time`). Used to verify the
    /// engine's own uploads: the claimed time equals the local file's
    /// mtime for those, while the server-side stamp in the fingerprint
    /// can trail it.
    pub claimed_mtime: Option<String>,
}

impl RemoteStat {
    #[doc(hidden)]
    pub fn from_node(node: &RemoteNode) -> Self {
        Self::from_owned_node(node.clone())
    }

    /// Same as [`Self::from_node`], consuming the node to avoid cloning its
    /// string fields.
    #[doc(hidden)]
    pub fn from_owned_node(node: RemoteNode) -> Self {
        let fingerprint = if node.node_type == rusty_drive_core::NodeType::File {
            let size = node.claimed_size.unwrap_or(0);
            let mtime = node.modification_time.unwrap_or_default();
            format!("{size}:{mtime}")
        } else {
            String::new()
        };
        Self {
            uid: node.uid,
            is_dir: node.node_type == rusty_drive_core::NodeType::Folder,
            fingerprint,
            claimed_mtime: node.claimed_modification_time,
        }
    }

    /// True when a local file and a remote node agree that the remote side
    /// holds exactly what the local side holds: same plaintext size.
    /// Used to baseline the engine's own uploads. Timestamps cannot do
    /// this job: the CLI's server-side stamp is the upload moment, and the
    /// claimed source mtime is set when the node is first created and
    /// preserved across revisions (a re-uploaded file keeps its original
    /// claimed time), so neither ever equals the local file's mtime on a
    /// later upload. A foreign edit landing between the upload and the
    /// post-op scan almost always changes the size; equal-size foreign
    /// edits in that window are accepted (the row then tracks the remote
    /// node and normal reconciliation applies).
    #[doc(hidden)]
    pub fn upload_agrees(l: &LocalStat, r: &RemoteStat) -> bool {
        l.size == crate::plan::remote_size(r)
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
        /// Local state observed by the scan at `rel` (`None` = path must
        /// not exist); the executor refuses to overwrite anything else.
        expected_local: Option<LocalStat>,
    },
    /// Download a remote file to a different local path (conflict copy).
    DownloadAs {
        from: RelPath,
        to: RelPath,
        /// Local state observed by the scan at `to` (normally absent).
        expected_local: Option<LocalStat>,
    },
    RenameRemote {
        from: RelPath,
        to: RelPath,
        expect_uid: String,
    },
    /// Cross-parent remote move (parents are created first).
    MoveRemote {
        from: RelPath,
        to: RelPath,
        expect_uid: String,
    },
    /// Local move following a remote move; `expected_local` is the local
    /// state observed by the scan at `from` (`None` = path must not exist).
    MoveLocal {
        from: RelPath,
        to: RelPath,
        expected_local: Option<LocalStat>,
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
        expected_local: Option<LocalStat>,
    },
    /// Remove the local path outright. Used only for remote-originated
    /// deletions of an unmodified local copy: the cloud trash is the recovery
    /// copy, and restoring the node there re-syncs it back. Never used for
    /// locally modified files (those keep the OS trash path).
    DeleteLocal {
        rel: RelPath,
        expected_local: Option<LocalStat>,
    },
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Op::CreateRemoteDir { rel } => write!(f, "create-remote-dir {rel:?}"),
            Op::CreateLocalDir { rel } => write!(f, "create-local-dir {rel:?}"),
            Op::UploadFile { rel } => write!(f, "upload {rel:?}"),
            Op::DownloadFile { rel, .. } => write!(f, "download {rel:?}"),
            Op::DownloadAs { from, to, .. } => write!(f, "download-as {from:?} -> {to:?}"),
            Op::RenameRemote { from, to, .. } => write!(f, "rename-remote {from:?} -> {to:?}"),
            Op::MoveRemote { from, to, .. } => write!(f, "move-remote {from:?} -> {to:?}"),
            Op::MoveLocal { from, to, .. } => write!(f, "move-local {from:?} -> {to:?}"),
            Op::TrashRemote { rel, .. } => write!(f, "trash-remote {rel:?}"),
            Op::TrashLocal { rel, .. } => write!(f, "trash-local {rel:?}"),
            Op::DeleteLocal { rel, .. } => write!(f, "delete-local {rel:?}"),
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
