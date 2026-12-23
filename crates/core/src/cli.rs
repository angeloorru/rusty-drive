//! The `DriveCli` abstraction: everything the wrapper and the sync engine
//! need from the command-line client. Implemented by [`crate::subprocess::SubprocessCli`]
//! (real binary) and [`crate::mock::InMemoryCli`] (tests).
//!
//! Permanent deletion (`filesystem delete`, `empty-trash`) is deliberately
//! absent from this trait.

use std::path::{Path, PathBuf};

use crate::errors::{CliErrorKind, Error, Result};
use crate::login::LoginAttempt;
use crate::remote_path::RemotePath;
use crate::types::{CliVersion, DownloadOpts, RemoteNode, TransferSummary, UploadOpts};

pub trait DriveCli: Send + Sync + 'static {
    /// `proton-drive version`
    async fn version(&self) -> Result<CliVersion>;

    /// Liveness probe: is there an authenticated session?
    ///
    /// Default implementation: `filesystem info /my-files --json` succeeds.
    /// (There is no `auth status` command in the probed 0.9.0 surface.)
    async fn is_authenticated(&self) -> Result<bool> {
        match self.info(&RemotePath::root()).await {
            Ok(_) => Ok(true),
            Err(Error::CliFailed {
                kind: CliErrorKind::NotAuthenticated,
                ..
            }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Start the browser login (`auth login --json`). Returns immediately;
    /// the handle streams stdout, exposes the sign-in URL, and supports
    /// process-group cancellation.
    async fn login(&self) -> Result<LoginAttempt>;

    async fn logout(&self) -> Result<()>;

    /// List children of `path` (single level).
    async fn list(&self, path: &RemotePath) -> Result<Vec<RemoteNode>>;

    /// Full node metadata for `path`.
    async fn info(&self, path: &RemotePath) -> Result<RemoteNode>;

    /// Total size in bytes of the subtree at `path`.
    async fn size(&self, path: &RemotePath) -> Result<u64>;

    async fn create_folder(&self, parent: &RemotePath, name: &str) -> Result<RemoteNode>;

    /// Upload files/folders into `parent`. Strategies must be set: with
    /// `--json` the CLI cannot prompt interactively.
    async fn upload(
        &self,
        local: &[PathBuf],
        parent: &RemotePath,
        opts: &UploadOpts,
    ) -> Result<TransferSummary>;

    async fn download(
        &self,
        remote: &[RemotePath],
        local_dir: &Path,
        opts: &DownloadOpts,
    ) -> Result<TransferSummary>;

    /// Rename in place (does not move between folders).
    async fn rename(&self, path: &RemotePath, new_name: &str) -> Result<()>;

    /// Move nodes into `target_parent`.
    async fn move_nodes(&self, paths: &[RemotePath], target_parent: &RemotePath) -> Result<()>;

    /// Move nodes to trash (recoverable).
    async fn trash(&self, paths: &[RemotePath]) -> Result<()>;

    /// Restore nodes from trash.
    async fn restore(&self, paths: &[RemotePath]) -> Result<()>;
}

/// Delegating impl so shared handles (`Arc<SubprocessCli>`) satisfy the
/// trait everywhere an owned implementation would.
impl<T: DriveCli + ?Sized> DriveCli for std::sync::Arc<T> {
    async fn version(&self) -> Result<CliVersion> {
        (**self).version().await
    }

    async fn login(&self) -> Result<LoginAttempt> {
        (**self).login().await
    }

    async fn logout(&self) -> Result<()> {
        (**self).logout().await
    }

    async fn list(&self, path: &RemotePath) -> Result<Vec<RemoteNode>> {
        (**self).list(path).await
    }

    async fn info(&self, path: &RemotePath) -> Result<RemoteNode> {
        (**self).info(path).await
    }

    async fn size(&self, path: &RemotePath) -> Result<u64> {
        (**self).size(path).await
    }

    async fn create_folder(&self, parent: &RemotePath, name: &str) -> Result<RemoteNode> {
        (**self).create_folder(parent, name).await
    }

    async fn upload(
        &self,
        local: &[PathBuf],
        parent: &RemotePath,
        opts: &UploadOpts,
    ) -> Result<TransferSummary> {
        (**self).upload(local, parent, opts).await
    }

    async fn download(
        &self,
        remote: &[RemotePath],
        local_dir: &Path,
        opts: &DownloadOpts,
    ) -> Result<TransferSummary> {
        (**self).download(remote, local_dir, opts).await
    }

    async fn rename(&self, path: &RemotePath, new_name: &str) -> Result<()> {
        (**self).rename(path, new_name).await
    }

    async fn move_nodes(&self, paths: &[RemotePath], target_parent: &RemotePath) -> Result<()> {
        (**self).move_nodes(paths, target_parent).await
    }

    async fn trash(&self, paths: &[RemotePath]) -> Result<()> {
        (**self).trash(paths).await
    }

    async fn restore(&self, paths: &[RemotePath]) -> Result<()> {
        (**self).restore(paths).await
    }
}
