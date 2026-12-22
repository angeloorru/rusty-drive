//! Types shared across the wrapper: nodes, transfer summaries, strategies.

use std::fmt;

/// Version banner of the CLI (`proton-drive version`):
/// The official client banner, e.g. `cli-drive@0.9.0+75612299` / `js@0.22.2+75612299`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliVersion {
    pub cli: String,
    pub sdk: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeType {
    File,
    Folder,
    Album,
    Photo,
}

impl NodeType {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "file" => Some(Self::File),
            "folder" => Some(Self::Folder),
            "album" => Some(Self::Album),
            "photo" => Some(Self::Photo),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Folder => "folder",
            Self::Album => "album",
            Self::Photo => "photo",
        }
    }
}

impl fmt::Display for NodeType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A node as reported by the CLI.
///
/// `name` is `None` when the CLI cannot decrypt or resolve the name. Remote
/// paths then address the node by UID instead (see `docs/cli-surface.md`).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteNode {
    pub uid: String,
    pub parent_uid: Option<String>,
    pub name: Option<String>,
    pub node_type: NodeType,
    /// Files: revision storage size **on the server (encrypted)**. Folders:
    /// total storage size.
    pub size: Option<u64>,
    /// Files: plaintext size as claimed by the uploading client
    /// (`activeRevision.claimedSize`), when the CLI reports it.
    pub claimed_size: Option<u64>,
    /// Raw timestamp exactly as emitted by the CLI (ISO-8601 string or epoch
    /// number). Stored as a string so baselines can compare exact values.
    pub modification_time: Option<String>,
    pub media_type: Option<String>,
    pub is_shared: bool,
    pub trash_time: Option<String>,
}

/// Conflict strategy for individual files during upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UploadFileStrategy {
    CreateNewRevision,
    #[default]
    Rename,
    Replace,
    Skip,
}

/// Conflict strategy for folders during upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UploadFolderStrategy {
    #[default]
    Merge,
    Rename,
    Replace,
    Skip,
}

/// Conflict strategy for individual files during download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DownloadFileStrategy {
    #[default]
    Rename,
    Remove,
    Skip,
}

/// Conflict strategy for folders during download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DownloadFolderStrategy {
    #[default]
    Merge,
    Rename,
    Remove,
    Skip,
}

/// Strategies are always passed explicitly: with `--json` the CLI cannot
/// prompt interactively, and prompting would hang a GUI subprocess.
#[derive(Debug, Clone, Default)]
pub struct UploadOpts {
    pub file_conflict: UploadFileStrategy,
    pub folder_conflict: UploadFolderStrategy,
    pub skip_thumbnails: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DownloadOpts {
    pub file_conflict: DownloadFileStrategy,
    pub folder_conflict: DownloadFolderStrategy,
}

impl UploadFileStrategy {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::CreateNewRevision => "create-new-revision",
            Self::Rename => "rename",
            Self::Replace => "replace",
            Self::Skip => "skip",
        }
    }
}
impl UploadFolderStrategy {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rename => "rename",
            Self::Replace => "replace",
            Self::Skip => "skip",
        }
    }
}
impl DownloadFileStrategy {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::Remove => "remove",
            Self::Skip => "skip",
        }
    }
}
impl DownloadFolderStrategy {
    pub fn as_arg(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rename => "rename",
            Self::Remove => "remove",
            Self::Skip => "skip",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferOp {
    Upload,
    Download,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransferSkip {
    pub name: String,
    pub node_uid: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransferFailure {
    pub name: String,
    pub node_uid: Option<String>,
    pub error: String,
}

/// Aggregated result of an upload or download run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TransferSummary {
    pub operation: Option<TransferOp>,
    pub transferred_items: u64,
    pub transferred_bytes: u64,
    pub skipped_items: u64,
    pub failed_items: u64,
    pub skipped: Vec<TransferSkip>,
    pub failures: Vec<TransferFailure>,
}

impl TransferSummary {
    pub fn ok(&self) -> bool {
        self.failed_items == 0 && self.failures.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
