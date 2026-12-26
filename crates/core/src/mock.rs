//! `InMemoryCli`: a scriptable in-memory implementation of [`DriveCli`] for
//! tests and offline development.
//!
//! Nodes live in a uid-keyed tree rooted at `"root"` (`/my-files`). Uploaded
//! file bytes are stored and returned on download, so round-trip and
//! echo-prevention tests exercise real content. Scripted failures and
//! latency simulate error paths.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use std::sync::Mutex as StdMutex;
use tokio::sync::Mutex;

use crate::cli::DriveCli;
use crate::errors::{CliErrorKind, Error, Result};
use crate::login::LoginAttempt;
use crate::remote_path::RemotePath;
use crate::types::*;

pub const ROOT_UID: &str = "root";

#[derive(Debug, Default)]
struct Fs {
    nodes: HashMap<String, RemoteNode>,
    /// parent uid → ordered child uids
    children: HashMap<String, Vec<String>>,
    /// file uid → bytes
    content: HashMap<String, Vec<u8>>,
    /// trashed uid → parent uid at trash time
    original_parent: HashMap<String, String>,
    next_uid: u64,
}

#[derive(Debug)]
struct Config {
    authenticated: bool,
    fail_all: Option<CliErrorKind>,
    fail_next: Vec<CliErrorKind>,
    /// Call-targeted failures: the nth gated call (1-based, counting every
    /// gated operation since creation) fails with this kind.
    fail_calls: HashMap<usize, CliErrorKind>,
    gated_calls: usize,
    latency: Option<Duration>,
    /// Monotonic clock (ms) stamped on mutations for deterministic mtimes.
    clock_ms: u64,
}

#[derive(Clone)]
pub struct InMemoryCli {
    fs: Arc<Mutex<Fs>>,
    cfg: Arc<StdMutex<Config>>,
    fail_transfers: Arc<tokio::sync::RwLock<bool>>,
}

impl Default for InMemoryCli {
    fn default() -> Self {
        Self::new()
    }
}

fn mock_err(kind: CliErrorKind) -> Error {
    Error::CliFailed {
        code: Some(1),
        kind,
        stderr: format!("mock error ({kind})"),
    }
}

/// Lock without panicking if the mutex was poisoned by an earlier failure.
fn lock_or_recover<T>(mutex: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn root_node() -> RemoteNode {
    RemoteNode {
        uid: ROOT_UID.to_owned(),
        parent_uid: None,
        name: None,
        node_type: NodeType::Folder,
        size: None,
        claimed_size: None,
        modification_time: Some("0".into()),
        claimed_modification_time: None,
        media_type: None,
        is_shared: false,
        trash_time: None,
    }
}

impl InMemoryCli {
    pub fn new() -> Self {
        let mut fs = Fs::default();
        fs.nodes.insert(ROOT_UID.to_owned(), root_node());
        fs.children.insert(ROOT_UID.to_owned(), Vec::new());
        Self {
            fs: Arc::new(Mutex::new(fs)),
            cfg: Arc::new(StdMutex::new(Config {
                authenticated: false,
                fail_all: None,
                fail_next: Vec::new(),
                fail_calls: HashMap::new(),
                gated_calls: 0,
                latency: None,
                clock_ms: 1,
            })),
            fail_transfers: Arc::new(tokio::sync::RwLock::new(false)),
        }
    }

    // ---- Scripting API (tests / offline dev) ----

    /// Force upload/download summaries to report failures (ok() == false)
    /// without making the whole call fail. Test hook.
    pub async fn fail_transfer_summaries(&self, value: bool) {
        *self.fail_transfers.write().await = value;
    }

    pub async fn set_authenticated(&self, value: bool) {
        lock_or_recover(&self.cfg).authenticated = value;
    }

    /// Fail every gated operation with this kind (`None` clears).
    pub async fn fail_all(&self, kind: Option<CliErrorKind>) {
        lock_or_recover(&self.cfg).fail_all = kind;
    }

    /// Fail the next N gated operations with these kinds (in order).
    pub async fn fail_next(&self, kinds: impl IntoIterator<Item = CliErrorKind>) {
        lock_or_recover(&self.cfg).fail_next.extend(kinds);
    }

    /// Fail the nth gated operation (1-based, counting every gated call
    /// since creation) with this kind, regardless of earlier calls'
    /// outcomes. For injection points `fail_next` cannot reach (an early
    /// `info` consumes its failures first).
    pub async fn fail_call(&self, n: usize, kind: CliErrorKind) {
        lock_or_recover(&self.cfg).fail_calls.insert(n, kind);
    }

    pub async fn set_latency(&self, latency: Option<Duration>) {
        lock_or_recover(&self.cfg).latency = latency;
    }

    /// Set the synthetic modification-time clock (epoch ms). Uploads stamp
    /// nodes with this advancing clock, like the real CLI stamps the
    /// upload time. A plausible value makes the engine's fingerprint
    /// comparisons verifiable instead of failing open.
    pub async fn set_clock_ms(&self, ms: u64) {
        lock_or_recover(&self.cfg).clock_ms = ms;
    }

    /// Seed a node into the tree (children link via `parent_uid`; `None`
    /// links to the root).
    pub async fn seed(&self, node: RemoteNode, content: Vec<u8>) {
        let mut fs = self.fs.lock().await;
        let parent = node
            .parent_uid
            .clone()
            .unwrap_or_else(|| ROOT_UID.to_owned());
        fs.children
            .entry(parent.clone())
            .or_default()
            .push(node.uid.clone());
        if node.node_type == NodeType::File {
            fs.content.insert(node.uid.clone(), content);
        }
        fs.nodes.insert(node.uid.clone(), node);
        let n = fs.next_uid.max(1 + fs.nodes.len() as u64);
        fs.next_uid = n;
    }

    /// All nodes (any order) for assertions.
    pub async fn snapshot(&self) -> Vec<RemoteNode> {
        self.fs.lock().await.nodes.values().cloned().collect()
    }

    pub async fn content_of(&self, uid: &str) -> Option<Vec<u8>> {
        self.fs.lock().await.content.get(uid).cloned()
    }

    pub async fn child_uids(&self, parent_uid: &str) -> Vec<String> {
        self.fs
            .lock()
            .await
            .children
            .get(parent_uid)
            .cloned()
            .unwrap_or_default()
    }

    // ---- Internals ----

    /// Failure injection + auth gate + latency, applied to every gated op.
    async fn apply_gate(&self) -> Result<()> {
        let (fail, latency) = {
            let mut cfg = lock_or_recover(&self.cfg);
            cfg.gated_calls += 1;
            let call = cfg.gated_calls;
            let fail = cfg
                .fail_all
                .or_else(|| {
                    if cfg.fail_next.is_empty() {
                        None
                    } else {
                        Some(cfg.fail_next.remove(0))
                    }
                })
                .or_else(|| cfg.fail_calls.remove(&call));
            (fail, cfg.latency)
        };
        if let Some(d) = latency {
            tokio::time::sleep(d).await;
        }
        if let Some(kind) = fail {
            return Err(mock_err(kind));
        }
        if !lock_or_recover(&self.cfg).authenticated {
            return Err(mock_err(CliErrorKind::NotAuthenticated));
        }
        Ok(())
    }

    fn next_mtime(&self) -> (String, u64) {
        let cfg = &mut *lock_or_recover(&self.cfg);
        let now = cfg.clock_ms;
        cfg.clock_ms += 1;
        (now.to_string(), now)
    }

    /// The local file's modification time as an epoch-ms string. File
    /// uploads carry it as the CLAIMED source mtime (like the real CLI's
    /// `activeRevision.claimedModificationTime`); the node's
    /// `modification_time` stays the upload-time stamp.
    fn source_mtime_ms(meta: &std::fs::Metadata) -> String {
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| (d.as_millis() as u64).to_string())
            .unwrap_or_else(|| "0".into())
    }

    /// Resolve a remote path to a uid.
    async fn resolve(&self, path: &RemotePath) -> Result<String> {
        let fs = self.fs.lock().await;
        let mut cur = ROOT_UID.to_owned();
        for seg in path.segments() {
            // Section roots: only /my-files exists in the mock.
            if seg == "my-files" {
                continue;
            }
            if seg == "trash" || seg == "shared-with-me" {
                return Err(mock_err(CliErrorKind::NotFound));
            }
            let children = fs.children.get(&cur).cloned().unwrap_or_default();
            let next = children.iter().find_map(|c| {
                let node = fs.nodes.get(c)?;
                if node.name.as_deref() == Some(seg.as_str()) || node.uid == seg {
                    Some(c.clone())
                } else {
                    None
                }
            });
            match next {
                Some(uid) => cur = uid,
                None => return Err(mock_err(CliErrorKind::NotFound)),
            }
        }
        Ok(cur)
    }

    fn new_uid(fs: &mut Fs) -> String {
        fs.next_uid += 1;
        format!("uid-{}", fs.next_uid - 1)
    }

    /// First unused "name (N)" variant of `name` among `children`.
    fn uniquify(fs: &Fs, parent_uid: &str, name: &str) -> String {
        let taken: Vec<&str> = fs
            .children
            .get(parent_uid)
            .map(|v| {
                v.iter()
                    .filter_map(|c| fs.nodes.get(c)?.name.as_deref())
                    .collect()
            })
            .unwrap_or_default();
        if !taken.contains(&name) {
            return name.to_owned();
        }
        let (stem, ext) = match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
            _ => (name, None),
        };
        let mut n = 1;
        loop {
            let candidate = match ext {
                Some(ext) => format!("{stem} ({n}).{ext}"),
                None => format!("{name} ({n})"),
            };
            if !taken.iter().any(|t| *t == candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    async fn upload_path(
        &self,
        local: &Path,
        parent_uid: &str,
        opts: &UploadOpts,
        summary: &mut TransferSummary,
        counters: &mut (u64, u64, u64, u64),
    ) -> Result<()> {
        let meta = tokio::fs::metadata(local).await?;
        let name = local
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::InvalidName(local.display().to_string()))?
            .to_owned();

        if meta.is_dir() {
            let fs = self.fs.lock().await;
            let children = fs.children.get(parent_uid).cloned().unwrap_or_default();
            let existing = children.iter().find_map(|c| {
                (fs.nodes.get(c)?.name.as_deref() == Some(name.as_str())).then(|| c.clone())
            });
            drop(fs);

            match (existing, opts.folder_conflict) {
                (Some(_), UploadFolderStrategy::Skip) => {
                    counters.2 += 1;
                    summary.skipped.push(TransferSkip {
                        name,
                        node_uid: None,
                    });
                    return Ok(());
                }
                (Some(uid), UploadFolderStrategy::Merge) => {
                    let mut entries = tokio::fs::read_dir(local).await?;
                    let mut sub: Vec<PathBuf> = Vec::new();
                    while let Some(e) = entries.next_entry().await? {
                        sub.push(e.path());
                    }
                    for p in sub {
                        Box::pin(self.upload_path(&p, &uid, opts, summary, counters)).await?;
                    }
                    return Ok(());
                }
                (Some(uid), UploadFolderStrategy::Replace) => {
                    let mut fs = self.fs.lock().await;
                    fs.nodes.remove(&uid);
                    fs.children.remove(&uid);
                    if let Some(children) = fs.children.get_mut(parent_uid) {
                        children.retain(|c| c != &uid);
                    }
                    drop(fs);
                }
                (Some(_), UploadFolderStrategy::Rename) => {
                    let fs = self.fs.lock().await;
                    let name = Self::uniquify(&fs, parent_uid, &name);
                    drop(fs);
                    return self
                        .create_folder_named(parent_uid, &name, summary, counters, opts, local)
                        .await;
                }
                (None, _) => {}
            }

            self.create_folder_named(parent_uid, &name, summary, counters, opts, local)
                .await
        } else if meta.is_file() {
            let bytes = tokio::fs::read(local).await?;
            let size = bytes.len() as u64;
            // The claimed source mtime mirrors the real CLI.
            let source_mtime = Self::source_mtime_ms(&meta);

            let fs = self.fs.lock().await;
            let children = fs.children.get(parent_uid).cloned().unwrap_or_default();
            let existing = children.iter().find_map(|c| {
                (fs.nodes.get(c)?.name.as_deref() == Some(name.as_str())).then(|| c.clone())
            });
            drop(fs);

            match (existing, opts.file_conflict) {
                (Some(_), UploadFileStrategy::Skip) => {
                    counters.2 += 1;
                    summary.skipped.push(TransferSkip {
                        name,
                        node_uid: None,
                    });
                    return Ok(());
                }
                (Some(uid), UploadFileStrategy::CreateNewRevision) => {
                    let mut fs = self.fs.lock().await;
                    fs.content.insert(uid.clone(), bytes);
                    if let Some(node) = fs.nodes.get_mut(&uid) {
                        node.size = Some(size);
                        node.claimed_size = Some(size);
                        node.modification_time = Some(self.next_mtime().0);
                        // claimedModificationTime is set at node creation
                        // and preserved across revisions (real CLI).
                    }
                    counters.0 += 1;
                    counters.1 += size;
                    return Ok(());
                }
                (Some(uid), UploadFileStrategy::Replace) => {
                    let mut fs = self.fs.lock().await;
                    fs.nodes.remove(&uid);
                    if let Some(children) = fs.children.get_mut(parent_uid) {
                        children.retain(|c| c != &uid);
                    }
                    drop(fs);
                }
                (Some(_), UploadFileStrategy::Rename) => {
                    let fs = self.fs.lock().await;
                    let name = Self::uniquify(&fs, parent_uid, &name);
                    drop(fs);
                    let mut fs = self.fs.lock().await;
                    let uid = Self::new_uid(&mut fs);
                    let mtime = self.next_mtime().0;
                    fs.nodes.insert(
                        uid.clone(),
                        RemoteNode {
                            uid: uid.clone(),
                            parent_uid: Some(parent_uid.to_owned()),
                            name: Some(name.clone()),
                            node_type: NodeType::File,
                            size: Some(size),
                            claimed_size: Some(size),
                            modification_time: Some(mtime),
                            claimed_modification_time: Some(source_mtime.clone()),
                            media_type: None,
                            is_shared: false,
                            trash_time: None,
                        },
                    );
                    fs.content.insert(uid.clone(), bytes);
                    if let Some(children) = fs.children.get_mut(parent_uid) {
                        children.push(uid);
                    }
                    counters.0 += 1;
                    counters.1 += size;
                    return Ok(());
                }
                (None, _) => {}
            }

            let mut fs = self.fs.lock().await;
            let uid = Self::new_uid(&mut fs);
            let mtime = self.next_mtime().0;
            fs.nodes.insert(
                uid.clone(),
                RemoteNode {
                    uid: uid.clone(),
                    parent_uid: Some(parent_uid.to_owned()),
                    name: Some(name.clone()),
                    node_type: NodeType::File,
                    size: Some(size),
                    claimed_size: Some(size),
                    modification_time: Some(mtime),
                    claimed_modification_time: Some(source_mtime),
                    media_type: None,
                    is_shared: false,
                    trash_time: None,
                },
            );
            fs.content.insert(uid.clone(), bytes);
            if let Some(children) = fs.children.get_mut(parent_uid) {
                children.push(uid);
            }
            counters.0 += 1;
            counters.1 += size;
            Ok(())
        } else {
            Err(Error::Other(format!(
                "unsupported file type: {}",
                local.display()
            )))
        }
    }

    async fn create_folder_named(
        &self,
        parent_uid: &str,
        name: &str,
        summary: &mut TransferSummary,
        counters: &mut (u64, u64, u64, u64),
        _opts: &UploadOpts,
        local: &Path,
    ) -> Result<()> {
        let mut fs = self.fs.lock().await;
        let uid = Self::new_uid(&mut fs);
        let mtime = self.next_mtime().0;
        fs.nodes.insert(
            uid.clone(),
            RemoteNode {
                uid: uid.clone(),
                parent_uid: Some(parent_uid.to_owned()),
                name: Some(name.to_owned()),
                node_type: NodeType::Folder,
                size: None,
                claimed_size: None,
                modification_time: Some(mtime),
                claimed_modification_time: None,
                media_type: None,
                is_shared: false,
                trash_time: None,
            },
        );
        fs.children.insert(uid.clone(), Vec::new());
        if let Some(children) = fs.children.get_mut(parent_uid) {
            children.push(uid.clone());
        }
        drop(fs);

        let mut entries = tokio::fs::read_dir(local).await?;
        let mut sub: Vec<PathBuf> = Vec::new();
        while let Some(e) = entries.next_entry().await? {
            sub.push(e.path());
        }
        for p in sub {
            Box::pin(self.upload_path(&p, &uid, _opts, summary, counters)).await?;
        }
        Ok(())
    }

    async fn download_uid(
        &self,
        uid: &str,
        local_dir: &Path,
        opts: &DownloadOpts,
        summary: &mut TransferSummary,
        counters: &mut (u64, u64, u64, u64),
    ) -> Result<()> {
        let (node, content) = {
            let fs = self.fs.lock().await;
            let node = fs
                .nodes
                .get(uid)
                .ok_or_else(|| mock_err(CliErrorKind::NotFound))?
                .clone();
            let content = fs.content.get(uid).cloned().unwrap_or_default();
            (node, content)
        };
        let name = node.name.clone().unwrap_or_else(|| node.uid.clone());

        match node.node_type {
            NodeType::Folder => {
                tokio::fs::create_dir_all(local_dir.join(&name)).await?;
                let children = self
                    .fs
                    .lock()
                    .await
                    .children
                    .get(uid)
                    .cloned()
                    .unwrap_or_default();
                for child in children {
                    Box::pin(self.download_uid(
                        &child,
                        &local_dir.join(&name),
                        opts,
                        summary,
                        counters,
                    ))
                    .await?;
                }
            }
            _ => {
                let dest = local_dir.join(&name);
                let effective = if dest.exists() {
                    match opts.file_conflict {
                        DownloadFileStrategy::Skip => {
                            counters.2 += 1;
                            summary.skipped.push(TransferSkip {
                                name,
                                node_uid: Some(node.uid.clone()),
                            });
                            return Ok(());
                        }
                        DownloadFileStrategy::Remove => dest,
                        DownloadFileStrategy::Rename => {
                            let parent = dest.parent().unwrap_or(local_dir);
                            let base = name.clone();
                            let mut n = 1;
                            let mut candidate;
                            loop {
                                candidate = match base.rsplit_once('.') {
                                    Some((stem, ext)) if !stem.is_empty() => {
                                        parent.join(format!("{stem} ({n}).{ext}"))
                                    }
                                    _ => parent.join(format!("{base} ({n})")),
                                };
                                if !candidate.exists() {
                                    break;
                                }
                                n += 1;
                            }
                            candidate
                        }
                    }
                } else {
                    dest
                };
                tokio::fs::write(&effective, &content).await?;
                counters.0 += 1;
                counters.1 += content.len() as u64;
            }
        }
        Ok(())
    }
}

impl DriveCli for InMemoryCli {
    async fn version(&self) -> Result<CliVersion> {
        Ok(CliVersion {
            cli: "0.9.0+test".into(),
            sdk: "0.22.2+test".into(),
        })
    }

    async fn login(&self) -> Result<LoginAttempt> {
        let latency = lock_or_recover(&self.cfg).latency;
        if let Some(d) = latency {
            tokio::time::sleep(d).await;
        }
        lock_or_recover(&self.cfg).authenticated = true;
        Ok(LoginAttempt::fake())
    }

    async fn logout(&self) -> Result<()> {
        lock_or_recover(&self.cfg).authenticated = false;
        Ok(())
    }

    async fn list(&self, path: &RemotePath) -> Result<Vec<RemoteNode>> {
        self.apply_gate().await?;
        let uid = self.resolve(path).await?;
        let fs = self.fs.lock().await;
        let children = fs.children.get(&uid).cloned().unwrap_or_default();
        Ok(children
            .iter()
            .filter_map(|c| fs.nodes.get(c).cloned())
            .filter(|n| n.trash_time.is_none())
            .collect())
    }

    async fn info(&self, path: &RemotePath) -> Result<RemoteNode> {
        self.apply_gate().await?;
        let uid = self.resolve(path).await?;
        self.fs
            .lock()
            .await
            .nodes
            .get(&uid)
            .cloned()
            .ok_or_else(|| mock_err(CliErrorKind::NotFound))
    }

    async fn size(&self, path: &RemotePath) -> Result<u64> {
        self.apply_gate().await?;
        let uid = self.resolve(path).await?;
        let fs = self.fs.lock().await;
        let mut total = 0u64;
        let mut stack = vec![uid];
        while let Some(u) = stack.pop() {
            let Some(node) = fs.nodes.get(&u) else {
                continue;
            };
            if node.node_type == NodeType::File {
                total += fs.content.get(&u).map(|c| c.len() as u64).unwrap_or(0);
            }
            if let Some(children) = fs.children.get(&u) {
                stack.extend(children.iter().cloned());
            }
        }
        Ok(total)
    }

    async fn create_folder(&self, parent: &RemotePath, name: &str) -> Result<RemoteNode> {
        self.apply_gate().await?;
        if name.is_empty() || name.contains('/') || name.contains('\\') {
            return Err(Error::InvalidName(name.to_owned()));
        }
        let parent_uid = self.resolve(parent).await?;
        let mut fs = self.fs.lock().await;
        let existing = fs.children.get(&parent_uid).is_some_and(|children| {
            children
                .iter()
                .any(|c| fs.nodes.get(c).and_then(|n| n.name.as_deref()) == Some(name))
        });
        if existing {
            return Err(mock_err(CliErrorKind::NotFound)); // name conflict
        }
        let uid = Self::new_uid(&mut fs);
        let mtime = self.next_mtime().0;
        let node = RemoteNode {
            uid: uid.clone(),
            parent_uid: Some(parent_uid.clone()),
            name: Some(name.to_owned()),
            node_type: NodeType::Folder,
            size: None,
            claimed_size: None,
            modification_time: Some(mtime),
            claimed_modification_time: None,
            media_type: None,
            is_shared: false,
            trash_time: None,
        };
        fs.nodes.insert(uid.clone(), node.clone());
        fs.children.insert(uid.clone(), Vec::new());
        if let Some(children) = fs.children.get_mut(&parent_uid) {
            children.push(uid);
        }
        Ok(node)
    }

    async fn upload(
        &self,
        local: &[PathBuf],
        parent: &RemotePath,
        opts: &UploadOpts,
    ) -> Result<TransferSummary> {
        self.apply_gate().await?;
        let parent_uid = self.resolve(parent).await?;
        let mut summary = TransferSummary {
            operation: Some(TransferOp::Upload),
            ..Default::default()
        };
        let mut counters = (0u64, 0u64, 0u64, 0u64);
        for path in local {
            Box::pin(self.upload_path(path, &parent_uid, opts, &mut summary, &mut counters))
                .await?;
        }
        summary.transferred_items = counters.0;
        summary.transferred_bytes = counters.1;
        summary.skipped_items = counters.2;
        summary.failed_items = counters.3;
        if *self.fail_transfers.read().await {
            summary.failed_items = summary.failed_items.max(1);
        }
        Ok(summary)
    }

    async fn download(
        &self,
        remote: &[RemotePath],
        local_dir: &Path,
        opts: &DownloadOpts,
    ) -> Result<TransferSummary> {
        self.apply_gate().await?;
        let mut summary = TransferSummary {
            operation: Some(TransferOp::Download),
            ..Default::default()
        };
        let mut counters = (0u64, 0u64, 0u64, 0u64);
        for path in remote {
            let uid = self.resolve(path).await?;
            Box::pin(self.download_uid(&uid, local_dir, opts, &mut summary, &mut counters)).await?;
        }
        summary.transferred_items = counters.0;
        summary.transferred_bytes = counters.1;
        summary.skipped_items = counters.2;
        summary.failed_items = counters.3;
        if *self.fail_transfers.read().await {
            summary.failed_items = summary.failed_items.max(1);
        }
        Ok(summary)
    }

    async fn rename(&self, path: &RemotePath, new_name: &str) -> Result<()> {
        self.apply_gate().await?;
        if new_name.is_empty() || new_name.contains('/') || new_name.contains('\\') {
            return Err(Error::InvalidName(new_name.to_owned()));
        }
        let uid = self.resolve(path).await?;
        if uid == ROOT_UID {
            return Err(Error::Other("cannot rename root".into()));
        }
        let mut fs = self.fs.lock().await;
        // Renaming preserves content: the fingerprint (size + mtime) must
        // stay identical or remote-move detection would misread it as an
        // edit plus a deletion.
        if let Some(node) = fs.nodes.get_mut(&uid) {
            node.name = Some(new_name.to_owned());
        }
        Ok(())
    }

    async fn move_nodes(&self, paths: &[RemotePath], target_parent: &RemotePath) -> Result<()> {
        self.apply_gate().await?;
        let target_uid = self.resolve(target_parent).await?;
        for path in paths {
            let uid = self.resolve(path).await?;
            if uid == ROOT_UID {
                return Err(Error::Other("cannot move root".into()));
            }
            let mut fs = self.fs.lock().await;
            let Some(node) = fs.nodes.get(&uid) else {
                return Err(mock_err(CliErrorKind::NotFound));
            };
            let old_parent = node.parent_uid.clone().unwrap_or_default();
            if let Some(children) = fs.children.get_mut(&old_parent) {
                children.retain(|c| c != &uid);
            }
            if let Some(node) = fs.nodes.get_mut(&uid) {
                node.parent_uid = Some(target_uid.clone());
            }
            fs.children.entry(target_uid.clone()).or_default().push(uid);
        }
        Ok(())
    }

    async fn trash(&self, paths: &[RemotePath]) -> Result<()> {
        self.apply_gate().await?;
        for path in paths {
            let uid = self.resolve(path).await?;
            if uid == ROOT_UID {
                return Err(Error::Other("cannot trash root".into()));
            }
            let mut fs = self.fs.lock().await;
            let Some(node) = fs.nodes.get_mut(&uid) else {
                return Err(mock_err(CliErrorKind::NotFound));
            };
            let parent = node.parent_uid.clone().unwrap_or_default();
            node.trash_time = Some(self.next_mtime().0);
            if let Some(children) = fs.children.get_mut(&parent) {
                children.retain(|c| c != &uid);
            }
            fs.original_parent.insert(uid.clone(), parent);
        }
        Ok(())
    }

    async fn restore(&self, paths: &[RemotePath]) -> Result<()> {
        self.apply_gate().await?;
        for path in paths {
            // Trashed nodes are unlinked from the tree, so resolve by uid or
            // name among trashed nodes instead of walking parents.
            let target = path.file_name().unwrap_or_default();
            let mut fs = self.fs.lock().await;
            let uid = fs
                .nodes
                .iter()
                .find(|(uid, node)| {
                    node.trash_time.is_some()
                        && (**uid == target || node.name.as_deref() == Some(target.as_str()))
                })
                .map(|(uid, _)| uid.clone())
                .ok_or_else(|| mock_err(CliErrorKind::NotFound))?;
            let parent = fs.original_parent.remove(&uid).unwrap_or_default();
            if let Some(node) = fs.nodes.get_mut(&uid) {
                node.trash_time = None;
            }
            fs.children.entry(parent).or_default().push(uid);
        }
        Ok(())
    }
}
