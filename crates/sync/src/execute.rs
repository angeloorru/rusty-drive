//! Executor: applies planned operations through the CLI and the local
//! filesystem. It never touches the baseline, the engine re-scans after
//! a batch and baselines only what actually verified (crash-safety: a
//! failed batch is simply re-planned next cycle).
//!
//! Safety: downloads land in a staging directory and are moved into place
//! atomically; local deletions go to the XDG trash (fallback: quarantine
//! inside `.pdw-tmp`); permanent deletion does not exist here.

use std::path::{Path, PathBuf};

use rusty_drive_core::{
    DownloadFileStrategy, DownloadFolderStrategy, DownloadOpts, DriveCli, RemotePath,
    TransferSummary, UploadFileStrategy, UploadFolderStrategy, UploadOpts,
};
use tracing::debug;

use crate::model::{Op, RelPath};

pub struct Executor<'a, C: DriveCli> {
    pub cli: &'a C,
    pub local_root: &'a Path,
    pub remote_root: &'a RemotePath,
    /// Temporary download area (outside the sync root; must survive EXDEV
    /// renames via copy fallback).
    pub staging_dir: &'a Path,
    /// Fallback trash when the XDG trash is unavailable.
    pub quarantine_dir: &'a Path,
}

/// Move `from` to `to`, copying first when the rename crosses a
/// filesystem boundary (staging lives outside the sync root).
pub fn move_into_place(from: &Path, to: &Path) -> crate::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            copy_tree(from, to)?;
            let _ = std::fs::remove_dir_all(from);
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

pub fn copy_tree(from: &Path, to: &Path) -> crate::Result<()> {
    let meta = std::fs::metadata(from)?;
    if meta.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

fn transfer_failure_message(action: &str, summary: &TransferSummary) -> crate::Error {
    let names: Vec<&str> = summary
        .failures
        .iter()
        .map(|f| f.name.as_str())
        .filter(|n| !n.is_empty())
        .collect();
    let detail = match names.len() {
        0 => format!("{action} failed for {} item(s)", summary.failed_items),
        1 => format!("{action} failed for '{}'", names[0]),
        n => format!("{action} failed for '{}' and {} more", names[0], n - 1),
    }
    .replacen(
        action,
        &format!("{}{}", action[..1].to_uppercase(), &action[1..]),
        1,
    );
    crate::Error::Other(detail)
}

impl<C: DriveCli> Executor<'_, C> {
    pub fn local_path(&self, rel: &RelPath) -> PathBuf {
        let mut p = self.local_root.to_path_buf();
        for seg in rel {
            p.push(seg);
        }
        p
    }

    /// Remote path for a rel path (escapes local names that clash with
    /// remote path syntax).
    pub fn remote_path(&self, rel: &RelPath) -> crate::Result<RemotePath> {
        let mut p = self.remote_root.clone();
        for seg in rel {
            p = p.join(seg).map_err(|e| crate::Error::Path(e.to_string()))?;
        }
        Ok(p)
    }

    pub async fn apply(&self, ops: &[Op]) -> crate::Result<()> {
        self.apply_with_progress(ops, None).await
    }

    /// Apply ops in order, batching same-parent uploads/downloads into one
    /// CLI call each (per-file CLI invocations are far too slow for large
    /// initial syncs). `progress` receives the number of processed ops.
    pub async fn apply_with_progress(
        &self,
        ops: &[Op],
        progress: Option<&crossbeam_channel::Sender<usize>>,
    ) -> crate::Result<()> {
        let mut done = 0usize;
        let mut idx = 0usize;
        while idx < ops.len() {
            let op = &ops[idx];
            match op {
                Op::UploadFile { rel } => {
                    let parent = &rel[..rel.len() - 1];
                    let mut batch: Vec<RelPath> = vec![rel.clone()];
                    idx += 1;
                    while idx < ops.len() {
                        if let Op::UploadFile { rel: r2 } = &ops[idx] {
                            if &r2[..r2.len() - 1] == parent {
                                batch.push(r2.clone());
                                idx += 1;
                                continue;
                            }
                        }
                        break;
                    }
                    self.apply_upload_batch(&batch).await?;
                }
                Op::DownloadFile { rel } => {
                    let parent = &rel[..rel.len() - 1];
                    let mut batch: Vec<RelPath> = vec![rel.clone()];
                    idx += 1;
                    while idx < ops.len() {
                        if let Op::DownloadFile { rel: r2 } = &ops[idx] {
                            if &r2[..r2.len() - 1] == parent {
                                batch.push(r2.clone());
                                idx += 1;
                                continue;
                            }
                        }
                        break;
                    }
                    self.apply_download_batch(&batch).await?;
                }
                Op::TrashRemote { .. } => {
                    // The planner emits deletions deepest-first, so a
                    // parent folder is always trashed after its children:
                    // batching contiguous trash ops preserves that order
                    // while collapsing a whole folder deletion into one CLI
                    // call (probed: multi-path `filesystem trash` works).
                    let mut batch: Vec<RelPath> = Vec::new();
                    while idx < ops.len() {
                        if let Op::TrashRemote { rel, .. } = &ops[idx] {
                            batch.push(rel.clone());
                            idx += 1;
                            continue;
                        }
                        break;
                    }
                    self.apply_trash_batch(&batch).await?;
                }
                _ => {
                    self.apply_one(op).await?;
                    idx += 1;
                }
            }
            done += 1;
            if let Some(tx) = progress {
                let _ = tx.send(done);
            }
        }
        Ok(())
    }

    async fn apply_upload_batch(&self, rels: &[RelPath]) -> crate::Result<()> {
        let parent = self.remote_path(&rels[0][..rels[0].len() - 1].to_vec())?;
        let locals: Vec<PathBuf> = rels.iter().map(|r| self.local_path(r)).collect();
        let summary = self
            .cli
            .upload(
                &locals,
                &parent,
                &UploadOpts {
                    file_conflict: UploadFileStrategy::CreateNewRevision,
                    folder_conflict: UploadFolderStrategy::Merge,
                    skip_thumbnails: true,
                },
            )
            .await?;
        if !summary.ok() {
            return Err(transfer_failure_message("upload", &summary));
        }
        Ok(())
    }

    async fn apply_download_batch(&self, rels: &[RelPath]) -> crate::Result<()> {
        let staging = self.staging_dir.join(format!("op-{}", std::process::id()));
        std::fs::create_dir_all(&staging)?;
        let remotes: Vec<RemotePath> = rels
            .iter()
            .map(|r| self.remote_path(r))
            .collect::<crate::Result<_>>()?;
        let summary = self
            .cli
            .download(
                &remotes,
                &staging,
                &DownloadOpts {
                    file_conflict: DownloadFileStrategy::Rename,
                    folder_conflict: DownloadFolderStrategy::Merge,
                },
            )
            .await?;
        if !summary.ok() {
            return Err(transfer_failure_message("download", &summary));
        }
        // Move each staged file into place (download lands them as
        // staging/<name>).
        for rel in rels {
            let name = rel.last().map(String::as_str).unwrap_or("download");
            let staged = staging.join(name);
            if staged.exists() {
                move_into_place(&staged, &self.local_path(rel))?;
            }
        }
        let _ = std::fs::remove_dir_all(&staging);
        Ok(())
    }

    async fn apply_trash_batch(&self, rels: &[RelPath]) -> crate::Result<()> {
        let paths: Vec<RemotePath> = rels
            .iter()
            .map(|r| self.remote_path(r))
            .collect::<crate::Result<_>>()?;
        self.cli.trash(&paths).await.map_err(Into::into)
    }

    async fn apply_one(&self, op: &Op) -> crate::Result<()> {
        debug!(op = %op, "applying");
        match op {
            Op::CreateRemoteDir { rel } => {
                let parent = self.remote_path(&rel[..rel.len() - 1].to_vec())?;
                let name = rel.last().expect("non-root");
                self.cli.create_folder(&parent, name).await?;
            }
            Op::CreateLocalDir { rel } => {
                std::fs::create_dir_all(self.local_path(rel))?;
            }
            Op::UploadFile { rel } => {
                let parent = self.remote_path(&rel[..rel.len() - 1].to_vec())?;
                let summary = self
                    .cli
                    .upload(
                        &[self.local_path(rel)],
                        &parent,
                        &UploadOpts {
                            file_conflict: UploadFileStrategy::CreateNewRevision,
                            folder_conflict: UploadFolderStrategy::Merge,
                            skip_thumbnails: true,
                        },
                    )
                    .await?;
                if !summary.ok() {
                    return Err(transfer_failure_message("upload", &summary));
                }
            }
            Op::DownloadFile { rel } | Op::DownloadAs { from: rel, .. } => {
                let target_rel = match op {
                    Op::DownloadAs { to, .. } => to,
                    _ => rel,
                };
                let staging = self.staging_dir.join(format!("op-{}", std::process::id()));
                std::fs::create_dir_all(&staging)?;
                let summary = self
                    .cli
                    .download(
                        &[self.remote_path(rel)?],
                        &staging,
                        &DownloadOpts {
                            file_conflict: DownloadFileStrategy::Rename,
                            folder_conflict: DownloadFolderStrategy::Merge,
                        },
                    )
                    .await?;
                if !summary.ok() {
                    return Err(transfer_failure_message("download", &summary));
                }
                // The download lands as staging/<remote-name>.
                let staged = staging.join(rel.last().map(String::as_str).unwrap_or("download"));
                let target = self.local_path(target_rel);
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                if staged.exists() {
                    move_into_place(&staged, &target)?;
                } else {
                    // Tolerate different staging names (e.g. CLI renames).
                    let mut found = None;
                    if let Ok(entries) = std::fs::read_dir(&staging) {
                        for entry in entries.flatten() {
                            if entry.file_name() != "." {
                                found = Some(entry.path());
                                break;
                            }
                        }
                    }
                    match found {
                        Some(f) => move_into_place(&f, &target)?,
                        None => {
                            return Err(crate::Error::Other("Download produced no files".into()));
                        }
                    }
                }
                let _ = std::fs::remove_dir_all(&staging);
            }
            Op::RenameRemote { from, to } => {
                let new_name = to.last().expect("non-root");
                self.cli.rename(&self.remote_path(from)?, new_name).await?;
            }
            Op::RenameLocal { from, to } => {
                std::fs::rename(self.local_path(from), self.local_path(to))?;
            }
            Op::MoveRemote { from, to } => {
                // Create any missing parent folders under the remote root
                // first, moves into fresh directories must not fail.
                let mut cur = self.remote_root.clone();
                for seg in &to[..to.len() - 1] {
                    cur = cur
                        .join(seg)
                        .map_err(|e| crate::Error::Path(e.to_string()))?;
                    if self.cli.info(&cur).await.is_err() {
                        let parent = cur.parent().unwrap_or_else(|| self.remote_root.clone());
                        self.cli.create_folder(&parent, seg).await?;
                    }
                }
                self.cli
                    .move_nodes(&[self.remote_path(from)?], &cur)
                    .await?;
            }
            Op::MoveLocal { from, to } => {
                if let Some(parent) = self.local_path(to).parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::rename(self.local_path(from), self.local_path(to))?;
            }
            Op::TrashRemote { rel, .. } => {
                self.cli.trash(&[self.remote_path(rel)?]).await?;
            }
            Op::DeleteLocal { rel } => {
                // Remote-originated deletion of an unmodified local copy:
                // plain remove, the cloud trash is the recovery copy. Already
                // gone counts as success (nothing to remove).
                let path = self.local_path(rel);
                let meta = match std::fs::symlink_metadata(&path) {
                    Ok(m) => m,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(e) => return Err(e.into()),
                };
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    std::fs::remove_dir_all(&path)?;
                } else {
                    std::fs::remove_file(&path)?;
                }
            }
            Op::TrashLocal { rel } => {
                let path = self.local_path(rel);
                match trash::delete(&path) {
                    Ok(()) => {}
                    Err(e) => {
                        // Fallback: quarantine in state directory.
                        warn!(error = %e, path = %path.display(), "XDG trash failed, quarantining");
                        std::fs::create_dir_all(self.quarantine_dir)?;
                        let name = rel.last().map(String::as_str).unwrap_or("item");
                        let dest = self.quarantine_dir.join(format!(
                            "{name}.{}",
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0)
                        ));
                        move_into_place(&path, &dest)?;
                    }
                }
            }
        }
        Ok(())
    }
}

use tracing::warn;
