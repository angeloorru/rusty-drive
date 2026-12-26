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
    /// This is the server-side stamp and can trail the content's source
    /// mtime by seconds or hours.
    pub modification_time: Option<String>,
    /// The content's source mtime as claimed by the uploading client
    /// (`activeRevision.claimedModificationTime`): the mtime the client
    /// read from the file at upload. For the engine's own uploads this
    /// equals the local file's mtime.
    pub claimed_modification_time: Option<String>,
    pub media_type: Option<String>,
    pub is_shared: bool,
    pub trash_time: Option<String>,
}

impl RemoteNode {
    /// True for Proton's cloud-native document types (Docs, Sheets, and
    /// any future `application/vnd.proton.*` kind). They report
    /// `type: "file"` but have no downloadable content: the CLI's
    /// download produces nothing for them, so syncers must skip them
    /// instead of planning transfers.
    #[doc(hidden)]
    pub fn is_proton_doc(&self) -> bool {
        self.media_type
            .as_deref()
            .is_some_and(|m| m.starts_with("application/vnd.proton."))
    }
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
