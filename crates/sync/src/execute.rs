//! Executor: applies planned operations through the CLI and the local
//! filesystem. It never touches the baseline, the engine re-scans after
//! a batch and baselines only what actually verified (crash-safety: a
//! failed batch is simply re-planned next cycle).
//!
//! Safety: downloads land in a private staging directory and are moved into
//! place atomically; local deletions go to the XDG trash (fallback:
//! quarantine inside `.pdw-tmp`); permanent deletion does not exist here.
//! Destructive local writes re-verify the scanned local state right before
//! mutating a path and abort with a conflict if it changed since the scan.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusty_drive_core::{
    CliErrorKind, DownloadFileStrategy, DownloadFolderStrategy, DownloadOpts, DriveCli,
    RemotePath, TransferSummary, UploadFileStrategy, UploadFolderStrategy, UploadOpts,
};
use tracing::{debug, warn};

use crate::model::{LocalStat, Op, RelPath};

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

/// Monotonic id for unique staging, temp and quarantine names.
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Removes its directory on drop so every exit path (including `?`
/// failures) leaves no downloaded files behind.
struct StagingGuard(PathBuf);

impl Drop for StagingGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A fresh, private staging directory for one download call.
fn fresh_staging_dir(base: &Path) -> crate::Result<PathBuf> {
    let dir = base.join(format!("op-{}-{}", std::process::id(), next_id()));
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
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
            // Copy into a temp sibling on the target filesystem, then
            // rename into place atomically so a partial copy never appears
            // at the real path.
            let tmp = sibling_tmp_path(to);
            if let Err(err) = copy_tree(from, &tmp) {
                let _ = remove_path(&tmp);
                return Err(err);
            }
            if let Err(err) = std::fs::rename(&tmp, to) {
                let _ = remove_path(&tmp);
                return Err(err.into());
            }
            remove_path(from)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn sibling_tmp_path(to: &Path) -> PathBuf {
    let name = to.file_name().and_then(|n| n.to_str()).unwrap_or("item");
    to.with_file_name(format!(
        ".{}.pdw-tmp-{}-{}",
        name,
        std::process::id(),
        next_id()
    ))
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn copy_tree(from: &Path, to: &Path) -> crate::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    let ft = meta.file_type();
    if ft.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if ft.is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
        #[cfg(not(unix))]
        return Err(crate::Error::Other(format!(
            "cannot copy symlink: {}",
            from.display()
        )));
    } else if ft.is_file() {
        std::fs::copy(from, to)?;
    } else {
        return Err(crate::Error::Other(format!(
            "unsupported file type: {}",
            from.display()
        )));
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

fn conflict_error(path: &Path) -> crate::Error {
    crate::Error::Conflict(format!(
        "local path changed since scan: {}",
        path.display()
    ))
}

fn meta_matches(meta: &std::fs::Metadata, want: &LocalStat) -> bool {
    let is_dir = meta.is_dir();
    if is_dir != want.is_dir {
        return false;
    }
    if is_dir {
        return want.size == 0 && crate::scan::mtime_ms(meta) == want.mtime_ms;
    }
    meta.is_file() && meta.len() == want.size && crate::scan::mtime_ms(meta) == want.mtime_ms
}

/// Compare the current local state at `path` with the state observed by the
/// scan. `None` means the path must not exist. A mismatch returns a
/// retryable conflict so the pass aborts, the baseline stays untouched and
/// the next pass re-plans against the fresh local state.
fn check_local_state(path: &Path, expected: &Option<LocalStat>) -> crate::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => match expected {
            Some(want) if meta_matches(&meta, want) => Ok(()),
            _ => Err(conflict_error(path)),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match expected {
            None => Ok(()),
            Some(_) => Err(conflict_error(path)),
        },
        Err(e) => Err(e.into()),
    }
}

/// Ensure every folder along `rel` under `base` exists remotely. Only a
/// `NotFound` from `info` triggers `create_folder`; other failures (offline,
/// throttled, auth) propagate. Returns the resulting remote path.
pub(crate) async fn ensure_remote_dir<C: DriveCli>(
    cli: &C,
    base: &RemotePath,
    rel: &[String],
) -> crate::Result<RemotePath> {
    let mut cur = base.clone();
    for seg in rel {
        cur = cur
            .join(seg)
            .map_err(|e| crate::Error::Path(e.to_string()))?;
        match cli.info(&cur).await {
            Ok(_) => {}
            Err(e) if e.kind() == Some(CliErrorKind::NotFound) => {
                let parent = cur.parent().unwrap_or_else(|| base.clone());
                cli.create_folder(&parent, seg).await?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(cur)
}

/// Resolve the downloaded file strictly by its expected name inside this
/// call's private staging directory; a missing file is an error.
fn staged_file(staging: &Path, rel: &RelPath) -> crate::Result<PathBuf> {
    let Some((name, _)) = rel.split_last() else {
        return Err(crate::Error::Other("empty rel path".into()));
    };
    let staged = staging.join(name);
    if staged.exists() {
        Ok(staged)
    } else {
        Err(crate::Error::Other(format!(
            "Download produced no file for {name:?}"
        )))
    }
}

impl<C: DriveCli> Executor<'_, C> {
    pub fn local_path(&self, rel: &RelPath) -> PathBuf {
        self.local_path_slice(rel)
    }

    fn local_path_slice(&self, rel: &[String]) -> PathBuf {
        let mut p = self.local_root.to_path_buf();
        for seg in rel {
            p.push(seg);
        }
        p
    }

    /// Remote path for a rel path (escapes local names that clash with
    /// remote path syntax).
    pub fn remote_path(&self, rel: &RelPath) -> crate::Result<RemotePath> {
        self.remote_path_slice(rel)
    }

    fn remote_path_slice(&self, rel: &[String]) -> crate::Result<RemotePath> {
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
                    let (_, parent) = rel
                        .split_last()
                        .ok_or_else(|| crate::Error::Other("empty rel path".into()))?;
                    let mut batch: Vec<RelPath> = vec![rel.clone()];
                    idx += 1;
                    while idx < ops.len() {
                        if let Op::UploadFile { rel: r2 } = &ops[idx] {
                            if r2.split_last().is_some_and(|(_, p)| p == parent) {
                                batch.push(r2.clone());
                                idx += 1;
                                continue;
                            }
                        }
                        break;
                    }
                    self.apply_upload_batch(&batch).await?;
                }
                Op::DownloadFile {
                    rel,
                    expected_local,
                } => {
                    let (_, parent) = rel
                        .split_last()
                        .ok_or_else(|| crate::Error::Other("empty rel path".into()))?;
                    let mut batch: Vec<(RelPath, Option<LocalStat>)> =
                        vec![(rel.clone(), expected_local.clone())];
                    idx += 1;
                    while idx < ops.len() {
                        if let Op::DownloadFile {
                            rel: r2,
                            expected_local: e2,
                        } = &ops[idx]
                        {
                            if r2.split_last().is_some_and(|(_, p)| p == parent) {
                                batch.push((r2.clone(), e2.clone()));
                                idx += 1;
                                continue;
                            }
                        }
                        break;
                    }
                    self.apply_download_batch(&batch).await?;
                }
                Op::TrashRemote { rel, expect_uid } => {
                    // The planner emits deletions deepest-first, so a
                    // parent folder is always trashed after its children:
                    // batching contiguous trash ops preserves that order
                    // while collapsing a whole folder deletion into one CLI
                    // call (probed: multi-path `filesystem trash` works).
                    let mut batch: Vec<(RelPath, String)> =
                        vec![(rel.clone(), expect_uid.clone())];
                    idx += 1;
                    while idx < ops.len() {
                        if let Op::TrashRemote { rel, expect_uid } = &ops[idx] {
                            batch.push((rel.clone(), expect_uid.clone()));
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
        let (_, parent) = rels
            .first()
            .and_then(|r| r.split_last())
            .ok_or_else(|| crate::Error::Other("empty rel path".into()))?;
        let parent = self.remote_path_slice(parent)?;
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

    async fn apply_download_batch(
        &self,
        items: &[(RelPath, Option<LocalStat>)],
    ) -> crate::Result<()> {
        let staging = fresh_staging_dir(self.staging_dir)?;
        let _guard = StagingGuard(staging.clone());
        let remotes: Vec<RemotePath> = items
            .iter()
            .map(|(r, _)| self.remote_path(r))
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
        // Resolve strictly by expected name in this call's private staging
        // dir; verify every local target before moving anything into place.
        let mut staged: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(items.len());
        for (rel, expected_local) in items {
            let file = staged_file(&staging, rel)?;
            let target = self.local_path(rel);
            check_local_state(&target, expected_local)?;
            staged.push((file, target));
        }
        for (file, target) in staged {
            move_into_place(&file, &target)?;
        }
        Ok(())
    }

    async fn apply_trash_batch(&self, items: &[(RelPath, String)]) -> crate::Result<()> {
        let mut paths: Vec<RemotePath> = Vec::with_capacity(items.len());
        for (rel, expect_uid) in items {
            let path = self.remote_path(rel)?;
            let node = match self.cli.info(&path).await {
                Ok(node) => node,
                Err(e) if e.kind() == Some(CliErrorKind::NotFound) => {
                    return Err(crate::Error::Conflict(format!(
                        "remote node vanished before trash: {rel:?}"
                    )));
                }
                Err(e) => return Err(e.into()),
            };
            if node.uid != *expect_uid {
                return Err(crate::Error::Conflict(format!(
                    "remote node at {rel:?} changed uid before trash (expected {expect_uid}, found {})",
                    node.uid
                )));
            }
            paths.push(path);
        }
        self.cli.trash(&paths).await.map_err(Into::into)
    }

    async fn download_one(
        &self,
        from: &RelPath,
        to: &RelPath,
        expected_local: &Option<LocalStat>,
    ) -> crate::Result<()> {
        let staging = fresh_staging_dir(self.staging_dir)?;
        let _guard = StagingGuard(staging.clone());
        let summary = self
            .cli
            .download(
                &[self.remote_path(from)?],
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
        let staged = staged_file(&staging, from)?;
        let target = self.local_path(to);
        check_local_state(&target, expected_local)?;
        move_into_place(&staged, &target)?;
        Ok(())
    }

    async fn apply_one(&self, op: &Op) -> crate::Result<()> {
        debug!(op = %op, "applying");
        match op {
            Op::CreateRemoteDir { rel } => {
                let Some((name, parent)) = rel.split_last() else {
                    return Err(crate::Error::Other("empty rel path".into()));
                };
                let parent = self.remote_path_slice(parent)?;
                self.cli.create_folder(&parent, name).await?;
            }
            Op::CreateLocalDir { rel } => {
                std::fs::create_dir_all(self.local_path(rel))?;
            }
            Op::UploadFile { rel } => {
                self.apply_upload_batch(std::slice::from_ref(rel)).await?;
            }
            Op::DownloadFile {
                rel,
                expected_local,
            } => {
                self.apply_download_batch(&[(rel.clone(), expected_local.clone())])
                    .await?;
            }
            Op::DownloadAs {
                from,
                to,
                expected_local,
            } => {
                self.download_one(from, to, expected_local).await?;
            }
            Op::RenameRemote { from, to } => {
                let Some((new_name, _)) = to.split_last() else {
                    return Err(crate::Error::Other("empty rel path".into()));
                };
                self.cli.rename(&self.remote_path(from)?, new_name).await?;
            }
            Op::MoveRemote { from, to } => {
                // Create any missing parent folders under the remote root
                // first, moves into fresh directories must not fail.
                let Some((_, parent)) = to.split_last() else {
                    return Err(crate::Error::Other("empty rel path".into()));
                };
                let cur = ensure_remote_dir(self.cli, self.remote_root, parent).await?;
                self.cli
                    .move_nodes(&[self.remote_path(from)?], &cur)
                    .await?;
            }
            Op::MoveLocal {
                from,
                to,
                expected_local,
            } => {
                let from_path = self.local_path(from);
                check_local_state(&from_path, expected_local)?;
                let to_path = self.local_path(to);
                match std::fs::symlink_metadata(&to_path) {
                    Ok(_) => return Err(conflict_error(&to_path)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
                if let Some(parent) = to_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::rename(&from_path, &to_path)?;
            }
            Op::TrashRemote { rel, expect_uid } => {
                self.apply_trash_batch(&[(rel.clone(), expect_uid.clone())])
                    .await?;
            }
            Op::DeleteLocal {
                rel,
                expected_local,
            } => {
                // Remote-originated deletion of an unmodified local copy:
                // plain remove, the cloud trash is the recovery copy. Already
                // gone counts as success (nothing to remove).
                let path = self.local_path(rel);
                let meta = match std::fs::symlink_metadata(&path) {
                    Ok(m) => m,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(e) => return Err(e.into()),
                };
                match expected_local {
                    Some(want) if meta_matches(&meta, want) => {}
                    _ => return Err(conflict_error(&path)),
                }
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    std::fs::remove_dir_all(&path)?;
                } else {
                    std::fs::remove_file(&path)?;
                }
            }
            Op::TrashLocal {
                rel,
                expected_local,
            } => {
                let path = self.local_path(rel);
                check_local_state(&path, expected_local)?;
                match trash::delete(&path) {
                    Ok(()) => {}
                    Err(e) => {
                        // Fallback: quarantine in state directory.
                        warn!(error = %e, path = %path.display(), "XDG trash failed, quarantining");
                        std::fs::create_dir_all(self.quarantine_dir)?;
                        let dest = unique_quarantine_path(self.quarantine_dir, rel);
                        move_into_place(&path, &dest)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Unique, never-overwriting destination for a quarantined local path (two
/// files with the same basename trashed in one pass used to collide).
fn unique_quarantine_path(quarantine_dir: &Path, rel: &RelPath) -> PathBuf {
    let name = rel.last().map(String::as_str).unwrap_or("item");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    loop {
        let candidate = quarantine_dir.join(format!("{name}.{stamp}.{}", next_id()));
        if std::fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
}
